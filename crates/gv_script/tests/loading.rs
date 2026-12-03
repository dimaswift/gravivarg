//! Script sources and the loading gate, with files on disk loaded lazily (no mount-time
//! preload: the case of a file nobody preloaded): mods whose source is still loading, and a
//! script first used by an entity spawned mid-run. Native and `cargo wtest -p gv_script`.
use gv_assets::{Assets, AssetsConfig, AssetsPlugin, io::SyncBackend};
use gv_core::{App, codes, json};
use gv_script::{Mods, ScriptPlugin};
use serde_json::Value;
use std::path::PathBuf;

const MAIN: &str = include_str!("../../../packages/core/scripts/main.lua");

/// A fresh package `pk` under the cargo tmp dir with `files`.
fn package(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_script").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    let d = root.join("pk");
    std::fs::create_dir_all(d.join("scripts")).unwrap();
    std::fs::write(d.join("package.toml"), "[package]\nid = \"pk\"\nversion = \"1.0.0\"\n").unwrap();
    for (p, s) in files {
        std::fs::write(d.join(p), s).unwrap();
    }
    root
}

/// Assets over `root` without preload (every script loads on first request, through IO).
fn lazy_app(root: PathBuf) -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    let cfg = AssetsConfig { preload: false, hot_reload: false, ..AssetsConfig::default() };
    app.world.insert_runtime(Assets::with_backend(vec![root], Box::new(SyncBackend::new()), cfg));
    app.add_plugin(AssetsPlugin { roots: Vec::new() });
    app.add_plugin(ScriptPlugin::default());
    app
}

/// What a driver does between frames: poll IO (completions land here only).
fn frame(app: &mut App) {
    gv_assets::pump(app);
}

/// script-2 / gap1-1: load_mod with a source still loading registers the mod (pending) instead
/// of failing; the loading gate holds ticks until it arrives and on_load runs at the first tick.
#[test]
fn load_mod_with_a_loading_source_is_pending_and_loads_at_tick_0() {
    let mut app = lazy_app(package("mod_pending", &[("scripts/main.lua", MAIN)]));
    frame(&mut app);
    let r = app.call("script.load_mod", json!({"package": "pk", "src": "pk:/scripts/main.lua"})).unwrap();
    assert_eq!(r["pending"], true, "{r}");
    assert_eq!(r["hooks"], json!([]), "{r}");
    let m = app.world.resource::<Mods>().mods[0].clone();
    assert!(m.enabled && !m.loaded, "{m:?}");
    // The source is Critical: no tick before it is there.
    let e = app.call("sim.step", json!({"ticks": 1})).unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE, "{e}");
    frame(&mut app);
    app.call("sim.step", json!({"ticks": 3})).unwrap();
    let m = app.world.resource::<Mods>().mods[0].clone();
    assert!(m.loaded && m.error.is_none(), "{m:?}");
    assert_eq!(Value::Object(m.vars.0), json!({"loaded_at": 0, "ticks": 3, "signals": {}}), "on_load ran at tick 0");
    // Loading again once the source is there is immediate (not pending).
    let r = app.call("script.load_mod", json!({"package": "pk", "src": "pk:/scripts/main.lua"})).unwrap();
    assert_eq!(r["pending"], false, "{r}");
    assert!(r["hooks"].as_array().unwrap().contains(&json!("on_load")), "{r}");
}

const SPAWNER: &str = r#"
function on_tick(self)
    if gv.tick() == 2 and not self.vars.spawned then
        self.vars.spawned = gv.spawn({ name = "child", components = {
            ["core.Transform2D"] = { pos = { 0, 0 } },
            ["script.Script"] = { src = "pk:/scripts/child.lua" } } })
    end
end
"#;
const CHILD: &str = r#"
function on_spawn(self) self.vars.spawned_at = gv.tick() end
function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end
"#;

fn spawner_app(name: &str) -> App {
    let mut app = lazy_app(package(name, &[("scripts/spawner.lua", SPAWNER), ("scripts/child.lua", CHILD)]));
    frame(&mut app);
    app.call("entity.spawn", json!({"name": "spawner", "components": {"script.Script": {"src": "pk:/scripts/spawner.lua"}}})).unwrap();
    app
}

fn child_vars(app: &App) -> Value {
    let c = app.world.find_by_name("child");
    assert_eq!(c.len(), 1);
    Value::Object(app.world.get_cloned::<gv_script::Script>(c[0]).unwrap().vars.0)
}

/// script-1: a script first used by an entity spawned mid-run gives the same result whatever
/// the batching: the batch ends at the tick that requested it, and it runs from the next tick.
#[test]
fn a_script_first_used_mid_run_starts_at_the_same_tick_for_every_driver() {
    const N: u64 = 10;
    let drive = |chunk: u64, name: &str| {
        let mut app = spawner_app(name);
        let mut guard = 0;
        while app.world.tick < N {
            match app.call("sim.step", json!({"ticks": chunk.min(N - app.world.tick)})) {
                Ok(r) if r["stopped"].is_null() => {}
                _ => frame(&mut app), // refused or stopped at a load: let IO complete
            }
            guard += 1;
            assert!(guard < 100);
        }
        app
    };
    let one = drive(N, "drv_one");
    let h = one.state_hash_hex();
    let v = child_vars(&one);
    assert_eq!(v, json!({"spawned_at": 3, "n": 7}), "the child starts at the tick after its spawn");
    for chunk in [1, 3] {
        let a = drive(chunk, &format!("drv_{chunk}"));
        assert_eq!(a.state_hash_hex(), h, "sim.step chunks of {chunk}");
    }
    // Real-time frames (4 ticks each), IO polled between frames.
    let mut u = spawner_app("drv_update");
    let dt = u.world.resource::<gv_core::Time>().dt as f64;
    frame(&mut u);
    while u.world.tick < N {
        u.update(dt * 4.0);
        frame(&mut u);
    }
    let mut c = drive(1, "drv_cmp");
    if u.world.tick > N {
        while c.world.tick < u.world.tick {
            c.call("sim.step", json!({"ticks": 1})).unwrap();
        }
    }
    assert_eq!(u.state_hash_hex(), c.state_hash_hex(), "update(4 ticks per frame)");
}
