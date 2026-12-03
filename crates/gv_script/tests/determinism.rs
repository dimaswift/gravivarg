//! Determinism: snapshot/restore mid-run, JSON round trip, the cross-platform golden hash and
//! the float self-check. Run natively AND under node (`cargo wtest -p gv_script`): the golden
//! hash must be the same on both.
mod common;
use common::*;
use gv_core::{App, Transform2D, json};
use gv_script::{FloatParity, ScriptPlugin};

/// Wanderers (trig + rng + signals), spinners, echo ping-pong and the core mod.
fn scene() -> App {
    let mut app = app_with(ScriptPlugin::default().with_mod("core", "core:/scripts/main.lua"));
    app.seed(7);
    for i in 0..24 {
        let e = spawn(&mut app, "core:/scripts/wanderer.lua", json!({}));
        app.world.get_mut::<Transform2D>(e).unwrap().pos = [(i % 5) as f32 - 2.0, (i / 5) as f32 - 2.0];
    }
    for i in 0..4 {
        spawn(&mut app, "core:/scripts/spinner.lua", json!({"speed": 1.0 + i as f64 * 0.75}));
    }
    let a = spawn(&mut app, "core:/scripts/echo.lua", json!({"max": 5}));
    let b = spawn(&mut app, "core:/scripts/echo.lua", json!({"max": 5}));
    put(
        &mut app,
        "core:/scripts/pinger.lua",
        &format!("function on_tick(self) if gv.tick() % 30 == 0 then gv.signal('{a}', 'ping', {{n = 0, from = '{b}'}}) end end"),
    );
    spawn(&mut app, "core:/scripts/pinger.lua", json!({}));
    app
}

#[test]
fn snapshot_restore_mid_run_is_identical() {
    let mut a = scene();
    a.step(45);
    let snap = a.snapshot().unwrap();
    a.step(60);
    let straight = a.state_hash();

    // Same app (VM keeps its compiled chunks).
    let mut b = scene();
    b.step(45);
    b.restore(&snap).unwrap();
    b.step(60);
    assert_eq!(b.state_hash(), straight, "restore into a running app diverged");

    // Fresh app (new VM: chunks recompile, top-level code runs again).
    let mut c = scene();
    c.restore(&snap).unwrap();
    assert_eq!(c.snapshot().unwrap(), snap, "re-snapshot after restore must be byte-identical");
    c.step(60);
    assert_eq!(c.state_hash(), straight, "restore into a fresh app diverged");
}

#[test]
fn json_snapshot_round_trip_is_exact() {
    let mut a = scene();
    a.step(40);
    let h = a.state_hash_hex();
    let j = a.call("snapshot.export", json!({"format": "json", "full": true})).unwrap();
    a.step(20);
    let after = a.state_hash_hex();
    a.call("snapshot.import", json!({"format": "json", "data": j})).unwrap();
    assert_eq!(a.state_hash_hex(), h);
    a.step(20);
    assert_eq!(a.state_hash_hex(), after);
}

#[test]
fn same_seed_same_result_different_seed_different_result() {
    let run = |seed| {
        let mut a = scene();
        a.seed(seed);
        a.step(90);
        a.state_hash()
    };
    assert_eq!(run(1), run(1));
    assert_ne!(run(1), run(2));
}

/// Golden: the same value must come out on aarch64-apple-darwin and wasm32-unknown-emscripten.
/// The scene uses libm trig, core.Rng, signals and integer `%`; if you change the scene or a
/// script it runs, update GOLDEN (and say so in the commit).
#[test]
fn golden_state_hash_matches_across_platforms() {
    let mut a = scene();
    a.step(300);
    let h = a.state_hash_hex();
    let errs = errors(&mut a);
    assert!(errs.is_empty(), "scene must run cleanly: {errs:?}");
    eprintln!("golden hash = {h}");
    assert_eq!(h, GOLDEN, "state hash changed: determinism broken or scene/scripts changed");
}
const GOLDEN: &str = "faab401643453a45";

/// Run `steps` after restoring `snap` both into `same` (the app that took it, after it ran on and
/// changed things) and into a fresh app built by `fresh`; both must end in the same state.
fn same_and_fresh_restore_agree(mut same: App, fresh: impl Fn() -> App, snap: &[u8], after: impl Fn(&mut App)) -> (App, App) {
    same.restore(snap).unwrap();
    after(&mut same);
    let mut f = fresh();
    f.restore(snap).unwrap();
    after(&mut f);
    assert_eq!(same.state_hash_hex(), f.state_hash_hex(), "a restore in this process must continue like one in a fresh engine");
    (same, f)
}

#[test]
fn restore_forgets_mods_and_chunks_loaded_after_the_snapshot() {
    // script-7: a mod loaded after the snapshot kept its globals in the VM's package env, so
    // package scripts still saw them after snapshot.load.
    let make = || {
        let mut app = app();
        put(&mut app, "core:/scripts/evil.lua", "CONFIG = {speed = 5}\nfunction on_tick(self) end");
        put(&mut app, "core:/scripts/user.lua", "function on_tick(self) self.vars.speed = CONFIG and CONFIG.speed or -1 end");
        app
    };
    let mut a = make();
    a.step(2);
    let snap = a.snapshot().unwrap();
    a.call("script.load_mod", json!({"package": "core", "src": "core:/scripts/evil.lua"})).unwrap();
    a.step(2);
    let (a, _) = same_and_fresh_restore_agree(a, make, &snap, |app| {
        spawn(app, "core:/scripts/user.lua", json!({}));
        app.step(3);
    });
    let list = {
        let mut a = a;
        a.call("script.list", json!({})).unwrap()
    };
    assert_eq!(list["mods"], json!([]));
    assert_eq!(list["mod_scripts"], json!({}), "no stale mod chunk after restore: {list}");
}

#[test]
fn hooks_cannot_keep_state_in_top_level_locals() {
    // determinism-5 / script-10: state outside self.vars is not in snapshots, so restores
    // diverged. Captured tables are frozen; changing a captured local fails the script.
    let mut app = app();
    put(&mut app, "test:/counter.lua", "local n = 0\nfunction on_tick(self) n += 1; self.vars.n = n end");
    put(&mut app, "test:/table.lua", "local T = {}\nfunction on_tick(self) T.x = (T.x or 0) + 1 end");
    put(
        &mut app,
        "test:/swap.lua",
        "local cache\nlocal function get() if not cache then cache = {1} end return cache end\nfunction on_tick(self) self.vars.c = #get() end",
    );
    put(
        &mut app,
        "test:/co.lua",
        "COUNTER = coroutine.wrap(function() local i = 0 while true do i += 1 coroutine.yield(i) end end)\nfunction on_tick(self) self.vars.co = COUNTER() end",
    );
    put(&mut app, "test:/helper.lua", "local hits = 0\nlocal function bump() hits += 1 end\nfunction on_tick(self) bump() end");
    put(
        &mut app,
        "test:/fine.lua",
        "local SPEED = 2\nlocal LIMITS = {lo = 0, hi = 10}\nlocal function clamp(x) return math.max(LIMITS.lo, math.min(LIMITS.hi, x)) end\n\
         function on_tick(self) local n = 0; local function inc() n += 1 end; inc(); inc(); self.vars.v = clamp((self.vars.v or 0) + SPEED * n) end",
    );
    let names = ["counter", "table", "swap", "co", "helper"];
    let bad: Vec<_> = names.iter().map(|n| spawn(&mut app, &format!("test:/{n}.lua"), json!({}))).collect();
    let fine = spawn(&mut app, "test:/fine.lua", json!({}));
    app.step(3);
    for (n, e) in names.iter().zip(&bad) {
        let s = script(&app, *e);
        assert!(!s.enabled, "{n}: {s:?}");
        let err = s.error.unwrap();
        let why = match *n {
            "table" => "readonly",
            "co" => "coroutine",
            _ => "top-level local",
        };
        assert!(err.contains(why), "{n}: {err}");
    }
    assert_eq!(vars(&app, bad[0])["n"], json!(1), "the hook that changed it ran once, then the script stopped");
    let s = script(&app, fine);
    assert!(s.enabled, "{:?}", s.error);
    assert_eq!(vars(&app, fine)["v"], json!(10));
    let errs = errors(&mut app);
    let local = errs.iter().find(|e| e["src"] == "test:/counter.lua").unwrap();
    assert!(local["hint"].as_str().unwrap().contains("self.vars"), "{local}");
}

#[test]
fn restore_mid_run_matches_a_fresh_engine_with_scripts_and_mods() {
    let mut a = scene();
    a.step(30);
    let snap = a.snapshot().unwrap();
    a.step(25);
    same_and_fresh_restore_agree(a, scene, &snap, |app| {
        app.step(40);
    });
}

#[test]
fn transcendental_math_is_libm() {
    let mut app = app();
    let r = eval(
        &mut app,
        "local out = {} for i = 1, 50 do local x = i * 0.37 - 7 \
         out[i] = {math.sin(x), math.cos(x), math.tan(x), math.atan2(x, 1.3), math.exp(x / 4), math.log(i * 0.91), \
         math.pow(1.1, x), math.asin(x / 12), math.acos(x / 12), math.atan(x), math.sinh(x / 3), math.tanh(x), math.log10(i), math.log(i, 2)} end return out",
    )
    .unwrap();
    for (i, row) in r.as_array().unwrap().iter().enumerate() {
        let i = (i + 1) as f64;
        let x = i * 0.37 - 7.0;
        let want = [
            libm::sin(x),
            libm::cos(x),
            libm::tan(x),
            libm::atan2(x, 1.3),
            libm::exp(x / 4.0),
            libm::log(i * 0.91),
            libm::pow(1.1, x),
            libm::asin(x / 12.0),
            libm::acos(x / 12.0),
            libm::atan(x),
            libm::sinh(x / 3.0),
            libm::tanh(x),
            libm::log10(i),
            libm::log2(i),
        ];
        for (k, w) in want.iter().enumerate() {
            let got = row[k].as_f64().unwrap();
            assert_eq!(got.to_bits(), w.to_bits(), "row {i} fn {k}: {got} vs {w}");
        }
    }
    // Constant folding must not bypass the replacement either.
    assert_eq!(eval(&mut app, "return math.sin(0.5)").unwrap().as_f64().unwrap().to_bits(), libm::sin(0.5).to_bits());
    assert_eq!(eval(&mut app, "return 2 ^ 0.5").unwrap().as_f64().unwrap().to_bits(), libm::pow(2.0, 0.5).to_bits());
}

#[test]
fn rng_is_core_rng() {
    let mut app = app();
    app.seed(42);
    let r = eval(&mut app, "return {math.random(), math.random(6), math.random(-3, 3), gv.rng():int(1, 100), gv.rng():float()}").unwrap();
    let r2 = {
        let mut b = common::app();
        b.seed(42);
        eval(&mut b, "return {math.random(), math.random(6), math.random(-3, 3), gv.rng():int(1, 100), gv.rng():float()}").unwrap()
    };
    assert_eq!(r, r2);
    let f = r[0].as_f64().unwrap();
    assert!((0.0..1.0).contains(&f));
    let err = app.call("script.eval", json!({"code": "math.random(3, 1)"})).unwrap_err();
    assert!(err.data["message"].as_str().unwrap().contains("interval is empty"), "{err}");
    let err = app.call("script.eval", json!({"code": "math.random(1.5)"})).unwrap_err();
    assert!(err.data["message"].as_str().unwrap().contains("no integer representation"), "{err}");
    // randomseed re-seeds core.Rng (serialized), not a hidden VM generator.
    eval(&mut app, "math.randomseed(42)").unwrap();
    assert_eq!(
        eval(&mut app, "return {math.random(), math.random(6), math.random(-3, 3), gv.rng():int(1, 100), gv.rng():float()}").unwrap(),
        r2
    );
}

/// `%`, `^`, math.lerp and vector math also match wasm when Luau is built without FP contraction
/// (LUAU_CXXFLAGS=-ffp-contract=off) and the `pow` override is linked. The engine checks this at
/// startup and reports it in script.stats.float_parity.
#[test]
fn float_parity_self_check() {
    let app = app();
    let stats = {
        let mut app = app;
        app.call("script.stats", json!({})).unwrap()
    };
    let parity: FloatParity = FloatParity {
        fma_contraction: stats["float_parity"]["fma_contraction"].as_bool().unwrap(),
        pow_is_libm: stats["float_parity"]["pow_is_libm"].as_bool().unwrap(),
    };
    assert!(parity.pow_is_libm, "the C pow override must be linked: {parity:?}");
    let strict = cfg!(target_family = "wasm") || option_env!("LUAU_CXXFLAGS").is_some_and(|f| f.contains("-ffp-contract=off"));
    if strict {
        assert!(parity.ok(), "{parity:?}");
    } else if parity.fma_contraction {
        eprintln!(
            "note: Luau was built with FP contraction; '%', math.lerp and vector math may differ from wasm (set LUAU_CXXFLAGS=-ffp-contract=off)"
        );
    }
}
