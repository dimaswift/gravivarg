//! Sandbox, budgets, memory limit, watchdog, size limits, the host-method policy and script.eval
//! error shapes.
mod common;
use common::*;
use gv_core::{Transform2D, codes, json};
use gv_script::{ScriptPlugin, Vars};
use serde_json::Value;

#[test]
fn dangerous_globals_are_gone() {
    let mut app = app();
    let r = eval(
        &mut app,
        "return {loadstring = loadstring, load = load, getfenv = getfenv, setfenv = setfenv, require = require, \
         dofile = dofile, loadfile = loadfile, os = os, io = io, package = package, collectgarbage = collectgarbage, \
         dump = string.dump, gcinfo = gcinfo, debug_getinfo = debug and debug.getinfo, debug_sethook = debug and debug.sethook}",
    )
    .unwrap();
    assert_eq!(r, json!({}), "all of these must be nil");
}

#[test]
fn sandbox_escapes_are_blocked() {
    let mut app = app();
    let attempts = [
        ("loadstring", "return loadstring('return 1')()"),
        ("getfenv", "return getfenv(1)"),
        ("setfenv", "setfenv(1, {})"),
        ("string.dump", "return string.dump(print)"),
        ("os.execute", "return os.execute('echo pwned')"),
        ("io.open", "return io.open('/etc/passwd')"),
        ("require", "return require('os')"),
        ("setmetatable on globals", "setmetatable(_G, {__index = function() return 1 end})"),
        ("rawset on a library", "rawset(math, 'sin', function() return 0 end)"),
        ("replace a library function", "math.sin = function() return 0 end"),
        ("replace the gv table", "gv.call = print"),
        ("string metatable", "getmetatable('').__index = {}"),
        ("rawset on string metatable", "rawset(getmetatable(''), '__index', {})"),
        ("define a global", "_G.x = 1"),
    ];
    for (what, code) in attempts {
        let r = app.call("script.eval", json!({"code": code}));
        // Either an error, or a harmless result (e.g. a plain new env table) -- never an effect.
        match r {
            Err(e) => {
                assert_eq!(e.code, codes::SCRIPT_ERROR, "{what}: {e}");
                assert!(e.data["kind"] == "runtime" || e.data["kind"] == "syntax", "{what}: {e}");
            }
            Ok(v) => panic!("{what}: escape attempt succeeded: {v}"),
        }
    }
    // Nothing changed.
    assert_eq!(eval(&mut app, "return math.sin(0)").unwrap(), json!(0));
    assert_eq!(eval(&mut app, "return type(gv.call)").unwrap(), json!("function"));
    assert_eq!(eval(&mut app, "return ('x'):rep(3)").unwrap(), json!("xxx"));
}

#[test]
fn eval_globals_do_not_leak_between_calls_or_scripts() {
    let mut app = app();
    assert_eq!(eval(&mut app, "leak = 42; return leak").unwrap(), json!(42));
    assert_eq!(eval(&mut app, "return leak").unwrap(), json!(null));
    put(&mut app, "test:/a.lua", "SECRET = 'a'\nfunction on_tick(self) end");
    put(&mut app, "test:/b.lua", "function on_tick(self) self.vars.seen = SECRET end");
    spawn(&mut app, "test:/a.lua", json!({}));
    let b = spawn(&mut app, "test:/b.lua", json!({}));
    app.step(1);
    assert_eq!(vars(&app, b), json!({}), "script b cannot see script a's globals");
}

#[test]
fn infinite_loop_is_killed_and_engine_keeps_running() {
    let mut app = app();
    put(&mut app, "test:/loop.lua", "function on_tick(self) self.vars.n = 1 while true do end end");
    put(&mut app, "test:/pcall_loop.lua", "function on_tick(self) pcall(function() while true do end end) self.vars.escaped = true end");
    put(
        &mut app,
        "test:/sort_loop.lua",
        "function on_tick(self) local t = {3, 2, 1} pcall(table.sort, t, function(a, b) while true do end end) self.vars.escaped = true end",
    );
    put(&mut app, "test:/recurse.lua", "local function f(n) return f(n + 1) + 1 end\nfunction on_tick(self) f(0) end");
    let looping = spawn(&mut app, "test:/loop.lua", json!({}));
    let pcalled = spawn(&mut app, "test:/pcall_loop.lua", json!({}));
    let sorted = spawn(&mut app, "test:/sort_loop.lua", json!({}));
    let recursing = spawn(&mut app, "test:/recurse.lua", json!({}));
    let spinner = spawn(&mut app, "core:/scripts/spinner.lua", json!({}));

    let t0 = gv_core::perf::now();
    app.step(3);
    let secs = gv_core::perf::now() - t0;
    assert!(secs < 10.0, "kills must be bounded in time: {secs} s");

    for e in [looping, pcalled, sorted] {
        let s = script(&app, e);
        assert!(!s.enabled, "{s:?}");
        assert!(s.error.as_deref().unwrap().starts_with("killed: budget of 1000000 interrupts exceeded"), "{s:?}");
        assert_eq!(vars(&app, e).get("escaped"), None, "pcall cannot catch a kill");
    }
    let s = script(&app, recursing);
    assert!(!s.enabled);
    assert!(s.error.as_deref().unwrap().contains("stack overflow"), "{s:?}");
    assert!(script(&app, spinner).enabled);
    assert!(app.world.get::<Transform2D>(spinner).unwrap().rot > 0.0, "other scripts keep running");

    let errs = errors(&mut app);
    let kills: Vec<_> = errs.iter().filter(|e| e["kind"] == "budget").collect();
    assert_eq!(kills.len(), 3, "{errs:?}");
    assert!(kills[0]["message"].as_str().unwrap().contains("test:/loop.lua:1"), "kill location: {:?}", kills[0]);
    assert!(kills[0]["hint"].as_str().unwrap().contains("hook_budget"));
    assert_eq!(app.call("script.stats", json!({})).unwrap()["kills"], json!(3));
    assert_eq!(app.world.tick, 3, "the engine kept ticking");

    // The VM is healthy afterwards.
    assert_eq!(eval(&mut app, "return 1 + 1").unwrap(), json!(2));
}

#[test]
fn kill_point_is_deterministic() {
    // Each loop iteration draws from core.Rng: the kill point decides the final RNG state.
    let run = || {
        let mut app = app();
        app.call("world.set_resource", json!({"name": "script.Settings", "value": {"hook_budget": 5000, "max_signal_rounds": 8}})).unwrap();
        put(&mut app, "test:/draw.lua", "function on_tick(self) while true do gv.rng():float() end end");
        let e = spawn(&mut app, "test:/draw.lua", json!({}));
        app.step(1);
        assert!(!script(&app, e).enabled);
        (app.world.resource::<gv_core::Rng>().clone(), app.state_hash())
    };
    let (rng_a, hash_a) = run();
    let (rng_b, hash_b) = run();
    assert_eq!(hash_a, hash_b);
    assert_eq!(rng_a, rng_b);
    assert_ne!(*app().world.resource::<gv_core::Rng>(), rng_a, "the loop did draw numbers");
}

#[test]
fn budget_is_a_serialized_setting() {
    let mut app = app();
    put(&mut app, "test:/work.lua", "function on_tick(self) local s = 0 for i = 1, 5000 do s += i end self.vars.s = s end");
    let e = spawn(&mut app, "test:/work.lua", json!({}));
    app.call("world.set_resource", json!({"name": "script.Settings", "value": {"hook_budget": 1000, "max_signal_rounds": 8}})).unwrap();
    app.step(1);
    assert!(!script(&app, e).enabled);
    app.call("world.set_resource", json!({"name": "script.Settings", "value": {"hook_budget": 100000, "max_signal_rounds": 8}})).unwrap();
    app.call("script.reload", json!({})).unwrap();
    app.step(1);
    assert_eq!(vars(&app, e)["s"], json!(12502500));
}

#[test]
fn memory_bomb_is_a_fault_not_a_state_change() {
    // Heap sizes differ between 64-bit native and wasm32, so where the memory limit hits is
    // platform-dependent: it must pause the simulation (like a panicking system), never disable
    // the script (hashed state) on one platform only.
    let mut app = app_with(ScriptPlugin { memory_limit: 16 << 20, ..Default::default() });
    put(&mut app, "test:/bomb.lua", "function on_tick(self) local t = {} for i = 1, 1e7 do t[i] = string.rep('x', 4096) .. i end end");
    put(&mut app, "test:/big.lua", "function on_tick(self) local s = string.rep('x', 5e8) end");
    let bomb = spawn(&mut app, "test:/bomb.lua", json!({"keep": 1}));
    let big = spawn(&mut app, "test:/big.lua", json!({}));
    let spinner = spawn(&mut app, "core:/scripts/spinner.lua", json!({}));
    let ran = app.step(3);
    assert_eq!(ran, 1, "stepping stops at the faulting tick");
    let panic = app.last_panic.clone().expect("a fault sets last_panic");
    assert!(panic.contains("bomb.lua") && panic.contains("memory"), "{panic}");
    assert!(app.control.paused);
    let s = script(&app, bomb);
    assert!(s.enabled && s.error.is_none() && s.vars.0["keep"] == json!(1), "a fault changes no script state: {s:?}");
    assert!(!script(&app, spinner).started, "the rest of the faulting tick's Lua is skipped");
    let errs = errors(&mut app);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0]["kind"], json!("memory"));
    let stats = app.call("script.stats", json!({})).unwrap();
    assert!(stats["memory_bytes"].as_u64().unwrap() < 16 << 20, "{stats}");
    assert_eq!(eval(&mut app, "return #string.rep('y', 1000)").unwrap(), json!(1000), "VM usable after OOM");

    // Fix the bomb (hot reload): the next tick reaches the other one.
    put(&mut app, "test:/bomb.lua", "function on_tick(self) self.vars.fixed = true end");
    assert_eq!(app.step(3), 1);
    assert!(app.last_panic.as_deref().unwrap().contains("big.lua"), "{:?}", app.last_panic);
    assert!(script(&app, big).enabled);
    put(&mut app, "test:/big.lua", "function on_tick(self) end");
    assert_eq!(app.step(2), 2);
    assert_eq!(vars(&app, bomb)["fixed"], json!(true));
    assert!(script(&app, spinner).enabled && script(&app, spinner).started);
}

#[test]
fn watchdog_stops_work_the_interrupt_budget_does_not_see() {
    // `s = s .. x` copies the whole string at every step: quadratic time with one safepoint per
    // step, so the 1M-interrupt budget alone would let one tick run for minutes.
    let mut app = app_with(ScriptPlugin { hook_timeout_s: 0.2, eval_timeout_s: 0.2, ..Default::default() });
    let slow = "local s = '' for i = 1, 3000000 do s = s .. 'x' end";
    put(&mut app, "test:/quad.lua", &format!("function on_tick(self) {slow} self.vars.done = true end"));
    let e = spawn(&mut app, "test:/quad.lua", json!({}));
    let t0 = gv_core::perf::now();
    assert_eq!(app.step(2), 1);
    let secs = gv_core::perf::now() - t0;
    assert!(secs < 5.0, "the watchdog fired after ~0.2 s, not {secs:.1} s");
    let panic = app.last_panic.clone().unwrap();
    assert!(panic.contains("timeout") && panic.contains("quad.lua"), "{panic}");
    let s = script(&app, e);
    assert!(s.enabled && s.error.is_none() && s.vars.0.is_empty(), "a timeout is a fault, not a state change: {s:?}");
    let errs = errors(&mut app);
    assert_eq!(errs.last().unwrap()["kind"], json!("timeout"));
    assert!(errs.last().unwrap()["hint"].as_str().unwrap().contains("table.concat"));

    // script.eval: the call fails (no pause: eval is the control plane).
    app.control.paused = false;
    app.last_panic = None;
    let err = app.call("script.eval", json!({"code": slow, "budget": 1_000_000})).unwrap_err();
    assert_eq!(err.data["kind"], json!("timeout"), "{err:?}");
    assert!(app.last_panic.is_none());
}

#[test]
fn the_hook_watchdog_can_be_set_while_the_engine_runs() {
    // Built with the default (2 s), then set to 0.2 s: the hook is stopped after ~0.2 s, not 2.
    // A value that is not finite and positive changes nothing (agent-friction #141: a test that
    // measures bounds, not time, widens its watchdog on a busy machine).
    let mut app = app();
    gv_script::set_hook_timeout(&mut app, 0.2);
    for nonsense in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
        gv_script::set_hook_timeout(&mut app, nonsense);
    }
    put(&mut app, "test:/quad.lua", "function on_tick(self) local s = '' for i = 1, 3000000 do s = s .. 'x' end end");
    spawn(&mut app, "test:/quad.lua", json!({}));
    let t0 = gv_core::perf::now();
    assert_eq!(app.step(2), 1);
    let secs = gv_core::perf::now() - t0;
    assert!(secs < 1.5, "the watchdog set to 0.2 s fired after {secs:.2} s (the default is 2 s)");
    let panic = app.last_panic.clone().unwrap();
    assert!(panic.contains("timeout") && panic.contains("0.2 s"), "{panic}");
}

#[test]
fn a_fault_between_ticks_does_not_skip_the_next_tick() {
    // A hook run from the control plane (script.signal) hits the watchdog: that pauses the
    // simulation, but once resumed the next tick (same world.tick) runs its scripts as usual.
    let mut app = app_with(ScriptPlugin { hook_timeout_s: 0.2, ..Default::default() });
    put(&mut app, "test:/slow.lua", "function on_slow(self) local s = '' for i = 1, 3000000 do s = s .. 'x' end end");
    put(&mut app, "test:/count.lua", "function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end");
    let slow = spawn(&mut app, "test:/slow.lua", json!({}));
    let c = spawn(&mut app, "test:/count.lua", json!({}));
    app.step(1);
    assert_eq!(vars(&app, c)["n"], json!(1));
    app.call("script.signal", json!({"entity": slow, "name": "slow"})).unwrap();
    assert!(app.last_panic.as_deref().is_some_and(|p| p.contains("timeout")), "{:?}", app.last_panic);
    assert!(app.control.paused);
    app.call("sim.resume", json!({})).unwrap();
    assert_eq!(app.step(1), 1);
    assert_eq!(vars(&app, c)["n"], json!(2), "the tick after a control-plane fault runs its scripts");
    // The faulting entity's state is untouched (a fault is not a script error).
    let s = script(&app, slow);
    assert!(s.enabled && s.error.is_none(), "{s:?}");
}

#[test]
fn shared_subtables_cannot_explode_json_conversion() {
    // 41 tiny tables, but 2^40 paths through them: every Lua → JSON conversion has a size budget.
    let mut app = app();
    let dag = "local t = {1} for i = 1, 40 do t = {t, t} end";
    put(&mut app, "test:/dag.lua", &format!("function on_tick(self) {dag} self.vars.x = t end"));
    put(&mut app, "test:/dag_signal.lua", &format!("function on_tick(self) {dag} gv.signal(self, 'x', t) end"));
    let a = spawn(&mut app, "test:/dag.lua", json!({}));
    let b = spawn(&mut app, "test:/dag_signal.lua", json!({}));
    let t0 = gv_core::perf::now();
    app.step(1);
    assert!(gv_core::perf::now() - t0 < 10.0);
    let sa = script(&app, a);
    assert!(!sa.enabled && sa.error.as_deref().unwrap().contains("too large"), "{sa:?}");
    let sb = script(&app, b);
    assert!(!sb.enabled && sb.error.as_deref().unwrap().contains("too large"), "{sb:?}");
    let e = spawn(&mut app, "test:/noop.lua", json!({}));
    let err = eval_as(&mut app, e, &format!("{dag} self.vars.x = t")).unwrap_err();
    assert!(err.message.contains("too large"), "{err:?}");
    // Ordinary data still converts.
    assert_eq!(eval(&mut app, "local t = {} for i = 1, 1000 do t[i] = {i, tostring(i)} end return #t").unwrap(), json!(1000));
}

#[test]
fn signal_fan_out_is_capped_per_tick() {
    let mut app = app_with(ScriptPlugin { max_signals_per_tick: 500, ..Default::default() });
    put(
        &mut app,
        "test:/boom.lua",
        "function on_boom(self, d) self.vars.n = (self.vars.n or 0) + 1 for i = 1, d.k do gv.signal(self, 'boom', d) end end",
    );
    let e = spawn(&mut app, "test:/boom.lua", json!({}));
    app.step(1);
    let t0 = gv_core::perf::now();
    // k = 10 would be ~11M hook calls in one tick without the breadth cap.
    let r = app.call("script.signal", json!({"entity": e, "name": "boom", "data": {"k": 10}})).unwrap();
    assert!(gv_core::perf::now() - t0 < 10.0);
    assert_eq!(r["delivered"], json!(500), "{r}");
    assert_eq!(vars(&app, e)["n"], json!(500));
    let stats = app.call("script.stats", json!({})).unwrap();
    assert!(stats["dropped_signals"].as_u64().unwrap() > 0, "{stats}");

    // gv.signal refuses to queue past the cap (returns false), deterministically.
    put(
        &mut app,
        "test:/spam.lua",
        "function on_tick(self) local n = 0 for i = 1, 600 do if gv.signal(self, 'x') then n += 1 end end self.vars.sent = n end",
    );
    let s = spawn(&mut app, "test:/spam.lua", json!({}));
    app.step(1);
    assert_eq!(vars(&app, s)["sent"], json!(500));
    assert!(script(&app, s).enabled);
}

#[test]
fn output_and_error_text_are_clipped() {
    let mut app = app();
    put(
        &mut app,
        "test:/loud.lua",
        "function on_tick(self) local s = string.rep('x', 1000000) for i = 1, 50 do print(s) gv.log('warn', s) end error(s) end",
    );
    let e = spawn(&mut app, "test:/loud.lua", json!({}));
    let cursor = app.call("log.tail", json!({"limit": 1})).unwrap()["cursor"].clone();
    app.step(1);
    let logs = app.call("log.tail", json!({"after": cursor, "limit": 1000})).unwrap();
    let recs = logs["records"].as_array().unwrap();
    assert!(recs.len() >= 100, "{}", recs.len());
    for r in recs {
        assert!(r["msg"].as_str().unwrap().len() < 6000, "log records are clipped");
    }
    let err = script(&app, e).error.unwrap();
    assert!(err.len() < 1200 && err.contains("1000") && err.contains("bytes"), "stored error clipped: {} bytes", err.len());
    let errs = errors(&mut app);
    assert!(errs.last().unwrap()["message"].as_str().unwrap().len() < 1200);
    // script.eval output is capped in total.
    let r = app.call("script.eval", json!({"code": "local s = string.rep('y', 1000) for i = 1, 1000 do print(s) end"})).unwrap();
    let out = r["output"].as_array().unwrap();
    let total: usize = out.iter().map(|l| l.as_str().unwrap().len()).sum();
    assert!(total <= 256 * 1024 + 100, "{total}");
    assert!(out.last().unwrap().as_str().unwrap().contains("truncated"));
}

#[test]
fn host_methods_are_refused_in_hooks_but_allowed_in_eval() {
    // Hooks must depend only on simulation state (and mods must not touch the user's files):
    // diagnostics, IO and platform methods are `host`. script.eval (control plane) may call them.
    let mut app = app();
    let host = [
        "perf.stats",
        "script.stats",
        "script.list",
        "snapshot.list",
        "log.tail",
        "assets.stats",
        "assets.info",
        "assets.reload",
        "scene.list",
    ];
    let calls: Vec<String> = host.iter().map(|m| format!("'{m}'")).collect();
    put(
        &mut app,
        "test:/nosy.lua",
        &format!(
            "function on_tick(self) self.vars.errs = {{}} for _, m in ipairs({{{}}}) do local ok, e = pcall(gv.call, m, m == 'assets.info' and {{path = 'core:/scripts/spinner.lua'}} or {{}}) self.vars.errs[m] = ok and 'ok' or tostring(e) end self.vars.stats = #gv.query('script.Script') end",
            calls.join(", ")
        ),
    );
    let e = spawn(&mut app, "test:/nosy.lua", json!({}));
    app.step(1);
    let v = vars(&app, e);
    assert!(script(&app, e).enabled, "{:?}", script(&app, e).error);
    for m in host {
        let msg = v["errs"][m].as_str().unwrap();
        assert!(msg.contains("host state") && msg.contains("script.eval"), "{m}: {msg}");
    }
    assert_eq!(v["stats"], json!(1), "simulation reads still work");
    for m in ["perf.stats", "script.stats", "log.tail", "snapshot.list"] {
        assert!(eval(&mut app, &format!("return gv.call('{m}') ~= nil")).unwrap() == json!(true), "{m} works from script.eval");
    }
}

#[test]
fn script_settings_are_validated_and_owned_by_the_control_plane() {
    let mut app = app();
    for bad in [
        json!({"hook_budget": 0, "max_signal_rounds": 8}),
        json!({"hook_budget": 1_000_000_000_000_000u64, "max_signal_rounds": 8}),
        json!({"hook_budget": 1000, "max_signal_rounds": 4_000_000_000u64}),
    ] {
        let err = app.call("world.set_resource", json!({"name": "script.Settings", "value": bad})).unwrap_err();
        assert_eq!(err.code, codes::INVALID_PARAMS, "{bad}: {err:?}");
        assert!(err.message.contains("out of range"), "{err:?}");
    }
    let err = app.call("world.set_resource", json!({"name": "script.Settings", "pointer": "/hook_budget", "value": 0})).unwrap_err();
    assert!(err.message.contains("out of range"), "{err:?}");
    assert_eq!(app.world.resource::<gv_script::Settings>().hook_budget, gv_script::DEFAULT_HOOK_BUDGET);

    // A hook cannot change limits that apply to every package; script.eval can.
    put(
        &mut app,
        "test:/kill.lua",
        "function on_tick(self) local ok, e = pcall(gv.call, 'world.set_resource', {name = 'script.Settings', pointer = '/hook_budget', value = 5}) self.vars.e = tostring(e) end",
    );
    let k = spawn(&mut app, "test:/kill.lua", json!({}));
    app.step(1);
    assert!(vars(&app, k)["e"].as_str().unwrap().contains("script.* resources"), "{}", vars(&app, k));
    assert_eq!(app.world.resource::<gv_script::Settings>().hook_budget, gv_script::DEFAULT_HOOK_BUDGET);
    eval(&mut app, "gv.call('world.set_resource', {name = 'script.Settings', pointer = '/hook_budget', value = 5000})").unwrap();
    assert_eq!(app.world.resource::<gv_script::Settings>().hook_budget, 5000);

    // script.eval's own budget is bounded too.
    let err = app.call("script.eval", json!({"code": "while true do end", "budget": 1_000_000_000_000_000u64})).unwrap_err();
    assert_eq!(err.code, codes::INVALID_PARAMS, "{err:?}");
    let err = app.call("script.eval", json!({"code": "1", "budget": 0})).unwrap_err();
    assert_eq!(err.code, codes::INVALID_PARAMS);
}

/// Postcard bytes of `Vars` = `{"d": [[...[null]...]]}` with `levels` nested arrays.
fn deep_vars_postcard(levels: usize) -> Vec<u8> {
    let mut b = vec![0x01, 0x01, b'd'];
    for _ in 0..levels {
        b.extend([0x06, 0x01]); // ScriptValue::Arr, one element
    }
    b.push(0x00); // ScriptValue::Null
    b
}

#[test]
fn deeply_nested_vars_are_refused_not_a_stack_overflow() {
    // A crafted save or snapshot with 200k nesting levels in script vars used to abort the
    // engine (natively) or kill the tab (web). Now decoding fails cleanly at the limit.
    let ok: Vars = postcard::from_bytes(&deep_vars_postcard(63)).unwrap();
    let mut probe = &ok.0["d"];
    let mut levels = 1;
    while let Value::Array(a) = probe {
        levels += 1;
        probe = &a[0];
    }
    assert_eq!(levels, 64, "64 levels including the vars object itself are fine");
    for n in [64, 1000, 200_000] {
        assert!(postcard::from_bytes::<Vars>(&deep_vars_postcard(n)).is_err(), "{n} levels must be refused");
    }
    // The bytes round-trip for the accepted depth.
    assert_eq!(postcard::to_allocvec(&ok).unwrap(), deep_vars_postcard(63));

    // JSON paths (entity.spawn, snapshots in JSON, gv.set) share the limit, with one clear error.
    let mut app = app();
    let mut deep = json!(1);
    for _ in 0..100 {
        deep = json!([deep]);
    }
    let err = app
        .call("entity.spawn", json!({"components": {"script.Script": {"src": "test:/noop.lua", "vars": {"d": deep.clone()}}}}))
        .unwrap_err();
    assert!(err.message.contains("at most 64 levels"), "{err:?}");
    put(&mut app, "test:/noop.lua", "function on_tick(self) end");
    let e = spawn(&mut app, "test:/noop.lua", json!({}));
    let err = eval(
        &mut app,
        &format!("local t = 1 for i = 1, 100 do t = {{t}} end return gv.set('{e}', 'script.Script', {{src = 'test:/noop.lua', vars = {{d = t}}}})"),
    )
    .unwrap_err();
    assert!(err.message.len() < 600, "one concise error, not 128 repeated prefixes: {}", err.message.len());
    assert!(err.message.matches("deserialize error").count() <= 1, "{}", err.message);
    app.step(1);
    assert!(script(&app, e).enabled, "nothing was stored that the next hook cannot write back");
}

#[test]
fn eval_results_and_error_shapes() {
    let mut app = app();
    let e = spawn(&mut app, "core:/scripts/spinner.lua", json!({"speed": 2}));

    // Expressions, statements, multiple results, output capture.
    assert_eq!(eval(&mut app, "1 + 2").unwrap(), json!(3));
    assert_eq!(eval(&mut app, "local x = 2 return x * 21").unwrap(), json!(42));
    assert_eq!(eval(&mut app, "return 1, 'a', nil").unwrap(), json!([1, "a", null]));
    assert_eq!(eval(&mut app, "return {a = {1, 2}, b = gv.null}").unwrap(), json!({"a": [1, 2], "b": null}));
    assert_eq!(eval(&mut app, "return print").unwrap(), json!("<function>"), "non-JSON values become type names");
    let r = app.call("script.eval", json!({"code": "print('hi', 1) print({}) return true"})).unwrap();
    assert_eq!(r["output"][0], json!("hi\t1"));
    assert_eq!(r["result"], json!(true));

    // As an entity: self.vars is written back.
    let r = app.call("script.eval", json!({"code": "self.vars.speed = 5 return self.vars", "entity": e})).unwrap();
    assert_eq!(r["wrote_vars"], json!(true));
    assert_eq!(vars(&app, e)["speed"], json!(5));
    assert_eq!(eval_as(&mut app, e, "on_tick ~= nil").unwrap(), json!(true), "the script's globals are visible");

    // Syntax error.
    let err = app.call("script.eval", json!({"code": "local = 1"})).unwrap_err();
    assert_eq!(err.code, codes::SCRIPT_ERROR);
    assert_eq!(err.data["kind"], json!("syntax"));
    assert!(err.data["message"].as_str().unwrap().starts_with("eval:1:"), "{err}");
    assert!(err.data["hint"].is_string());

    // Runtime error with a traceback and the output so far.
    let err = app.call("script.eval", json!({"code": "print('before')\nlocal function f() error('nope') end\nf()"})).unwrap_err();
    assert_eq!(err.data["kind"], json!("runtime"));
    assert!(err.data["message"].as_str().unwrap().starts_with("eval:2: nope"), "{err}");
    // (f is inlined into the main chunk at optimization level 2, so one frame remains.)
    assert!(err.data["traceback"][0].as_str().unwrap().starts_with("eval:2"), "{err}");
    assert!(err.data["hint"].as_str().unwrap().contains("script.eval again"), "{err}");
    assert_eq!(err.data["output"], json!(["before"]));

    // Errors from gv.* carry the engine's error (code, hint, suggestions).
    let err = app.call("script.eval", json!({"code": "gv.get('0v0', 'core.Transfrom2D')"})).unwrap_err();
    let msg = err.data["message"].as_str().unwrap();
    assert!(msg.starts_with("eval:1: gv.get: "), "location first: {msg}");
    assert!(msg.contains("unknown component 'core.Transfrom2D'") && msg.contains("core.Transform2D"), "{msg}");
    let err = app.call("script.eval", json!({"code": "gv.set('99v0', 'core.Transform2D', {pos = {0, 0}})"})).unwrap_err();
    assert!(err.data["message"].as_str().unwrap().contains("99v0"), "{err}");
    let err = app.call("script.eval", json!({"code": "gv.set(self, 'core.Transform2D', {pos = 'x'})", "entity": e})).unwrap_err();
    assert!(err.data["message"].as_str().unwrap().contains("gv.set"), "{err}");

    // Budget kill in eval.
    let err = app.call("script.eval", json!({"code": "while true do end", "budget": 10000})).unwrap_err();
    assert_eq!(err.data["kind"], json!("budget"));
    assert!(err.message.contains("budget of 10000"), "{err}");

    // Bad params / unknown entity.
    let err = app.call("script.eval", json!({"code": "1", "entity": "77v0"})).unwrap_err();
    assert_eq!(err.code, codes::NOT_FOUND);
    assert!(err.data["hint"].is_string());
    let err = app.call("script.eval", json!({"cod": "1"})).unwrap_err();
    assert_eq!(err.code, codes::INVALID_PARAMS);

    // Eval errors are recorded too.
    assert!(errors(&mut app).iter().any(|e| e["src"] == "eval" && e["kind"] == "budget"));
}

#[test]
fn eval_signals_are_delivered_immediately() {
    let mut app = app();
    let a = spawn(&mut app, "core:/scripts/echo.lua", json!({}));
    let r = app.call("script.eval", json!({"code": format!("gv.signal('{a}', 'hello', {{x = 1}})")})).unwrap();
    assert_eq!(r["signals_delivered"], json!(1));
    assert_eq!(vars(&app, a)["last"], json!("hello"));
}
