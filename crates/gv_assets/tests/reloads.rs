//! Cache freshness: remounts during in-flight reloads, retrying failed loads, control-plane
//! reads seeing edits with hot reload off, the stamp/read order, and in-use assets surviving
//! eviction. Runs natively and under node (`cargo wtest -p gv_assets`).
mod common;
use common::*;
use gv_assets::{
    AssetPath, Assets, AssetsConfig, LoadState, Priority,
    io::{FileStamp, IoBackend, IoCompletion, IoError, IoId, IoRequest, RootListing, SyncBackend},
    types::encode_mesh,
};
use gv_core::json;

fn id(p: &str) -> gv_assets::AssetId {
    AssetPath::parse(p).unwrap().id()
}

fn tri_mesh_bytes() -> Vec<u8> {
    let v = |x: f32, y: f32| gv_assets::Vertex { pos: [x, y, 0.0], normal: [0.0, 0.0, 1.0] };
    encode_mesh(&gv_assets::MeshData::single(vec![v(0.0, 0.0), v(1.0, 0.0), v(0.0, 1.0)], vec![0, 1, 2], "pm/default"))
}

/// gap1-3: toggling a package twice while the first remount's reload is in flight must end on
/// the provider the final mount resolves to (core's 1 m pair), not the disabled mod's file.
#[test]
fn remount_during_an_inflight_reload_follows_the_final_provider() {
    for backend in ["sync", "default"] {
        let root = tmp_dir(&format!("remount_race_{backend}"));
        copy_dir(&repo_packages(), &root);
        let io: Box<dyn IoBackend> = match backend {
            "sync" => Box::new(SyncBackend::new()),
            _ => gv_assets::io::default_backend(),
        };
        let mut app = app_with_backend(vec![root.clone()], io);
        settle(&mut app);
        let pair = "core:/prefabs/pair.prefab.json";
        let core_bytes = std::fs::read(root.join("core/prefabs/pair.prefab.json")).unwrap();
        assert_eq!(app.world.runtime::<Assets>().unwrap().ready_bytes(pair).as_deref(), Some(&core_bytes[..]));

        app.call("assets.enable_package", json!({"id": "test_mod"})).unwrap();
        app.call("assets.enable_package", json!({"id": "test_mod", "enabled": false})).unwrap();
        settle(&mut app);
        for _ in 0..5 {
            gv_assets::pump(&mut app);
        }
        let info = app.call("assets.info", json!({"path": pair})).unwrap();
        assert_eq!(info["resolution"]["canonical"], pair, "{backend}: {info:#}");
        assert_eq!(info["entry"]["resolved"], pair, "{backend}: the entry follows the resolution: {info:#}");
        assert_eq!(info["entry"]["state"], "ready", "{backend}: {info:#}");
        let a = app.world.runtime::<Assets>().unwrap();
        assert_eq!(a.ready_bytes(pair).as_deref(), Some(&core_bytes[..]), "{backend}: core's pair is served");
    }
}

/// gap1-10: a load that failed (corrupt file) is retried once the file is fixed, by the hot
/// reload sweep or by `assets.reload {}`; an unchanged broken file is not retried, and the
/// failure says how to recover.
#[test]
fn failed_loads_are_retried_once_the_file_changes() {
    let root = tmp_dir("failed_retry");
    let d = package(&root, "game", "1.0.0", "");
    for m in ["a", "b", "c"] {
        write(&d, &format!("meshes/{m}.gvmesh"), b"GVMESH01garbage");
    }
    let mut app = app_with_backend(vec![root.clone()], Box::new(SyncBackend::new()));
    for m in ["a", "b", "c"] {
        app.call("assets.request", json!({"path": format!("/meshes/{m}.gvmesh")})).unwrap();
    }
    settle(&mut app);
    for m in ["a", "b", "c"] {
        let info = app.call("assets.info", json!({"path": format!("/meshes/{m}.gvmesh")})).unwrap();
        assert_eq!(info["entry"]["state"], "failed", "{info:#}");
        assert!(info["hint"].as_str().unwrap().contains("assets.reload"), "{info:#}");
    }
    write(&d, "meshes/a.gvmesh", tri_mesh_bytes());
    write(&d, "meshes/b.gvmesh", tri_mesh_bytes());

    // The sweep (hot reload) retries a changed failed file.
    let n = app.world.runtime_mut::<Assets>().unwrap().hot_reload_sweep();
    assert_eq!(n, 2, "a and b changed since they failed");
    settle(&mut app);
    let a = app.world.runtime::<Assets>().unwrap();
    assert!(a.mesh(id("/meshes/a.gvmesh")).is_some());
    assert_eq!(a.state(id("/meshes/c.gvmesh")), LoadState::Failed(a.info(id("/meshes/c.gvmesh")).unwrap().error.unwrap()));
    drop(a);

    // assets.reload {} also retries failed loads whose file changed (c), not unchanged ones.
    let r = app.call("assets.reload", json!({})).unwrap();
    assert_eq!(r["reloads_started"], 0, "nothing changed: {r:#}");
    write(&d, "meshes/c.gvmesh", tri_mesh_bytes());
    let r = app.call("assets.reload", json!({})).unwrap();
    assert_eq!(r["reloads_started"], 1, "{r:#}");
    settle(&mut app);
    assert!(app.world.runtime::<Assets>().unwrap().mesh(id("/meshes/c.gvmesh")).is_some());
}

const TINY: &str = r#"{"format": "gv-scene/1", "entities": [{"name": "v1", "components": {"core.Transform2D": {"pos": [0, 0]}}}]}"#;

/// gap1-12: with hot reload off (release native, wasm/node), control-plane reads see a file
/// edited on disk since it was cached: `assets.request {wait}` and `scene.load`.
#[test]
fn control_plane_reads_see_edits_with_hot_reload_off() {
    let root = tmp_dir("edits_no_hot_reload");
    let d = package(&root, "game", "1.0.0", "");
    write(&d, "cfg/a.json", r#"{"v": 1}"#);
    write(&d, "scenes/tiny.scene.json", TINY);
    let mut app = app_with(vec![root.clone()]);
    assert!(!app.world.runtime::<Assets>().unwrap().config().hot_reload);
    let get = |app: &mut gv_core::App| {
        app.call("assets.request", json!({"path": "game:/cfg/a.json", "wait": true})).unwrap();
        String::from_utf8(app.world.runtime::<Assets>().unwrap().bytes(id("game:/cfg/a.json")).unwrap().to_vec()).unwrap()
    };
    assert_eq!(get(&mut app), r#"{"v": 1}"#);
    write(&d, "cfg/a.json", r#"{"v": 22}"#);
    assert_eq!(get(&mut app), r#"{"v": 22}"#);

    app.call("scene.load", json!({"path": "game:/scenes/tiny.scene.json"})).unwrap();
    assert_eq!(app.world.find_by_name("v1").len(), 1);
    write(&d, "scenes/tiny.scene.json", TINY.replace("\"v1\"", "\"v2_EDITED\""));
    app.call("scene.load", json!({"path": "game:/scenes/tiny.scene.json", "clear": true})).unwrap();
    assert_eq!(app.world.find_by_name("v2_EDITED").len(), 1, "scene.load read the edited file");
    assert!(app.world.find_by_name("v1").is_empty());
}

/// gap1-13 / assets-13: reloading, cancelling or loading synchronously from inside a tick would
/// change which bytes resolve mid-simulation (and block on IO natively only): refused with a
/// hint; between ticks the same calls work.
#[test]
fn io_methods_are_refused_inside_a_tick() {
    let root = tmp_dir("io_in_tick");
    let d = package(&root, "game", "1.0.0", "");
    write(&d, "cfg/a.json", r#"{"v": 1}"#);
    let mut app = app_with(vec![root.clone()]);
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let out = seen.clone();
    app.add_system(gv_core::Stage::Tick, "test.io", 0, move |app| {
        let calls = [
            ("assets.reload", json!({})),
            ("assets.reload", json!({"path": "game:/cfg/a.json"})),
            ("assets.cancel", json!({"path": "game:/cfg/a.json"})),
            ("assets.request", json!({"path": "game:/cfg/a.json", "wait": true})),
        ];
        for (m, p) in calls {
            out.borrow_mut().push(match app.call(m, p) {
                Ok(v) => format!("{m}: ok {v}"),
                Err(e) => format!("{m}: {} | {}", e.message, e.data["hint"]),
            });
        }
    });
    app.step(1);
    let errs = seen.borrow().clone();
    assert_eq!(errs.len(), 4);
    for e in &errs {
        assert!(e.contains("cannot run inside a system") && e.contains("control plane"), "{e}");
    }
    app.call("assets.request", json!({"path": "game:/cfg/a.json", "wait": true})).unwrap();
    app.call("assets.reload", json!({"path": "game:/cfg/a.json"})).unwrap();
    app.call("assets.cancel", json!({"path": "game:/cfg/a.json"})).unwrap();
}

/// Sync backend whose `read_now` lets an "editor" rewrite the file right after the bytes were
/// read (before the cache can stat it).
struct EditDuringRead {
    inner: SyncBackend,
    edit: Option<(String, Vec<u8>)>,
}
impl IoBackend for EditDuringRead {
    fn name(&self) -> &'static str {
        "edit-during-read"
    }
    fn submit(&mut self, id: IoId, req: IoRequest) {
        self.inner.submit(id, req)
    }
    fn cancel(&mut self, id: IoId) {
        self.inner.cancel(id)
    }
    fn poll(&mut self, out: &mut Vec<IoCompletion>) {
        self.inner.poll(out)
    }
    fn is_sync(&self) -> bool {
        true
    }
    fn read_now(&mut self, location: &str, range: Option<(u64, u64)>) -> Result<Vec<u8>, IoError> {
        let r = self.inner.read_now(location, range);
        if let Some((_, bytes)) = self.edit.take_if(|(l, _)| location.ends_with(l.as_str())) {
            std::fs::write(location, bytes).unwrap();
        }
        r
    }
    fn list_root(&mut self, root: &str) -> Option<Result<RootListing, String>> {
        self.inner.list_root(root)
    }
    fn stamp(&self, location: &str) -> Option<FileStamp> {
        self.inner.stamp(location)
    }
}

/// gap1-15: `load_now` takes the file stamp before reading, so an edit landing between the read
/// and the stat is still seen as a change (and re-read) instead of being recorded as loaded.
#[test]
fn an_edit_during_load_now_is_not_lost() {
    let root = tmp_dir("edit_during_read");
    let d = package(&root, "game", "1.0.0", "");
    write(&d, "cfg/b.json", r#"{"v": 1}"#);
    let io = EditDuringRead { inner: SyncBackend::new(), edit: Some(("/cfg/b.json".into(), br#"{"v": 333}"#.to_vec())) };
    let mut a = Assets::with_backend(vec![root.clone()], Box::new(io), config());
    let b = a.load_now("game:/cfg/b.json").unwrap();
    assert_eq!(&*a.bytes(b).unwrap(), br#"{"v": 1}"#, "the read happened before the edit");
    assert_eq!(a.hot_reload_sweep(), 1, "the edit is noticed");
    a.block_until_idle(10.0);
    assert_eq!(&*a.bytes(b).unwrap(), br#"{"v": 333}"#);
}

/// assets-17: assets used every frame are never evicted, even when they exceed the memory
/// budget (no reload churn, and an asset larger than the budget stays visible); eviction resumes
/// once they are no longer used.
#[test]
fn in_use_assets_survive_eviction() {
    let root = tmp_dir("in_use_eviction");
    let d = package(&root, "game", "1.0.0", "");
    for n in 0..4 {
        write(&d, &format!("b{n}.bin"), vec![n as u8; 1000]);
    }
    write(&d, "big.bin", vec![9u8; 4000]);
    let cfg = AssetsConfig { memory_budget: 2500, ..config() };
    let mut a = Assets::with_backend(vec![root], Box::new(SyncBackend::new()), cfg);
    // A render-like consumer: read each frame, request when not cached.
    let paths = ["/b0.bin", "/b1.bin", "/b2.bin", "/b3.bin"];
    let mut visible = 0;
    for _frame in 0..20 {
        let mut all = true;
        for p in paths {
            if a.bytes(id(p)).is_none() {
                all = false;
                a.request(p, Priority::Normal).unwrap();
            }
        }
        visible += usize::from(all);
        a.poll();
    }
    assert_eq!(a.stats().loads_completed, 4, "each asset loaded once");
    assert_eq!(a.stats().evictions, 0);
    assert!(visible >= 19, "visible in {visible}/20 frames");

    // Larger than the whole budget, used every frame.
    let mut seen = 0;
    for _frame in 0..20 {
        if a.bytes(id("/big.bin")).is_some() {
            seen += 1;
        } else {
            a.request("/big.bin", Priority::Normal).unwrap();
        }
        a.poll();
    }
    assert!(seen >= 19, "big asset visible in {seen}/20 frames");
    assert_eq!(a.stats().loads_completed, 5);

    // Nobody uses them any more: LRU eviction brings the cache back under budget.
    a.poll();
    a.poll();
    assert!(a.bytes_cached() <= 2500, "{} bytes cached", a.bytes_cached());
    assert!(a.stats().evictions > 0);
}
