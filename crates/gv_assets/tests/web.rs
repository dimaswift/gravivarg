//! The browser fetch backend (`js/gv_io.js`), exercised under node (`cargo wtest -p gv_assets`):
//! asynchronous mounting through `index.json`, byte-range reads from a `.gvpk`, the loading gate
//! and pending scene loads. Under node the JS library reads through NODERAWFS instead of fetch().
#![cfg(target_os = "emscripten")]
mod common;
use common::*;
use gv_assets::{AssetPath, Assets, LoadState, Priority, gvpk, io::web_fetch_backend};
use gv_core::json;

#[test]
fn web_fetch_backend_mounts_and_loads_through_poll() {
    let root = tmp_dir("web");
    let d = package(&root, "game", "1.0.0", "[scenes]\nstart = \"scenes/s.scene.json\"\n");
    write(&d, "prefabs/dot.prefab.json", r#"{"vars": {"x": 0}, "name": "dot", "components": {"core.Transform2D": {"pos": ["{{x}}", 1]}}}"#);
    write(&d, "scenes/s.scene.json", r#"{"entities": [{"name": "a"}, {"prefab": "/prefabs/dot.prefab.json", "vars": {"x": 4}}]}"#);
    write(&d, "data/blob.bin", vec![3u8; 5000]);
    let src = tmp_dir("web_src");
    let pk = package(&src, "packed", "1.0.0", "[dependencies]\ngame = \"1\"\n");
    write(&pk, "data/from_archive.txt", "range read");
    std::fs::write(root.join("packed.gvpk"), gvpk::pack_dir(&pk).unwrap()).unwrap();
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(&root).unwrap()).unwrap();

    let mut app = app_with_backend(vec![root.clone()], web_fetch_backend(""));
    assert_eq!(app.world.runtime::<Assets>().unwrap().backend_name(), "web_fetch");
    assert!(!app.world.runtime::<Assets>().unwrap().is_mounted(), "mounting is asynchronous");
    assert!(gv_assets::sim_pending(&app) >= 1, "mounting holds the loading gate");
    // Scene loads before mounting finished are queued and applied by pump().
    let r = app.call("scene.load", json!({"path": "/scenes/s.scene.json"})).unwrap();
    assert_eq!(r["pending"], true, "{r:#}");
    assert!(gv_assets::sim_pending(&app) >= 1);
    settle(&mut app);
    assert_eq!(app.world.entity_count(), 2, "pending scene applied before the gate opened");
    let dot = app.world.find_by_name("dot")[0];
    assert_eq!(app.world.get::<gv_core::Transform2D>(dot).unwrap().pos, [4.0, 1.0]);

    let p = app.call("assets.packages", json!({})).unwrap();
    assert_eq!(p["load_order"], json!(["game@1.0.0", "packed@1.0.0"]), "{p:#}");

    let mut a = app.world.runtime_mut::<Assets>().unwrap();
    let blob = a.request("/data/blob.bin", Priority::Critical).unwrap();
    let txt = a.request("/data/from_archive.txt", Priority::Normal).unwrap();
    assert!(a.load_now("/data/blob.bin").is_err(), "no synchronous reads through fetch");
    assert_eq!(a.sim_pending(), 1);
    assert_ne!(a.state(blob), LoadState::Ready);
    for _ in 0..100 {
        a.poll();
        if a.is_idle() {
            break;
        }
    }
    assert_eq!(a.bytes(blob).unwrap().len(), 5000);
    assert_eq!(&*a.bytes(txt).unwrap(), b"range read");
    assert_eq!(a.sim_pending(), 0);
    let missing = a.request("/data/nope.bin", Priority::Critical).unwrap();
    assert!(matches!(a.state(missing), LoadState::Failed(_)), "resolution errors are immediate");
    // A file listed in index.json but deleted since: a 404-like IO error.
    std::fs::remove_file(d.join("data/blob.bin")).unwrap();
    a.cancel(blob);
    let again = a.request("/data/blob.bin", Priority::Normal).unwrap();
    for _ in 0..100 {
        a.poll();
    }
    assert!(matches!(a.state(again), LoadState::Failed(m) if m.contains("not found")), "{:?}", a.state(again));
    assert_eq!(again, AssetPath::parse("/data/blob.bin").unwrap().id());
}

/// assets-16 / security-12 / gap3-10: file names with '#', '?', '%' and spaces load through the
/// fetch backend (the URL is percent-encoded, the node branch decodes it), and an empty archive
/// entry completes without a (browser-invalid) zero-length Range request.
#[test]
fn web_fetch_special_names_and_empty_entries() {
    let root = tmp_dir("web_names");
    let d = package(&root, "game", "1.0.0", "");
    write(&d, "data/a#b%c d?.txt", "special");
    write(&d, "data/a.txt", "plain a");
    let src = tmp_dir("web_names_src");
    let pk = package(&src, "packed", "1.0.0", "");
    write(&pk, "data/empty.bin", "");
    write(&pk, "data/full.bin", "x");
    std::fs::write(root.join("packed.gvpk"), gvpk::pack_dir(&pk).unwrap()).unwrap();
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(&root).unwrap()).unwrap();

    let mut app = app_with_backend(vec![root.clone()], web_fetch_backend(""));
    settle(&mut app);
    let mut a = app.world.runtime_mut::<Assets>().unwrap();
    let special = a.request("/data/a#b%c d?.txt", Priority::Normal).unwrap();
    let empty = a.request("packed:/data/empty.bin", Priority::Normal).unwrap();
    let full = a.request("packed:/data/full.bin", Priority::Normal).unwrap();
    for _ in 0..100 {
        a.poll();
        if a.is_idle() {
            break;
        }
    }
    assert_eq!(a.state(special), LoadState::Ready, "{:?}", a.state(special));
    assert_eq!(&*a.bytes(special).unwrap(), b"special");
    assert_eq!(a.state(empty), LoadState::Ready, "{:?}", a.state(empty));
    assert!(a.bytes(empty).unwrap().is_empty());
    assert_eq!(&*a.bytes(full).unwrap(), b"x");
}
