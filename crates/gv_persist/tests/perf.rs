//! Performance measurements quoted in docs/systems/persistence.md. Ignored by default; run with
//! `cargo test -p gv_persist --release --test perf -- --ignored --nocapture` (and `cargo wtest`).
use gv_core::{App, Transform2D, json};
use gv_persist::{MemoryStorage, Persist, PersistPlugin};
use std::path::PathBuf;

fn now() -> f64 {
    gv_core::perf::now()
}

fn world(n: usize, app: &mut App) {
    for i in 0..n {
        let e = app.world.spawn_named(&format!("e{i}"));
        app.world.insert(e, Transform2D { pos: [i as f32, 0.5], rot: 0.1 });
    }
}

#[test]
#[ignore]
fn perf_numbers() {
    let target = if cfg!(target_os = "emscripten") { "wasm/node" } else { "native" };
    println!("== gv_persist perf ({target}, {}) ==", if cfg!(debug_assertions) { "debug" } else { "release" });
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_persist_perf").join(target);
    let _ = std::fs::remove_dir_all(&dir);
    for (label, n) in [("1k", 1_000), ("10k", 10_000), ("100k", 100_000)] {
        for backend in ["memory", "dir"] {
            let mut app = App::new();
            if backend == "memory" {
                app.world.insert_runtime(Persist::new(Box::new(MemoryStorage::new())));
            }
            app.add_plugin(PersistPlugin { data_dir: Some(dir.clone()), ..PersistPlugin::default() });
            world(n, &mut app);
            let t = now();
            let r = app.call("save.write", json!({"name": format!("p{label}")})).unwrap();
            let ws = (now() - t) * 1000.0;
            let t = now();
            app.call("save.load", json!({"name": format!("p{label}")})).unwrap();
            let ls = (now() - t) * 1000.0;
            let t = now();
            let l = app.call("save.list", json!({})).unwrap();
            let ll = (now() - t) * 1000.0;
            println!(
                "{label} entities ({backend}): file {:.2} MiB, save.write {ws:.2} ms, save.load {ls:.2} ms, save.list ({} saves) {ll:.2} ms",
                r["bytes"].as_f64().unwrap() / 1048576.0,
                l["saves"].as_array().unwrap().len()
            );
        }
    }
}
