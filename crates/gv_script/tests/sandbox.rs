//! Sandbox, budgets, memory limit and script.eval error shapes.
mod common;
use common::*;
use gv_core::{Transform2D, codes, json};
use gv_script::ScriptPlugin;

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
fn memory_bomb_is_stopped() {
    let mut app = app_with(ScriptPlugin { memory_limit: 16 << 20, ..Default::default() });
    put(&mut app, "test:/bomb.lua", "function on_tick(self) local t = {} for i = 1, 1e7 do t[i] = string.rep('x', 4096) .. i end end");
    put(&mut app, "test:/big.lua", "function on_tick(self) local s = string.rep('x', 5e8) end");
    let bomb = spawn(&mut app, "test:/bomb.lua", json!({}));
    let big = spawn(&mut app, "test:/big.lua", json!({}));
    let spinner = spawn(&mut app, "core:/scripts/spinner.lua", json!({}));
    app.step(2);
    for e in [bomb, big] {
        let s = script(&app, e);
        assert!(!s.enabled, "{s:?}");
    }
    let errs = errors(&mut app);
    assert_eq!(errs.iter().filter(|e| e["kind"] == "memory").count(), 2, "{errs:?}");
    assert_eq!(errs.len(), 2, "only the two bombs failed: {errs:?}");
    assert!(script(&app, spinner).enabled);
    let stats = app.call("script.stats", json!({})).unwrap();
    assert!(stats["memory_bytes"].as_u64().unwrap() < 16 << 20, "{stats}");
    assert_eq!(eval(&mut app, "return #string.rep('y', 1000)").unwrap(), json!(1000), "VM usable after OOM");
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
