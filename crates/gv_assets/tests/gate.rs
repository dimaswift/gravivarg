//! The loading gate's asset side: mount-time preload of simulation files, failed Critical
//! loads that resolve (never hold the gate, never re-read, log once), scene reads that fail
//! instead of staying pending, restores that drop pending scene loads, and remounts that swap
//! simulation files before the next tick. Native and `cargo wtest -p gv_assets`.
mod common;
use common::*;
use gv_assets::{
    AssetPath, Assets, AssetsConfig, LoadState, Priority,
    io::{IoBackend, IoCompletion, IoId, IoRequest, SyncBackend},
    types::{Collider2D, encode_collider},
};
use gv_core::{App, codes, json};
use std::path::{Path, PathBuf};

fn id(p: &str) -> gv_assets::AssetId {
    AssetPath::parse(p).unwrap().id()
}

fn tri() -> Vec<u8> {
    encode_collider(&Collider2D { convex_parts: vec![vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]], ..Default::default() })
}

/// Package "game": every preloaded kind, a corrupt collider and a non-simulation file.
fn game_package(root: &Path) -> PathBuf {
    let d = package(root, "game", "1.0.0", "");
    write(&d, "colliders/good.gvcol", tri());
    write(&d, "colliders/bad.gvcol", b"GVCOL001garbage");
    write(&d, "scripts/a.lua", "return {}");
    write(&d, "prefabs/p.prefab.json", r#"{"name": "p", "components": {"core.Transform2D": {"pos": [1, 2]}}}"#);
    write(&d, "scenes/s.scene.json", r#"{"entities": [{"name": "a"}, {"prefab": "/prefabs/p.prefab.json"}]}"#);
    write(&d, "data/blob.bin", vec![1u8; 100]);
    d
}

/// The browser's view on any platform: asynchronous IO (completions in `poll`), mounting through
/// `<root>/index.json`, no synchronous reads.
struct AsyncFs(SyncBackend);
impl IoBackend for AsyncFs {
    fn name(&self) -> &'static str {
        "async_fs"
    }
    fn submit(&mut self, id: IoId, req: IoRequest) {
        self.0.submit(id, req)
    }
    fn cancel(&mut self, id: IoId) {
        self.0.cancel(id)
    }
    fn poll(&mut self, out: &mut Vec<IoCompletion>) {
        self.0.poll(out)
    }
    fn is_sync(&self) -> bool {
        false
    }
}

fn async_app(root: &Path) -> App {
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(root).unwrap()).unwrap();
    app_with_backend(vec![root.to_path_buf()], Box::new(AsyncFs(SyncBackend::new())))
}

fn log_count(after: u64, needle: &str) -> usize {
    gv_core::log::tail(Some(after), 100_000, log::Level::Warn, Some("assets")).records.iter().filter(|r| r.msg.contains(needle)).count()
}

/// gap1-6 / gap4-2: every simulation file of the mounted packages is Critical, pinned and ready
/// right after mounting (sync backends), so a tick never meets a package file that this process
/// happens not to have loaded yet. Other files are left alone.
#[test]
fn mount_preloads_simulation_files_as_critical() {
    let root = tmp_dir("gate_preload");
    game_package(&root);
    let mut app = app_with_backend(vec![root], Box::new(SyncBackend::new()));
    assert_eq!(gv_assets::sim_pending(&app), 0, "sync backends preload during the mount itself");
    let a = app.world.runtime::<Assets>().unwrap();
    for p in ["game:/colliders/good.gvcol", "game:/scripts/a.lua", "game:/prefabs/p.prefab.json", "game:/scenes/s.scene.json"] {
        let i = a.info(id(p)).unwrap_or_else(|| panic!("{p} preloaded"));
        assert_eq!((i.state, i.priority, i.pinned), ("ready", Priority::Critical, true), "{p}: {i:?}");
    }
    assert!(a.info(id("game:/data/blob.bin")).is_none(), "only simulation files are preloaded");
    // A stack path of a preloaded file starts ready from the preloaded data (no IO, no gate).
    drop(a);
    let mut a = app.world.runtime_mut::<Assets>().unwrap();
    let s = a.request("/scripts/a.lua", Priority::Critical).unwrap();
    assert_eq!(a.state(s), LoadState::Ready);
    assert_eq!(&*a.bytes(s).unwrap(), b"return {}");
    assert_eq!(a.sim_pending(), 0);
    drop(a);
    // Opting out keeps the old lazy behaviour (requests go through IO and the gate).
    let root2 = tmp_dir("gate_no_preload");
    game_package(&root2);
    let cfg = AssetsConfig { preload: false, ..config() };
    let app2 = app_with_assets(Assets::with_backend(vec![root2], Box::new(SyncBackend::new()), cfg));
    assert!(app2.world.runtime::<Assets>().unwrap().info(id("game:/scripts/a.lua")).is_none());
    let _ = app.call("sim.step", json!({"ticks": 1})).unwrap();
}

/// physics-2 / gap1-2 / assets-2 / gap1-9: a corrupt Critical file is `Failed` (not pending)
/// from the mount on: the gate is open, re-requesting it every frame neither re-reads nor logs,
/// and it is retried only when its file changes, on `assets.reload`, or on an explicit
/// `assets.request`.
#[test]
fn failed_critical_files_resolve_and_are_not_retried_every_frame() {
    let root = tmp_dir("gate_corrupt");
    let d = game_package(&root);
    write(&d, "colliders/corrupt_once.gvcol", b"GVCOL001garbage!"); // name unique to this test (log)
    gv_core::log::init(); // the mount logs before App::new would install the logger
    let before = gv_core::log::cursor();
    let mut app = app_with_backend(vec![root], Box::new(SyncBackend::new()));
    let bad = id("game:/colliders/corrupt_once.gvcol");
    {
        let a = app.world.runtime::<Assets>().unwrap();
        assert!(matches!(a.state(bad), LoadState::Failed(_)), "{:?}", a.state(bad));
        assert_eq!(a.stats().load_failures, 2, "bad.gvcol and corrupt_once.gvcol");
    }
    assert_eq!(gv_assets::sim_pending(&app), 0, "a failed load never holds the gate");
    // What physics.prefetch / script.prefetch do every frame and inside ticks.
    for _ in 0..50 {
        let mut a = app.world.runtime_mut::<Assets>().unwrap();
        a.request("game:/colliders/corrupt_once.gvcol", Priority::Critical).unwrap();
        let s = a.request("/colliders/corrupt_once.gvcol", Priority::Critical).unwrap();
        assert!(matches!(a.state(s), LoadState::Failed(_)), "the stack path shares the failure");
        drop(a);
        gv_assets::pump(&mut app);
        // A missing file (a typo) is the same: one failure, one warning.
        app.world.runtime_mut::<Assets>().unwrap().request("/colliders/typo_gate.gvcol", Priority::Critical).unwrap();
    }
    assert_eq!(gv_assets::sim_pending(&app), 0);
    let r = app.call("sim.step", json!({"ticks": 2})).unwrap();
    assert_eq!(r["ticks_run"], 2, "{r}");
    {
        let a = app.world.runtime::<Assets>().unwrap();
        assert_eq!(a.stats().load_failures, 3, "each corrupt file once (at mount), the typo once: no re-reads");
    }
    assert_eq!(log_count(before, "corrupt_once.gvcol"), 1, "logged once");
    assert_eq!(log_count(before, "typo_gate.gvcol"), 1, "logged once");

    // An explicit assets.request retries (still broken: still failed, the gate stays open).
    let r = app.call("assets.request", json!({"path": "game:/colliders/corrupt_once.gvcol", "priority": "critical"})).unwrap();
    assert_eq!(r["entry"]["state"], "failed", "{r}");
    assert!(r["hint"].as_str().is_some_and(|h| h.contains("assets.reload")), "{r}");
    assert_eq!(app.world.runtime::<Assets>().unwrap().stats().load_failures, 4);

    // Fixing the file: the hot-reload sweep / assets.reload {} see the new stamp and retry.
    write(&d, "colliders/corrupt_once.gvcol", tri());
    let r = app.call("assets.reload", json!({})).unwrap();
    assert!(r.to_string().contains('1') || r.to_string().contains('2'), "{r}");
    gv_assets::pump(&mut app);
    let a = app.world.runtime::<Assets>().unwrap();
    assert_eq!(a.state(bad), LoadState::Ready, "retried after the file changed");
    assert!(a.collider(bad).is_some());
    assert_eq!(a.sim_pending(), 0);
}

/// assets-1: a scene whose file cannot be read fails (NOT_FOUND with the reason), it is not
/// left pending with the gate closed. Sync backends: at once.
#[test]
fn unreadable_scene_fails_instead_of_pending() {
    let root = tmp_dir("gate_scene_sync");
    let d = game_package(&root);
    write(&d, "scenes/gone.scene.json", r#"{"entities": [{"name": "x"}]}"#);
    let cfg = AssetsConfig { preload: false, ..config() };
    let mut app = app_with_assets(Assets::with_backend(vec![root], Box::new(SyncBackend::new()), cfg));
    settle(&mut app);
    std::fs::remove_file(d.join("scenes/gone.scene.json")).unwrap(); // listed at mount, gone now
    let e = app.call("scene.load", json!({"path": "/scenes/gone.scene.json"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND, "{e}");
    assert!(e.data["reason"].is_string() && e.data["hint"].is_string(), "{e}");
    assert_eq!(gv_assets::sim_pending(&app), 0);
    assert_eq!(app.call("scene.list", json!({})).unwrap()["pending_loads"], json!([]));
    assert_eq!(app.world.entity_count(), 0);
}

/// assets-1 / engine_tools-13 (async backends): the pending load fails when its read does,
/// leaves the gate, and is reported in scene.list `failed_loads` (engines exit on it).
#[test]
fn pending_scene_whose_read_fails_is_reported() {
    let root = tmp_dir("gate_scene_async");
    let d = game_package(&root);
    write(&d, "scenes/gone.scene.json", r#"{"entities": [{"name": "x"}]}"#);
    let mut app = async_app(&root);
    settle(&mut app);
    std::fs::remove_file(d.join("scenes/gone.scene.json")).unwrap(); // in index.json, 404 now
    // (preloaded at mount it would come from memory: drop it to force a read)
    app.world.runtime_mut::<Assets>().unwrap().cancel(id("game:/scenes/gone.scene.json"));
    let r = app.call("scene.load", json!({"path": "/scenes/gone.scene.json"})).unwrap();
    assert_eq!(r["pending"], true, "{r}");
    assert!(gv_assets::sim_pending(&app) > 0, "pending loads hold the gate");
    settle(&mut app);
    assert_eq!(gv_assets::sim_pending(&app), 0, "the failure opened the gate");
    let l = app.call("scene.list", json!({})).unwrap();
    assert_eq!(l["pending_loads"], json!([]), "{l}");
    assert_eq!(l["failed_loads"][0]["path"], "/scenes/gone.scene.json", "{l}");
    assert_eq!(app.world.runtime::<gv_assets::scene::SceneErrors>().unwrap().total, 1);
    assert_eq!(app.world.entity_count(), 0);
    // Asking again fails at once (the failure is cached; assets.reload retries the read).
    let e = app.call("scene.load", json!({"path": "/scenes/gone.scene.json"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND, "{e}");
}

/// assets-11 / gap2-11: a restore drops pending scene loads; they would otherwise spawn (or
/// with clear:true wipe) on top of the restored world once their files arrive.
#[test]
fn restore_drops_pending_scene_loads() {
    let root = tmp_dir("gate_scene_restore");
    let d = game_package(&root);
    write(&d, "scenes/late.scene.json", r#"{"entities": [{"name": "late"}]}"#);
    let mut app = async_app(&root);
    settle(&mut app);
    app.call("entity.spawn", json!({"name": "kept"})).unwrap();
    let snap = app.call("snapshot.save", json!({"slot": "s0"})).unwrap();
    assert!(snap.is_object());
    app.world.runtime_mut::<Assets>().unwrap().cancel(id("game:/scenes/late.scene.json"));
    let r = app.call("scene.load", json!({"path": "/scenes/late.scene.json", "clear": true})).unwrap();
    assert_eq!(r["pending"], true, "{r}");
    app.call("snapshot.load", json!({"slot": "s0"})).unwrap();
    assert_eq!(app.call("scene.list", json!({})).unwrap()["pending_loads"], json!([]));
    settle(&mut app);
    assert_eq!(app.world.find_by_name("kept").len(), 1, "the restored world stays");
    assert!(app.world.find_by_name("late").is_empty(), "the stale scene load never applied");
}

/// gap1-6 (b): enabling a package that overrides a simulation file swaps it before the next
/// tick on sync backends (no in-flight reload a batch could tick past).
#[test]
fn remount_swaps_simulation_files_before_the_next_tick() {
    let roots = vec![repo_packages()];
    let mut app = app_with_backend(roots, Box::new(SyncBackend::new()));
    settle(&mut app);
    let before = app.world.runtime::<Assets>().unwrap().ready_bytes("core:/prefabs/pair.prefab.json").unwrap();
    // also hold a stack-path entry, like a scene loaded by "/prefabs/..."
    app.world.runtime_mut::<Assets>().unwrap().load_now("/prefabs/marker.prefab.json").unwrap();
    let marker_before = app.world.runtime::<Assets>().unwrap().ready_bytes("/prefabs/marker.prefab.json").unwrap();
    app.call("assets.enable_package", json!({"id": "test_mod"})).unwrap();
    assert_eq!(gv_assets::sim_pending(&app), 0, "nothing left in flight");
    let a = app.world.runtime::<Assets>().unwrap();
    let after = a.ready_bytes("core:/prefabs/pair.prefab.json").unwrap();
    assert_ne!(before, after, "the override applies at once");
    let marker_after = a.ready_bytes("/prefabs/marker.prefab.json").unwrap();
    assert_ne!(marker_before, marker_after, "stack paths follow the new top package at once");
    let i = a.info(id("/prefabs/marker.prefab.json")).unwrap();
    assert_eq!(i.priority, Priority::Critical, "simulation files are Critical whoever loads them");
}
