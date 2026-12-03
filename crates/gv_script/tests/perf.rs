//! Cost per scripted entity per tick (1000 entities). Numbers are printed (run with
//! `--nocapture`, add `--release` for representative values) and documented in
//! docs/systems/scripting.md. The assertion is only a loose regression guard.
mod common;
use common::*;
use gv_core::{App, json};

fn measure(app: &mut App, n: usize, ticks: u64) -> f64 {
    app.step(5); // compile + on_spawn + warm caches
    let t0 = gv_core::perf::now();
    app.step(ticks);
    let secs = gv_core::perf::now() - t0;
    secs * 1e6 / (n as f64 * ticks as f64)
}

#[test]
fn cost_per_scripted_entity_per_tick() {
    const N: usize = 1000;
    const TICKS: u64 = 60;
    let mut rows = Vec::new();

    let mut app = common::app();
    put(&mut app, "test:/empty.lua", "function on_tick(self, dt) end");
    for _ in 0..N {
        spawn(&mut app, "test:/empty.lua", json!({}));
    }
    rows.push(("empty on_tick", measure(&mut app, N, TICKS)));

    let mut app = common::app();
    put(&mut app, "test:/vars.lua", "function on_tick(self, dt) self.vars.t += dt; self.vars.n += 1 end");
    for _ in 0..N {
        spawn(&mut app, "test:/vars.lua", json!({"t": 0.0, "n": 0, "name": "x", "list": [1, 2, 3]}));
    }
    rows.push(("vars read/write", measure(&mut app, N, TICKS)));

    let mut app = common::app();
    for i in 0..N {
        spawn(&mut app, "core:/scripts/spinner.lua", json!({"speed": 1.0 + (i % 7) as f64}));
    }
    let spinner = measure(&mut app, N, TICKS);
    rows.push(("spinner.lua (gv.get + gv.set)", spinner));

    let mut app = common::app();
    app.seed(3);
    for _ in 0..N {
        spawn(&mut app, "core:/scripts/wanderer.lua", json!({}));
    }
    rows.push(("wanderer.lua (rng, trig, signals)", measure(&mut app, N, TICKS)));
    let stats = app.call("script.stats", json!({})).unwrap();

    eprintln!(
        "cost per scripted entity per tick ({N} entities, {TICKS} ticks, {} build):",
        if cfg!(debug_assertions) { "debug" } else { "release" }
    );
    for (what, us) in &rows {
        eprintln!("  {what:<36} {us:>8.2} us");
    }
    eprintln!("  lua memory with {N} wanderers: {} KiB", stats["memory_bytes"].as_u64().unwrap() / 1024);
    assert!(spinner < 500.0, "spinner costs {spinner} us per entity per tick");
}

/// How long a runaway hook runs before the default budget kills it.
#[test]
fn kill_latency_with_default_budget() {
    let mut app = common::app();
    put(&mut app, "test:/spin.lua", "function on_tick(self) while true do end end");
    put(&mut app, "test:/work.lua", "function on_tick(self) local t = {} while true do t[#t % 64 + 1] = {x = 1} end end");
    let a = spawn(&mut app, "test:/spin.lua", json!({}));
    let b = spawn(&mut app, "test:/work.lua", json!({}));
    app.step(1); // compile
    let s = app.call("script.stats", json!({"reset": true})).unwrap();
    assert_eq!(s["kills"], json!(2));
    let errs = errors(&mut app);
    assert!(errs.iter().all(|e| e["kind"] == "budget"), "{errs:?}");
    for (e, what) in [(a, "empty loop"), (b, "allocating loop")] {
        // Run the same hook again under eval to time it alone.
        let src = script(&app, e).src;
        let t0 = gv_core::perf::now();
        let r = app.call("script.eval", json!({"code": "on_tick(self)", "entity": e, "budget": gv_script::DEFAULT_HOOK_BUDGET}));
        let ms = (gv_core::perf::now() - t0) * 1e3;
        assert_eq!(r.unwrap_err().data["kind"], json!("budget"));
        eprintln!("kill after {} interrupts ({what}, {src}): {ms:.1} ms", gv_script::DEFAULT_HOOK_BUDGET);
        assert!(ms < 5000.0);
    }
}
