//! Packages, resolution, the override stack and GVPK archives against real directories.
//! Runs natively and under node (`cargo wtest -p gv_assets`).
mod common;
use common::*;
use gv_assets::{Assets, gvpk};
use gv_core::{codes, json};
use serde_json::Value;

fn statuses(app: &mut gv_core::App) -> Value {
    app.call("assets.packages", json!({})).unwrap()
}
fn status<'a>(p: &'a Value, id: &str) -> &'a Value {
    p["packages"].as_array().unwrap().iter().rev().find(|s| s["id"] == id).unwrap_or_else(|| panic!("no status for {id}: {p:#}"))
}

#[test]
fn resolution_order_and_failures_are_deterministic_and_actionable() {
    let root = tmp_dir("resolution");
    package(&root, "base", "1.2.0", "");
    package(&root, "mod_a", "0.1.0", "load_after = [\"mod_b\"]\n[dependencies]\nbase = \">=1.0\"\n");
    package(&root, "mod_b", "0.3.0", "[dependencies]\nbase = \"^1\"\n");
    package(&root, "needs_ghost", "0.1.0", "[dependencies]\nghost = \"*\"\n");
    package(&root, "needs_new_base", "0.1.0", "[dependencies]\nbase = \">=2.0\"\n");
    package(&root, "cyc_a", "0.1.0", "[dependencies]\ncyc_b = \"*\"\n");
    package(&root, "cyc_b", "0.1.0", "[dependencies]\ncyc_a = \"*\"\n");
    package(&root, "off", "0.1.0", "enabled = false\n");
    package(&root, "needs_off", "0.1.0", "[dependencies]\noff = \"*\"\n");
    package(&root, "future", "0.1.0", "engine = \">=99.0\"\n");
    write(&root, "wrong_dir/package.toml", "[package]\nid = \"other\"\nversion = \"0.1.0\"\n");
    write(&root, "broken/package.toml", "[package]\nid = \"broken\"\nversion = \"one\"\n");
    write(&root, "not_a_package/readme.txt", "ignored: no package.toml");

    let mut app = app_with(vec![root.clone()]);
    let p = statuses(&mut app);
    assert_eq!(p["load_order"], json!(["base@1.2.0", "mod_b@0.3.0", "mod_a@0.1.0"]), "{p:#}");

    let st = |id: &str| status(&p, id)["state"].as_str().unwrap().to_string();
    let err = |id: &str| status(&p, id)["error"].as_str().unwrap_or("").to_string();
    let hint = |id: &str| status(&p, id)["hint"].as_str().unwrap_or("").to_string();
    assert_eq!(st("needs_ghost"), "failed");
    assert!(err("needs_ghost").contains("ghost"), "{}", err("needs_ghost"));
    assert_eq!(st("needs_new_base"), "failed");
    assert!(err("needs_new_base").contains(">=2.0") && err("needs_new_base").contains("1.2.0"), "{}", err("needs_new_base"));
    assert_eq!(st("cyc_a"), "failed");
    assert!(err("cyc_a").contains("cycle"), "{}", err("cyc_a"));
    assert_eq!(st("off"), "disabled");
    assert_eq!(st("needs_off"), "failed");
    assert!(hint("needs_off").contains("assets.enable_package"), "{}", hint("needs_off"));
    assert_eq!(st("future"), "failed");
    assert!(err("future").contains("engine"), "{}", err("future"));
    assert_eq!(st("other"), "failed", "folder/id mismatch");
    assert_eq!(st("broken"), "failed");
    assert!(err("broken").contains("version"), "{}", err("broken"));

    // Enabling 'off' makes its dependent load; order stays deterministic (deps first).
    let r = app.call("assets.enable_package", json!({"id": "off"})).unwrap();
    assert_eq!(r["package"]["state"], "loaded");
    assert!(r["packages"]["load_order"].as_array().unwrap().iter().any(|v| v == "needs_off@0.1.0"), "{r:#}");
    let p = statuses(&mut app);
    let order: Vec<&str> = p["load_order"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let pos = |id: &str| order.iter().position(|o| o.starts_with(&format!("{id}@"))).unwrap();
    assert!(pos("off") < pos("needs_off"));
    assert_eq!(p["config"]["off"], json!(true));

    // Unknown ids are actionable.
    let e = app.call("assets.enable_package", json!({"id": "of"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "off"), "{e:?}");
    assert!(e.data["hint"].is_string());
    let e = app.call("assets.enable_package", json!({"id": "off", "enable": true})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "deny_unknown_fields");
}

#[test]
fn override_stack_implicit_explicit_and_remount() {
    let root = tmp_dir("overrides");
    let base = package(&root, "base", "1.0.0", "");
    write(&base, "data/a.txt", "base a");
    write(&base, "data/b.txt", "base b");
    write(&base, "data/only_base.txt", "only base");
    let m = package(
        &root,
        "zmod",
        "1.0.0",
        "[dependencies]\nbase = \"1\"\n[overrides]\n\"base:/data/b.txt\" = \"alt/b2.txt\"\n\"/data/missing.txt\" = \"alt/nope.txt\"\n",
    );
    write(&m, "data/a.txt", "mod a");
    write(&m, "alt/b2.txt", "mod b2");
    let mut app = app_with(vec![root.clone()]);

    assert_eq!(read_str(&app, "/data/a.txt"), "mod a", "topmost package wins");
    assert_eq!(read_str(&app, "base:/data/a.txt"), "base a", "qualified path reads one package");
    assert_eq!(read_str(&app, "base:/data/b.txt"), "mod b2", "explicit override");
    assert_eq!(read_str(&app, "/data/b.txt"), "mod b2", "explicit override applies to the stack path too");
    assert_eq!(read_str(&app, "/data/only_base.txt"), "only base");

    let info = app.call("assets.info", json!({"path": "/data/a.txt"})).unwrap();
    assert_eq!(info["resolution"]["canonical"], "zmod:/data/a.txt");
    assert_eq!(info["resolution"]["providers"], json!(["base", "zmod"]));
    let info = app.call("assets.info", json!({"path": "/data/b.txt"})).unwrap();
    assert!(info["resolution"]["overrides_applied"][0].as_str().unwrap().contains("override by zmod"), "{info:#}");
    let p = statuses(&mut app);
    assert!(p["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("nope.txt")), "{p:#}");

    let list = app.call("assets.list", json!({"prefix": "/data/"})).unwrap();
    let files = list["items"].as_array().unwrap_or_else(|| panic!("{list:#}"));
    let a = files.iter().find(|f| f["path"] == "/data/a.txt").unwrap();
    assert_eq!(a["package"], "zmod");
    assert_eq!(a["overrides"], json!(["base"]));

    // Disabling the mod: cached stack paths re-resolve and reload.
    let id_a = gv_assets::AssetPath::parse("/data/a.txt").unwrap().id();
    let g1 = app.world.runtime::<Assets>().unwrap().generation(id_a);
    app.call("assets.enable_package", json!({"id": "zmod", "enabled": false})).unwrap();
    settle(&mut app);
    let a = app.world.runtime::<Assets>().unwrap();
    assert_eq!(&*a.bytes(id_a).unwrap(), b"base a");
    assert!(a.generation(id_a) > g1, "reload bumps the generation");
    drop(a);
    let e = app.call("assets.request", json!({"path": "zmod:/data/a.txt", "wait": true})).unwrap_err();
    assert!(e.message.contains("disabled"), "{e:?}");
    assert!(e.data["hint"].as_str().unwrap().contains("assets.enable_package"), "{e:?}");

    // Missing files suggest near misses.
    let e = app.call("assets.request", json!({"path": "/data/a.tx", "wait": true})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "/data/a.txt"), "{e:?}");
    let e = app.call("assets.request", json!({"path": "../etc/passwd"})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.data["hint"].is_string());
}

#[test]
fn gvpk_archive_mounts_like_a_folder() {
    let src = tmp_dir("gvpk_src");
    let dir = package(&src, "packed", "2.0.0", "[scenes]\nstart = \"scenes/s.scene.json\"\n");
    write(&dir, "data/hello.txt", "hello from the archive");
    write(&dir, "data/empty.bin", "");
    write(&dir, ".hidden/secret.txt", "skipped");
    let bytes = gvpk::pack_dir(&dir).unwrap();
    assert_eq!(bytes, gvpk::pack_dir(&dir).unwrap(), "packing is deterministic");

    let root = tmp_dir("gvpk_root");
    std::fs::write(root.join("packed.gvpk"), &bytes).unwrap();
    let mut bad = bytes.clone();
    let n = bad.len();
    bad[n - 1] ^= 0x55;
    std::fs::write(root.join("corrupt.gvpk"), &bad).unwrap();
    std::fs::write(root.join("junk.gvpk"), b"not an archive").unwrap();

    let mut app = app_with(vec![root.clone()]);
    let p = statuses(&mut app);
    assert_eq!(p["load_order"], json!(["packed@2.0.0"]), "{p:#}");
    let packed = status(&p, "packed");
    assert_eq!(packed["archive"], json!(true));
    assert!(status(&p, "corrupt")["error"].as_str().unwrap().contains("hash"), "{p:#}");
    assert!(status(&p, "junk")["error"].as_str().unwrap().contains("gvpk"), "{p:#}");
    assert_eq!(p["start_scene"], "packed:/scenes/s.scene.json");

    assert_eq!(read_str(&app, "/data/hello.txt"), "hello from the archive");
    assert_eq!(read_str(&app, "packed:/data/empty.bin"), "");
    let e = app.call("assets.request", json!({"path": "/.hidden/secret.txt", "wait": true})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    let info = app.call("assets.info", json!({"path": "/data/hello.txt"})).unwrap();
    assert_eq!(info["resolution"]["source"]["kind"], "archive");
    assert!(info["resolution"]["range"].is_array(), "archive entries are byte ranges: {info:#}");

    // Async path through the queue too.
    app.call("assets.request", json!({"path": "/data/hello.txt", "priority": "high"})).unwrap();
    settle(&mut app);

    // A folder package in a later root shadows the archive (same id).
    let root2 = tmp_dir("gvpk_root2");
    let d2 = package(&root2, "packed", "2.1.0", "");
    write(&d2, "data/hello.txt", "hello from the folder");
    let mut app = app_with(vec![root.clone(), root2.clone()]);
    let p = statuses(&mut app);
    assert_eq!(p["load_order"], json!(["packed@2.1.0"]));
    assert!(p["packages"].as_array().unwrap().iter().any(|s| s["id"] == "packed" && s["state"] == "shadowed"), "{p:#}");
    assert_eq!(read_str(&app, "/data/hello.txt"), "hello from the folder");
}

/// A header-only archive announcing a huge index must fail its mount quickly, without sizing a
/// buffer from the header (assets-3: 4 GiB allocations natively, a 'capacity overflow' panic on
/// wasm32). Both through the default backend and the blocking sync backend.
#[test]
fn gvpk_hostile_index_lengths_fail_fast() {
    let root = tmp_dir("gvpk_hostile");
    let header = |index_offset: u64, index_len: u64| {
        let mut b = Vec::new();
        b.extend(gvpk::GVPK_MAGIC);
        b.extend(gvpk::GVPK_VERSION.to_le_bytes());
        b.extend(index_offset.to_le_bytes());
        b.extend(index_len.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b
    };
    std::fs::write(root.join("huge.gvpk"), header(32, 0xFFFF_FFFF)).unwrap();
    std::fs::write(root.join("four_gib.gvpk"), header(32, 1 << 32)).unwrap();
    std::fs::write(root.join("past_end.gvpk"), header(32, 1 << 20)).unwrap();
    std::fs::write(root.join("wraps.gvpk"), header(u64::MAX - 4, 64)).unwrap();
    package(&root, "fine", "1.0.0", "");
    for backend in ["default", "sync"] {
        let t0 = std::time::Instant::now();
        let mut app = match backend {
            "sync" => app_with_backend(vec![root.clone()], Box::new(gv_assets::io::SyncBackend::default())),
            _ => app_with(vec![root.clone()]),
        };
        settle(&mut app);
        let p = statuses(&mut app);
        assert_eq!(p["load_order"], json!(["fine@1.0.0"]), "{backend}: {p:#}");
        for id in ["huge", "four_gib", "past_end", "wraps"] {
            let e = status(&p, id)["error"].as_str().unwrap_or_else(|| panic!("{backend}: {id} mounted: {p:#}"));
            assert!(e.contains("gvpk") || e.contains("beyond the end"), "{backend}: {id}: {e}");
        }
        assert!(status(&p, "huge")["error"].as_str().unwrap().contains("limit"), "{p:#}");
        assert!(t0.elapsed() < std::time::Duration::from_secs(5), "{backend}: mount took {:?}", t0.elapsed());
    }
}

#[test]
fn repo_packages_core_and_test_mod() {
    let mut app = app_with(vec![repo_packages()]);
    let p = statuses(&mut app);
    assert_eq!(p["load_order"], json!(["core@0.1.0"]), "{p:#}");
    assert_eq!(status(&p, "test_mod")["state"], "disabled");
    assert_eq!(p["start_scene"], "core:/scenes/sandbox.scene.json");
    let info = app.call("assets.info", json!({"path": "/prefabs/marker.prefab.json"})).unwrap();
    assert_eq!(info["resolution"]["canonical"], "core:/prefabs/marker.prefab.json");

    app.call("assets.enable_package", json!({"id": "test_mod"})).unwrap();
    let p = statuses(&mut app);
    assert_eq!(p["load_order"], json!(["core@0.1.0", "test_mod@0.1.0"]));
    let info = app.call("assets.info", json!({"path": "/prefabs/marker.prefab.json"})).unwrap();
    assert_eq!(info["resolution"]["canonical"], "test_mod:/prefabs/marker.prefab.json", "implicit override");
    let info = app.call("assets.info", json!({"path": "/prefabs/pair.prefab.json"})).unwrap();
    assert_eq!(info["resolution"]["canonical"], "test_mod:/prefabs/long_pair.prefab.json", "explicit override");
    let scenes = app.call("scene.list", json!({})).unwrap();
    let names: Vec<&str> = scenes["scenes"].as_array().unwrap().iter().map(|s| s["path"].as_str().unwrap()).collect();
    assert_eq!(names, ["/scenes/mod_demo.scene.json", "/scenes/sandbox.scene.json"]);
    assert!(app.call("assets.stats", json!({})).unwrap()["packages_loaded"] == 2);
}

/// assets-5: files the mount walk hides (dotfiles, hidden folders, symlinks) stay hidden when a
/// path is resolved after mounting (`assets.request`, `assets.info`), and `scene.save` never
/// writes through a symlinked folder or into a hidden one.
#[test]
fn hidden_and_symlinked_files_stay_out_of_packages() {
    let root = tmp_dir("hidden_files");
    let d = package(&root, "game", "1.0.0", "");
    let mut app = app_with_backend(vec![root.clone()], Box::new(gv_assets::io::SyncBackend::new()));
    settle(&mut app);
    // Created after mounting: plain files are picked up, hidden ones are not.
    write(&d, ".env", "SECRET=1");
    write(&d, ".git/config", "secret");
    write(&d, "late/new.txt", "fresh");
    assert_eq!(read_str(&app, "/late/new.txt"), "fresh");
    let hidden = |app: &mut gv_core::App, path: &str| {
        let e = app.call("assets.request", json!({"path": path, "wait": true})).unwrap_err();
        assert_eq!(e.code, codes::NOT_FOUND, "{path}: {e:?}");
        let info = app.call("assets.info", json!({"path": path})).unwrap();
        assert!(info["resolution"]["error"].is_string(), "{path}: {info:#}");
        assert!(info.get("text_preview").is_none_or(Value::is_null), "{path} leaked: {info:#}");
    };
    for path in ["/.env", "game:/.env", "/.git/config"] {
        hidden(&mut app, path);
    }
    let e = app.call("scene.save", json!({"path": "game:/.hidden/x.scene.json"})).unwrap_err();
    assert!(e.message.contains("hidden"), "{e:?}");
    assert!(!d.join(".hidden").exists());

    #[cfg(unix)]
    {
        let outside = tmp_dir("hidden_files_outside");
        write(&outside, "secret.txt", "OUTSIDE");
        std::os::unix::fs::symlink(outside.join("secret.txt"), d.join("notes.txt")).unwrap();
        std::os::unix::fs::symlink(&outside, d.join("linkdir")).unwrap();
        for path in ["/notes.txt", "game:/notes.txt", "/linkdir/secret.txt"] {
            hidden(&mut app, path);
        }
        let e = app.call("scene.save", json!({"path": "game:/linkdir/escaped.scene.json"})).unwrap_err();
        assert!(e.message.contains("symlink"), "{e:?}");
        assert!(!outside.join("escaped.scene.json").exists(), "wrote outside the package");
        let e = app.call("scene.save", json!({"path": "game:/linkdir/sub/escaped.scene.json"})).unwrap_err();
        assert!(e.message.contains("symlink"), "{e:?}");
        assert!(!outside.join("sub").exists(), "created a folder outside the package");
        // A plain path still saves.
        app.call("scene.save", json!({"path": "game:/scenes/ok.scene.json"})).unwrap();
        assert!(d.join("scenes/ok.scene.json").is_file());
    }
}
