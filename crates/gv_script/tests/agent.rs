//! Agent programs (`agent.run`): results and errors, persistent globals, stepping (through
//! loading content and time slices), the simulation hold, limits, cancel/abandon, deferred
//! replies (screenshots), refusals, help. Native and `cargo wtest -p gv_script`.
mod common;

use gv_assets::{Assets, AssetsConfig, AssetsPlugin, io::SyncBackend};
use gv_core::{ApiError, App, JsonSchema, Reply, ReplyToken, codes, json, spec};
use gv_script::ScriptPlugin;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;

/// Start a program and drive frames (`frame`, then the agent pump) until it replies.
fn run_with(app: &mut App, params: Value, mut frame: impl FnMut(&mut App)) -> (Result<Value, ApiError>, u32) {
    let tok = match app.dispatch("agent.run", params, true) {
        Reply::Now(r) => return (r, 0),
        Reply::Deferred(t) => t,
    };
    for frames in 0..200_000 {
        if let Some(r) = take(app, tok) {
            return (r, frames);
        }
        frame(app);
        gv_script::agent_pump(app);
    }
    panic!("the program never replied");
}

fn take(app: &mut App, tok: ReplyToken) -> Option<Result<Value, ApiError>> {
    let mut done = app.api.take_completed();
    let i = done.iter().position(|(t, _)| *t == tok)?;
    Some(done.swap_remove(i).1)
}

fn run(app: &mut App, code: &str) -> Result<Value, ApiError> {
    run_with(app, json!({"code": code}), |_| {}).0
}

fn ok(app: &mut App, code: &str) -> Value {
    match run(app, code) {
        Ok(v) => v,
        Err(e) => panic!("program failed: {e} {}", e.data),
    }
}

fn err(app: &mut App, code: &str) -> ApiError {
    match run(app, code) {
        Ok(v) => panic!("program should fail, replied {v}"),
        Err(e) => e,
    }
}

fn app() -> App {
    gv_core::log::set_echo(None);
    common::app()
}

#[test]
fn expressions_statements_output_and_results() {
    let mut app = app();
    assert_eq!(ok(&mut app, "1 + 2")["result"], json!(3));
    let r = ok(&mut app, "print('a', 1)\nprint({})\nreturn 1, 'two', {x = 3}");
    assert_eq!(r["result"], json!([1, "two", {"x": 3}]));
    assert_eq!(r["output"][0], json!("a\t1"));
    assert_eq!(r["run"], json!(2));
    assert_eq!(ok(&mut app, "local x = 1")["result"], Value::Null);
    // Values JSON cannot hold are named, and the reply says why.
    let r = ok(&mut app, "return function() end");
    assert_eq!(r["result"], json!("<function>"));
    assert!(r["result_error"].as_str().unwrap().contains("function"), "{r}");
    // print output is capped (one marker line).
    let r = ok(&mut app, "for i = 1, 100 do print(string.rep('x', 4000)) end");
    let out = r["output"].as_array().unwrap();
    assert!(out.len() < 100 && out.last().unwrap().as_str().unwrap().contains("truncated"), "{}", out.len());
}

#[test]
fn globals_persist_locals_do_not_and_reset_forgets_them() {
    let mut app = app();
    ok(&mut app, "x = 5\nlocal y = 6\nfunction twice(n) return 2 * n end");
    assert_eq!(ok(&mut app, "return {x = x, y = y, t = twice(21)}")["result"], json!({"x": 5, "t": 42}));
    let st = app.call("agent.status", json!({})).unwrap();
    assert_eq!(st["globals"], json!(["twice", "x"]));
    assert_eq!(st["running"], Value::Null);
    // Programs cannot change the base globals or the API tables.
    let e = err(&mut app, "gv.call = nil");
    assert_eq!(e.data["kind"], json!("runtime"));
    let e = err(&mut app, "entity.spawn = nil");
    assert!(e.data["message"].as_str().unwrap().contains("readonly"), "{}", e.data);
    // Shadowing a group with a global is the program's choice; agent.reset undoes it.
    ok(&mut app, "entity = 7");
    assert_eq!(ok(&mut app, "entity")["result"], json!(7));
    let r = app.call("agent.reset", json!({})).unwrap();
    assert_eq!(r["forgot"], json!(["entity", "twice", "x"]));
    assert_eq!(ok(&mut app, "return {x = x, e = type(entity.spawn)}")["result"], json!({"e": "function"}));
}

#[test]
fn api_functions_raise_structured_errors_with_the_program_line() {
    let mut app = app();
    let r =
        ok(&mut app, "local e = entity.spawn{name = 'probe'}\nreturn gv.call('entity.get', {entity = e.entity}).components['core.Name']");
    assert_eq!(r["result"], json!("probe"));
    // pcall gets the error object; gv.try_call returns it.
    let r = ok(
        &mut app,
        "local ok, e = pcall(entity.get, {entity = '999v0'})\nlocal r, e2 = gv.try_call('entity.get', {entity = '999v0'})\nreturn {ok = ok, code = e.code, method = e.method, hint = type(e.hint), text = tostring(e), r = r, code2 = e2.code}",
    );
    assert_eq!(r["result"]["ok"], json!(false));
    assert_eq!(r["result"]["code"], json!(codes::NOT_FOUND));
    assert_eq!(r["result"]["code2"], json!(codes::NOT_FOUND));
    assert_eq!(r["result"]["method"], json!("entity.get"));
    assert_eq!(r["result"]["hint"], json!("string"));
    assert!(r["result"]["text"].as_str().unwrap().starts_with("entity.get: [1001]"), "{r}");
    // Uncaught: kind api, the line, the API error, its hint, the output before it.
    let e = err(&mut app, "print('before')\nlocal a = 1\nentity.get{entity = '999v0'}\nprint('after')");
    assert_eq!(e.code, codes::SCRIPT_ERROR);
    assert_eq!(e.data["kind"], json!("api"));
    assert_eq!(e.data["line"], json!(3));
    assert_eq!(e.data["at"], json!(format!("run#{}:3", e.data["run"])));
    assert_eq!(e.data["api_error"]["code"], json!(codes::NOT_FOUND));
    assert_eq!(e.data["output"], json!(["before"]));
    assert!(e.hint_text().unwrap().contains("pcall"), "{e}");
    // A typo names the near misses; an unknown group is a plain nil index.
    let e = err(&mut app, "entity.spawnn{}");
    assert!(e.data["message"].as_str().unwrap().contains("did you mean entity.spawn"), "{}", e.data);
    assert_eq!(e.data["line"], json!(1));
    let e = err(&mut app, "nogroup.x{}");
    assert_eq!(e.data["kind"], json!("runtime"));
    // Params that cannot be JSON.
    let e = err(&mut app, "entity.spawn{name = function() end}");
    assert!(e.data["message"].as_str().unwrap().contains("params"), "{}", e.data);
}

#[test]
fn an_error_inside_a_function_from_an_earlier_program_names_both_places() {
    let mut app = app();
    ok(&mut app, "function boom(t)\n  return t.x.y\nend");
    let e = err(&mut app, "local a = 1\nreturn boom({})");
    assert_eq!(e.data["at"], json!("run#1:2"), "{}", e.data);
    assert_eq!(e.data["line"], json!(2), "the line in this program: {}", e.data);
    let tb = e.data["traceback"].as_array().unwrap();
    assert!(tb.iter().any(|l| l.as_str().unwrap().starts_with("run#2:2")), "{tb:?}");
}

#[test]
fn syntax_errors_name_the_line_and_run_nothing() {
    let mut app = app();
    let e = err(&mut app, "x = 1\nfor i = 1, 3 do\nreturn x");
    assert_eq!(e.data["kind"], json!("syntax"));
    assert_eq!(e.data["line"], json!(3), "{}", e.data);
    assert_eq!(ok(&mut app, "x")["result"], Value::Null, "nothing ran");
}

#[test]
fn steps_match_sim_step_and_the_hash_says_so() {
    let mut a = app();
    let mut b = app();
    let e = common::spawn(&mut a, "core:/scripts/wanderer.lua", json!({"speed": 1.5}));
    common::spawn(&mut b, "core:/scripts/wanderer.lua", json!({"speed": 1.5}));
    let r = run_with(&mut a, json!({"code": "local s = gv.step(37)\nsim.step{ticks = 5}\nreturn s.ticks_run", "hash": true}), |_| {})
        .0
        .unwrap();
    assert_eq!(r["result"], json!(37));
    assert_eq!(r["ticks_run"], json!(42));
    assert_eq!(r["tick"], json!(42));
    b.call("sim.step", json!({"ticks": 42})).unwrap();
    assert_eq!(r["hash"], json!(b.state_hash_hex()));
    assert_eq!(a.state_hash_hex(), b.state_hash_hex());
    // gv.get reads what the steps did.
    let v = ok(&mut a, &format!("gv.get('{e}', 'script.Script').vars.speed"));
    assert_eq!(v["result"], json!(common::vars(&a, e)["speed"]));
    // gv.step(0) runs nothing; bad counts are refused with a hint; sim.step keeps its limit.
    assert_eq!(ok(&mut a, "gv.step(0).ticks_run")["result"], json!(0));
    assert_eq!(err(&mut a, "gv.step(-1)").data["kind"], json!("api"));
    assert_eq!(err(&mut a, "sim.step{ticks = 200000}").data["api_error"]["code"], json!(codes::INVALID_PARAMS));
    // step_until with a Lua predicate: checked before the first tick and after each.
    let r =
        ok(&mut a, "local t0 = gv.tick()\nlocal met, n = gv.step_until(function() return gv.tick() >= t0 + 7 end, 100)\nreturn {met, n}");
    assert_eq!(r["result"], json!([true, 7]));
    let r = ok(&mut a, "local met, n = gv.step_until(function() return false end, 5)\nreturn {met, n}");
    assert_eq!(r["result"], json!([false, 5]));
    // and with a sim.step_until condition table.
    let r = ok(
        &mut a,
        &format!(
            "local met, n = gv.step_until({{entity = '{e}', component = 'script.Script', pointer = '/vars/speed', op = 'eq', value = gv.get('{e}', 'script.Script').vars.speed}})\nreturn {{met, n}}"
        ),
    );
    assert_eq!(r["result"], json!([true, 0]));
}

// ------------------------------------------------------------------------------------------ loading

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

/// Scripts on disk loaded lazily (through IO, completing between frames).
fn spawner_app(name: &str) -> App {
    gv_core::log::set_echo(None);
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_script_agent").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    let d = root.join("pk");
    std::fs::create_dir_all(d.join("scripts")).unwrap();
    std::fs::write(d.join("package.toml"), "[package]\nid = \"pk\"\nversion = \"1.0.0\"\n").unwrap();
    std::fs::write(d.join("scripts/spawner.lua"), SPAWNER).unwrap();
    std::fs::write(d.join("scripts/child.lua"), CHILD).unwrap();
    let mut app = App::new();
    let cfg = AssetsConfig { preload: false, hot_reload: false, ..AssetsConfig::default() };
    app.world.insert_runtime(Assets::with_backend(vec![root], Box::new(SyncBackend::new()), cfg));
    app.add_plugin(AssetsPlugin { roots: Vec::new() });
    app.add_plugin(ScriptPlugin::default());
    gv_assets::pump(&mut app);
    app.call("entity.spawn", json!({"name": "spawner", "components": {"script.Script": {"src": "pk:/scripts/spawner.lua"}}})).unwrap();
    app
}

fn child(app: &App) -> Value {
    let c = app.world.find_by_name("child");
    Value::Object(app.world.get_cloned::<gv_script::Script>(c[0]).unwrap().vars.0)
}

#[test]
fn a_step_waits_for_content_its_ticks_load_and_gives_the_same_state() {
    let mut app = spawner_app("waits");
    let (r, frames) = run_with(&mut app, json!({"code": "return gv.step(10)", "hash": true}), gv_assets::pump);
    let r = r.unwrap();
    assert!(frames >= 1, "it waited for IO between frames");
    assert_eq!(r["result"]["ticks_run"], json!(10));
    assert!(!r["result"]["waited_for_loading"].as_array().unwrap().is_empty(), "{r}");
    // The same ticks as any driver (tests/loading.rs).
    assert_eq!(child(&app), json!({"spawned_at": 3, "n": 7}));
    let mut b = spawner_app("waits_b");
    while b.world.tick < 10 {
        match b.call("sim.step", json!({"ticks": 10 - b.world.tick})) {
            Ok(r) if r["stopped"].is_null() => {}
            _ => gv_assets::pump(&mut b),
        }
    }
    assert_eq!(r["hash"], json!(b.state_hash_hex()));
}

#[test]
fn inside_a_coroutine_the_program_made_nothing_waits() {
    // A step there that reaches a load stops at it (like sim.step) instead of waiting.
    let mut app = spawner_app("no_wait");
    app.prefetch();
    gv_assets::pump(&mut app); // the spawner's own script is there before the program
    let r = run_with(
        &mut app,
        json!({"code": "local co = coroutine.wrap(function() return sim.step{ticks = 10} end)\nreturn co()"}),
        gv_assets::pump,
    )
    .0
    .unwrap();
    assert_eq!(r["result"]["stopped"], json!("loading"), "{r}");
    assert_eq!(r["result"]["ticks_run"], json!(3));
    // gv.step there while content loads (a step of the same program started the load): refused
    // with a hint. (A new program would first wait for the load, before its first line.)
    let mut app = spawner_app("no_wait_b");
    app.prefetch();
    gv_assets::pump(&mut app);
    let code = "local co = coroutine.wrap(function() return sim.step{ticks = 10} end)\nco()\nlocal co2 = coroutine.wrap(function() return gv.step(5) end)\nreturn co2()";
    let e = run_with(&mut app, json!({"code": code}), |_| {}).0.unwrap_err();
    assert_eq!(e.data["kind"], json!("api"), "{}", e.data);
    assert!(e.hint_text().unwrap().contains("coroutine"), "{e}");
    // Without loading, steps inside coroutines just run.
    let mut app = self::app();
    let r = ok(
        &mut app,
        "local co = coroutine.wrap(function() gv.step(5); coroutine.yield(gv.tick()); return 'done' end)\nreturn {co(), co()}",
    );
    assert_eq!(r["result"], json!([5, "done"]));
}

// ------------------------------------------------------------------------------------------ slices

const BUSY: &str = r#"
local acc = 0
for i = 1, 200000 do acc = (acc * 31 + i) % 1000003 end
local parts = {}
for i = 1, 30 do
    gv.step(7)
    parts[#parts + 1] = tostring(gv.tick())
end
local co = coroutine.wrap(function() local n = 0 for i = 1, 300000 do n += i end return n end)
return {acc = acc, ticks = table.concat(parts, ","), co = co(), r = math.random(1, 1000000)}
"#;

#[test]
fn time_slices_change_when_a_program_runs_never_what_it_sees() {
    let mut a = app();
    let mut b = app();
    for app in [&mut a, &mut b] {
        common::spawn(app, "core:/scripts/wanderer.lua", json!({"speed": 2.0}));
    }
    let (ra, fa) = run_with(&mut a, json!({"code": BUSY, "hash": true}), |_| {});
    gv_script::set_agent_slice(&mut b, 1e-6);
    let (rb, fb) = run_with(&mut b, json!({"code": BUSY, "hash": true}), |_| {});
    let (ra, rb) = (ra.unwrap(), rb.unwrap());
    assert!(fb > fa + 20, "tiny slices spread the program over frames ({fa} vs {fb})");
    assert_eq!(ra["result"], rb["result"]);
    assert_eq!(ra["hash"], rb["hash"]);
    assert_eq!(rb["result"]["co"], json!(45000150000i64), "a coroutine of the program is never cut by a slice");
}

#[test]
fn while_a_program_runs_others_may_read_but_not_change_and_nothing_ticks_on_its_own() {
    let mut app = app();
    gv_script::set_agent_slice(&mut app, 1e-6);
    let tok = match app.dispatch("agent.run", json!({"code": "print('started')\nfor i = 1, 1000 do gv.step(1) end\nreturn 'done'"}), true) {
        Reply::Deferred(t) => t,
        Reply::Now(r) => panic!("replied at once: {r:?}"),
    };
    assert!(gv_script::agent_running(&app));
    let call = |app: &mut App, raw: &str| -> Value { serde_json::from_str(&app.handle_json(raw).response.unwrap()).unwrap() };
    let r = call(&mut app, r#"{"jsonrpc":"2.0","id":1,"method":"entity.spawn","params":{"name":"x"}}"#);
    assert_eq!(r["error"]["code"], json!(codes::BAD_STATE), "{r}");
    assert_eq!(r["error"]["data"]["held_by"], json!("agent.run"));
    assert!(r["error"]["data"]["hint"].as_str().unwrap().contains("agent.cancel"));
    let r = call(
        &mut app,
        r#"{"jsonrpc":"2.0","id":2,"method":"rpc.batch","params":{"calls":[{"method":"world.stats"},{"method":"sim.step","params":{"ticks":1}}]}}"#,
    );
    assert!(r["error"]["message"].as_str().unwrap().contains("'sim.step'"), "a batch with a change is refused whole: {r}");
    let r = call(&mut app, r#"{"jsonrpc":"2.0","id":3,"method":"sim.status"}"#);
    assert_eq!(r["result"]["held_by"], json!("agent.run"), "reads work: {r}");
    let r = call(&mut app, r#"{"jsonrpc":"2.0","id":4,"method":"agent.run","params":{"code":"1"}}"#);
    assert_eq!(r["error"]["data"]["held_by"], json!("agent.run"), "one program at a time: {r}");
    // Real-time frames run no ticks of their own.
    app.control.paused = false;
    let tick = app.world.tick;
    app.update(1.0);
    assert_eq!(app.world.tick, tick);
    gv_script::agent_pump(&mut app);
    assert!(app.world.tick > tick, "only the program steps");
    // Inside the engine a second program is refused too.
    match app.dispatch("agent.run", json!({"code": "1"}), true) {
        Reply::Now(Err(e)) => assert!(e.message.contains("still running"), "{e}"),
        _ => panic!("a second program started"),
    }
    // agent.status says what it does; agent.cancel stops it (reply: kind cancelled, output so far).
    let st = call(&mut app, r#"{"jsonrpc":"2.0","id":5,"method":"agent.status"}"#);
    assert_eq!(st["result"]["running"]["waiting"], json!("frame"), "{st}");
    let r = call(&mut app, r#"{"jsonrpc":"2.0","id":6,"method":"agent.cancel"}"#);
    assert_eq!(r["result"]["cancelled"], json!(true), "{r}");
    let e = take(&mut app, tok).expect("the cancelled program replied").unwrap_err();
    assert_eq!(e.data["kind"], json!("cancelled"));
    assert_eq!(e.data["output"], json!(["started"]));
    assert!(e.data["ticks_run"].as_u64().unwrap() >= 1);
    assert!(app.control.hold.is_none() && !gv_script::agent_running(&app));
    let r = call(&mut app, r#"{"jsonrpc":"2.0","id":7,"method":"entity.spawn","params":{"name":"x"}}"#);
    assert!(r["result"]["entity"].is_string(), "free again: {r}");
    let tick = app.world.tick;
    app.update(1.0);
    assert!(app.world.tick > tick, "real time ticks again");
}

#[test]
fn a_program_whose_caller_left_stops() {
    let mut app = app();
    gv_script::set_agent_slice(&mut app, 1e-6);
    let tok = match app.dispatch("agent.run", json!({"code": "while true do gv.step(1) end"}), true) {
        Reply::Deferred(t) => t,
        Reply::Now(r) => panic!("{r:?}"),
    };
    gv_script::agent_pump(&mut app);
    assert!(app.api.lifetime(tok).is_some_and(|l| l > 60.0), "its request may stay open as long as it may run");
    app.api.abandon(tok);
    gv_script::agent_pump(&mut app);
    let e = take(&mut app, tok).unwrap().unwrap_err();
    assert_eq!(e.data["kind"], json!("abandoned"));
    assert!(app.control.hold.is_none());
}

// ------------------------------------------------------------------------------------------ limits

#[test]
fn the_budget_stops_a_program_at_the_same_point_every_time_and_says_where() {
    let code = "local n = 0\nwhile true do\n  n += 1\n  if n % 10000 == 0 then print(n) end\nend";
    let mut outs = Vec::new();
    for slice in [1.0, 1e-5] {
        let mut app = app();
        gv_script::set_agent_slice(&mut app, slice);
        let e = run_with(&mut app, json!({"code": code, "budget": 200000}), |_| {}).0.unwrap_err();
        assert_eq!(e.data["kind"], json!("budget"), "{}", e.data);
        assert!(e.data["at"].as_str().unwrap().starts_with("run#1:"), "where it was: {}", e.data);
        outs.push(e.data["output"].clone());
    }
    assert_eq!(outs[0], outs[1]);
    // A pcall cannot catch the stop.
    let mut app = app();
    let e = run_with(&mut app, json!({"code": "while true do pcall(function() while true do end end) end", "budget": 100000}), |_| {})
        .0
        .unwrap_err();
    assert_eq!(e.data["kind"], json!("budget"));
    // Budget and timeout params are checked.
    assert_eq!(run_with(&mut app, json!({"code": "1", "budget": 0}), |_| {}).0.unwrap_err().code, codes::INVALID_PARAMS);
    assert_eq!(run_with(&mut app, json!({"code": "1", "timeout_s": 4000}), |_| {}).0.unwrap_err().code, codes::INVALID_PARAMS);
}

#[test]
fn the_timeout_stops_a_program_working_or_waiting() {
    let mut app = app();
    let e = run_with(&mut app, json!({"code": "while true do end", "timeout_s": 0.2}), |_| {}).0.unwrap_err();
    assert_eq!(e.data["kind"], json!("timeout"));
    gv_script::set_agent_slice(&mut app, 1e-6);
    let e = run_with(&mut app, json!({"code": "print('x')\nwhile true do gv.step(1) end", "timeout_s": 0.2}), |_| {}).0.unwrap_err();
    assert_eq!(e.data["kind"], json!("timeout"));
    assert_eq!(e.data["output"], json!(["x"]));
    assert!(app.control.hold.is_none());
    assert_eq!(ok(&mut app, "'still usable'")["result"], json!("still usable"));
}

#[test]
fn the_memory_limit_stops_a_program_and_the_vm_stays_usable() {
    let mut app = common::app_with(ScriptPlugin { agent_memory_limit: 8 << 20, ..ScriptPlugin::default() });
    ok(&mut app, "keep = 'kept'");
    let e = err(&mut app, "local t = {}\nfor i = 1, 1e8 do t[i] = string.rep('x', 64) .. i end");
    assert_eq!(e.data["kind"], json!("memory"), "{}", e.data);
    assert_eq!(ok(&mut app, "keep")["result"], json!("kept"));
}

#[test]
fn programs_cannot_yield_or_manage_programs() {
    let mut app = app();
    let e = err(&mut app, "coroutine.yield(1)");
    assert!(e.data["message"].as_str().unwrap().contains("cannot yield"), "{}", e.data);
    for m in ["agent.status", "agent.cancel", "agent.reset", "control.status"] {
        let e = err(&mut app, &format!("gv.call('{m}')"));
        assert_eq!(e.data["api_error"]["code"], json!(codes::BAD_STATE), "{m}: {}", e.data);
    }
    // ...but every other method, control-plane ones included.
    let r = ok(&mut app, "snapshot.save{slot = 'a'}\ngv.step(3)\nsnapshot.load{slot = 'a'}\nreturn gv.tick()");
    assert_eq!(r["result"], json!(0));
    assert!(ok(&mut app, "script.eval{code = '1 + 1'}.result")["result"] == json!(2));
    let r = ok(&mut app, "rpc.batch{calls = {{method = 'world.stats'}}}.failed");
    assert_eq!(r["result"], json!(0));
    // A batch does not get around the refusals (nested batches neither), and nothing in it runs.
    for m in ["agent.reset", "control.status", "engine.quit"] {
        for code in [
            format!("rpc.batch{{calls = {{{{method = 'entity.spawn', params = {{name = 'b'}}}}, {{method = '{m}'}}}}}}"),
            format!("gv.call('rpc.batch', {{calls = {{{{method = 'rpc.batch', params = {{calls = {{{{method = '{m}'}}}}}}}}}}}})"),
        ] {
            let e = err(&mut app, &code);
            assert_eq!(e.data["api_error"]["code"], json!(codes::BAD_STATE), "{code}: {}", e.data);
            assert!(e.data["message"].as_str().unwrap().contains(m), "{code}: {}", e.data);
        }
    }
    assert_eq!(app.call("entity.find", json!({"name": "b"})).unwrap()["entities"], json!([]), "nothing in a refused batch ran");
    // gv.signal is for hooks.
    assert!(err(&mut app, "gv.signal('1v0', 'x')").data["message"].as_str().unwrap().contains("script.signal"));
}

#[test]
fn math_random_is_the_programs_own_and_repeats_in_a_fresh_vm() {
    let mut a = app();
    let mut b = app();
    let h = a.state_hash_hex();
    let code = "local t = {}\nfor i = 1, 5 do t[i] = math.random(1, 1000) end\nreturn t";
    let ra = ok(&mut a, code)["result"].clone();
    assert_eq!(a.state_hash_hex(), h, "core.Rng is untouched");
    assert_eq!(ok(&mut b, code)["result"], ra);
    let seeded = "math.randomseed(7)\nreturn math.random()";
    assert_eq!(ok(&mut a, seeded)["result"], ok(&mut b, seeded)["result"]);
    assert!(ok(&mut a, "gv.rng")["result"].is_null(), "no handle on the simulation's generator");
}

// ------------------------------------------------------------------------------------------ deferred

/// Params of the stand-in `render.screenshot`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShotParams {
    width: Option<u32>,
    height: Option<u32>,
    path: Option<String>,
    include_data: Option<bool>,
}

/// Screenshot requests waiting for the next "frame".
#[derive(Default)]
struct Shots(Vec<(ReplyToken, u32, u32)>);

/// A test renderer: replies to screenshots on the next frame.
fn with_screenshots(app: &mut App) {
    app.world.insert_runtime(Shots::default());
    app.api.add_deferred("render.screenshot", spec("render", "test frame"), |app, p: ShotParams, tok| {
        assert!(p.path.is_none() && p.include_data.is_none());
        app.world.runtime_mut::<Shots>().unwrap().0.push((tok, p.width.unwrap_or(1280), p.height.unwrap_or(720)));
        Ok(())
    });
}
fn render(app: &mut App) {
    let shots = std::mem::take(&mut app.world.runtime_mut::<Shots>().unwrap().0);
    for (tok, w, h) in shots {
        app.api.complete(tok, Ok(json!({"width": w, "height": h, "data": "iVBORw0K"})));
    }
}

#[test]
fn screenshots_wait_for_a_frame_and_come_back_with_the_reply() {
    let mut app = app();
    with_screenshots(&mut app);
    let (r, frames) = run_with(
        &mut app,
        json!({"code": "gv.step(2)\nlocal a = gv.screenshot()\nlocal b = gv.screenshot{width = 32, height = 16}\nreturn {a, b}"}),
        render,
    );
    let r = r.unwrap();
    assert!(frames >= 2);
    assert_eq!(r["result"][0], json!({"screenshot": 1, "tick": 2, "width": 640, "height": 360}));
    assert_eq!(r["result"][1]["screenshot"], json!(2));
    assert_eq!(r["screenshots"].as_array().unwrap().len(), 2);
    assert_eq!(r["screenshots"][1], json!({"index": 2, "tick": 2, "width": 32, "height": 16, "data": "iVBORw0K"}));
    // No files, bounded sizes, at most 16, not inside the program's own coroutines.
    let e = run_with(&mut app, json!({"code": "gv.screenshot{path = '/tmp/x.png'}"}), render).0.unwrap_err();
    assert!(e.data["message"].as_str().unwrap().contains("path"), "{}", e.data);
    let e = run_with(&mut app, json!({"code": "gv.screenshot{width = 5000}"}), render).0.unwrap_err();
    assert_eq!(e.data["api_error"]["data"]["field"], json!("width"), "{}", e.data);
    let e = run_with(&mut app, json!({"code": "for i = 1, 17 do gv.screenshot{width = 16, height = 16} end"}), render).0.unwrap_err();
    assert!(e.data["message"].as_str().unwrap().contains("at most 16"), "{}", e.data);
    assert_eq!(e.data["screenshots"].as_array().unwrap().len(), 16, "the ones it took still come back");
    let e = run_with(&mut app, json!({"code": "return coroutine.wrap(function() return gv.screenshot() end)()"}), render).0.unwrap_err();
    assert!(e.data["message"].as_str().unwrap().contains("coroutine"), "{}", e.data);
    // A program cancelled while it waits for a screenshot: the late reply is dropped.
    let tok = match app.dispatch("agent.run", json!({"code": "gv.screenshot()"}), true) {
        Reply::Deferred(t) => t,
        Reply::Now(r) => panic!("{r:?}"),
    };
    app.call("agent.cancel", json!({})).unwrap();
    assert!(take(&mut app, tok).unwrap().is_err());
    render(&mut app);
    assert!(app.api.take_completed().is_empty(), "nobody gets the late screenshot");
}

// ------------------------------------------------------------------------------------------ help

#[test]
fn help_declares_every_method_from_its_schema() {
    let mut app = app();
    let overview = ok(&mut app, "help()")["result"].as_str().unwrap().to_string();
    assert!(overview.contains("gv.step(ticks)") && overview.contains("entity ("), "{overview}");
    let infos: Vec<(String, String)> = app.api.infos().map(|i| (i.group.to_string(), i.name.to_string())).collect();
    for (group, name) in &infos {
        let text = ok(&mut app, &format!("help('{group}')"))["result"].as_str().unwrap().to_string();
        assert!(text.contains(&format!("function {name}(")), "{name} in help('{group}'):\n{text}");
        assert!(!text.contains("??"), "{text}");
    }
    let t = ok(&mut app, "help('sim.step_until')")["result"].as_str().unwrap().to_string();
    assert!(t.contains("[\"until\"]: Condition") && t.contains("type Op ="), "{t}");
    assert!(t.contains("-- example: sim.step_until{") && t.contains("[\"until\"] = {component = "), "{t}");
    let e = err(&mut app, "help('entityy')");
    assert!(e.data["message"].as_str().unwrap().contains("entity"), "{}", e.data);
    // agent.api gives the same text to callers outside programs.
    assert_eq!(app.call("agent.api", json!({"name": "sim.step_until"})).unwrap()["text"], json!(t));
}

// ------------------------------------------------------------------- reading results and errors
// (what the crane-building agent ran into: docs/agent-friction.md)

fn help(app: &mut App, name: &str) -> String {
    ok(app, &format!("return help('{name}')"))["result"].as_str().unwrap().to_string()
}

/// Friction #54: the declarations said what a method takes but not what it returns, so programs
/// guessed result shapes (`entity.spawn{...}.entity`). A method that declares its result type
/// (`MethodSpec::returns`) is declared with it as the Luau return type, field docs included.
#[test]
fn help_declares_what_methods_return() {
    let mut app = app();
    let t = help(&mut app, "entity.spawn");
    assert!(
        t.contains("}): {\n    components: {string},  -- Names of all its components, sorted.\n    entity: Entity,  -- The entity.\n}\n"),
        "{t}"
    );
    assert!(t.contains("type Entity = string"), "{t}");
    // Results that extend another (sim.step: the status plus its own fields), optional fields,
    // and a method without parameters.
    let t = help(&mut app, "sim.step");
    assert!(t.contains("    tick: number,") && t.contains("    ticks_run: number,") && t.contains("    hash: string?,"), "{t}");
    assert!(t.contains("    stopped: Stopped?,") && t.contains("type Stopped = \"loading\" | \"panic\""), "{t}");
    assert!(help(&mut app, "snapshot.hash").contains("function snapshot.hash(p: {}?): {\n    hash: string,"), "programs see it");
    // A method that declares nothing returns nothing in its declaration.
    let t = help(&mut app, "log.mark");
    assert!(t.contains("function log.mark(p: {\n    text: string,\n})\n"), "{t}");
    // What the declaration says is what the program gets.
    let r = ok(&mut app, "local s = entity.spawn{name = 'x'}\nreturn {s.entity, s.components[1], entity.find{name = 'x'}.entities[1]}");
    assert_eq!(r["result"][0], r["result"][2], "{r}");
    assert_eq!(r["result"][1], json!("core.Name"), "{r}");
}

/// A point that is a pair or a point on a body (an untagged enum, like the workshop's RopePoint).
#[derive(Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[allow(dead_code)]
enum Spot {
    /// [x, y].
    At([f32; 2]),
    /// A point on a body.
    On {
        at: [f32; 2],
        #[serde(default)]
        body: Option<gv_core::Entity>,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct TieParams {
    from: Spot,
}

/// Friction #55 in programs: a value that fits none of an untagged enum's forms is explained by
/// the form it came closest to, which a program reads as a Luau type (`data.closest`).
#[test]
fn a_value_that_fits_no_form_names_the_closest_as_a_luau_type() {
    let mut app = app();
    app.api.add("test.tie", spec("test", "Tie"), |_, _: TieParams| Ok(json!({})));
    let e = err(&mut app, "test.tie{from = {at = {0, 1}, entity = '3v0'}}");
    let api = &e.data["api_error"];
    let msg = api["message"].as_str().unwrap();
    assert!(msg.contains("`from` fits none of the 2 forms of Spot; the closest is form 2 (A point on a body)"), "{api}");
    assert!(msg.ends_with("from.entity: unknown field `entity` (known: at, body)"), "{api}");
    let closest = api["data"]["closest"].as_str().unwrap();
    assert!(closest.ends_with("type Entity = string\n\n{at: {number}, body: Entity?}"), "{closest}");
    assert!(api["hint"].as_str().unwrap().contains("help(\"test.tie\")"), "{api}");
}

#[test]
fn print_shows_tables_as_json_and_gv_json_encodes_values() {
    let mut app = app();
    let r = ok(&mut app, "print('n', {a = 1, b = {2, 3}}, 2.5)\nlocal t = {}\nt.self = t\nprint(t)\nreturn gv.json({x = {1, 2}, y = 'z'})");
    assert_eq!(r["output"][0], json!("n\t{\"a\":1,\"b\":[2,3]}\t2.5"), "{r}");
    assert!(r["output"][1].as_str().unwrap().starts_with("table: "), "a table JSON cannot hold prints as before: {r}");
    assert_eq!(r["result"], json!("{\"x\":[1,2],\"y\":\"z\"}"));
    let e = err(&mut app, "return gv.json(function() end)");
    assert!(e.data["message"].as_str().unwrap().contains("function"), "{}", e.data);
}

#[test]
fn errors_in_programs_point_to_help_and_quote_the_source_lines() {
    let mut app = app();
    // A helper from an earlier program fails: the error quotes both programs' lines.
    ok(
        &mut app,
        "function first_pos(name)\n  local e = entity.find{name = name}.entities[1]\n  return gv.get(e, 'core.Transform2D').pos\nend",
    );
    let e = err(&mut app, "\nlocal p = first_pos('nobody')\nreturn p");
    let src = &e.data["source_lines"];
    assert_eq!(src["run#2:2"], json!("local p = first_pos('nobody')"), "{}", e.data);
    let at = e.data["at"].as_str().unwrap();
    assert!(at.starts_with("run#1:"), "{}", e.data);
    assert!(src[at].as_str().unwrap().contains("first_pos") || src[at].as_str().unwrap().contains("gv.get"), "{}", e.data);
    // An API error's hint names help(), not the control plane's rpc.discover, and the method's
    // Luau declaration replaces the JSON schema.
    let e = err(&mut app, "entity.spawn{nmae = 'x'}");
    let api = &e.data["api_error"];
    let hint = api["hint"].as_str().unwrap();
    assert!(hint.contains("help(\"entity.spawn\")") && !hint.contains("rpc.discover"), "{hint}");
    assert!(e.data["hint"].as_str().unwrap().contains("help(\"entity.spawn\")"), "{}", e.data);
    assert!(api["data"].get("params_schema").is_none(), "{api}");
    assert!(api["data"]["declaration"].as_str().unwrap().contains("function entity.spawn("), "{api}");
    assert_eq!(api["data"]["similar"], json!(["name"]), "{api}");
    // Caught with gv.try_call, the error table says the same.
    let r = ok(&mut app, "local _, err = gv.try_call('entity.spawn', {nmae = 'x'})\nreturn err.hint");
    assert!(r["result"].as_str().unwrap().contains("help(\"entity.spawn\")"), "{r}");
    // An unknown method through gv.try_call, and a bad call inside rpc.batch: help() again.
    let r = ok(&mut app, "local _, err = gv.try_call('entity.spwn', {})\nreturn err.hint");
    let hint = r["result"].as_str().unwrap();
    assert!(hint.contains("help()") && !hint.contains("rpc.discover"), "{r}");
    let r = ok(
        &mut app,
        "local r, err = gv.try_call('rpc.batch', {calls = {{method = 'entity.spawn', params = {nmae = 'x'}}}})\nreturn gv.json({r, err})",
    );
    let text = r["result"].as_str().unwrap();
    assert!(!text.contains("rpc.discover") && !text.contains("params_schema"), "{text}");
    // A syntax error quotes its line too (nothing ran).
    let e = err(&mut app, "local a = 1\nlocal b = = 2");
    let at = e.data["at"].as_str().unwrap().to_string();
    assert_eq!(e.data["source_lines"], json!({at: "local b = = 2"}), "{}", e.data);
    // Only the lines the error points at, not the whole history.
    let e = err(&mut app, "error('x')");
    let at = e.data["at"].as_str().unwrap().to_string();
    assert_eq!(e.data["source_lines"], json!({at: "error('x')"}), "{}", e.data);
}

#[test]
fn os_clock_times_a_program_and_the_rest_of_os_is_not_there() {
    let mut app = app();
    let r = ok(
        &mut app,
        "local t0 = os.clock()\nlocal s = 0\nfor i = 1, 200000 do s = s + i end\nreturn {t0, os.clock() - t0, os.time == nil, os.exit == nil, os.getenv == nil}",
    );
    let v = r["result"].as_array().unwrap();
    assert!(v[0].as_f64().unwrap() >= 0.0 && v[0].as_f64().unwrap() < 5.0, "seconds since the program started: {r}");
    assert!(v[1].as_f64().unwrap() >= 0.0, "{r}");
    assert_eq!(&v[2..], &[json!(true), json!(true), json!(true)], "{r}");
}

#[test]
fn help_for_screenshots_states_what_programs_may_ask() {
    let mut app = app();
    with_screenshots(&mut app);
    let t = ok(&mut app, "help('render.screenshot')")["result"].as_str().unwrap().to_string();
    assert!(t.contains("in programs") && t.contains("1280") && t.contains("gv.screenshot"), "{t}");
}

#[test]
fn errors_quote_only_the_sources_still_kept() {
    let mut app = app();
    ok(&mut app, "function boom()\n  error('boom')\nend");
    // Past MAX_SOURCES programs the oldest source is dropped; the helper still runs and the
    // error still points at it, without its text.
    for i in 0..256 {
        ok(&mut app, &format!("return {i}"));
    }
    let e = err(&mut app, "boom()");
    assert_eq!(e.data["at"], json!("run#1:2"), "{}", e.data);
    let src = e.data["source_lines"].as_object().unwrap();
    assert!(src.get("run#1:2").is_none(), "{}", e.data);
    assert_eq!(src.len(), 1, "the current program's line: {}", e.data);
}

// ------------------------------------------------------------------- adversarial review findings
// Each test pins one finding of the review of code mode (docs/systems/agent.md "Tests").

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

/// A deferred method that replies inside its own handler (like engine.wait_ready when nothing
/// loads): the program gets the reply, and nothing leaks to the control link.
#[test]
fn a_deferred_reply_that_comes_at_once_reaches_the_program() {
    let mut app = app();
    app.api.add_deferred("test.sync", spec("test", "replies at once"), |app, _: NoArgs, tok| {
        app.api.complete(tok, Ok(json!({"ready": true})));
        Ok(())
    });
    let (r, _) = run_with(&mut app, json!({"code": "return gv.call('test.sync', {})", "timeout_s": 5}), |_| {});
    assert_eq!(r.unwrap()["result"], json!({"ready": true}));
    assert!(app.api.take_completed().is_empty(), "no stray reply for the control link");
}

/// The interrupt budget counts the program's own work only: not slice yields, not frames spent
/// waiting inside an engine call.
#[test]
fn the_budget_does_not_depend_on_time_slices_or_waits() {
    let mut seen = Vec::new();
    for slice in [1.0, 1e-6] {
        let mut app = app();
        gv_script::set_agent_slice(&mut app, slice);
        let e = run_with(&mut app, json!({"code": "m = 0\nwhile true do m += 1 end", "budget": 300000}), |_| {}).0.unwrap_err();
        assert_eq!(e.data["kind"], json!("budget"));
        let e = run_with(&mut app, json!({"code": "n = 0\nwhile true do gv.step(7)\nn += 1 end", "budget": 3000}), |_| {}).0.unwrap_err();
        assert_eq!(e.data["kind"], json!("budget"));
        seen.push(ok(&mut app, "return {m, n, gv.tick()}")["result"].clone());
    }
    assert_eq!(seen[0], seen[1], "the same program stops at the same point whatever the slices");
}

/// `sim.step_until` from a program equals one plain call, whatever the slices: an entity that
/// goes away half-way makes the condition unmet, not an error.
#[test]
fn step_until_from_a_program_equals_one_call() {
    fn mk() -> App {
        let mut app = app();
        let d = app.call("entity.spawn", json!({"name": "d", "components": {"core.Transform2D": {"pos": [0, 0]}}})).unwrap();
        let d: gv_core::Entity = serde_json::from_value(d["entity"].clone()).unwrap();
        app.add_system(gv_core::Stage::Tick, "test.despawn", 0, move |app| {
            if app.world.tick == 5 {
                app.world.despawn(d);
            }
        });
        app
    }
    let until = json!({"entity": "0v0", "component": "core.Transform2D", "pointer": "/pos/0", "op": "eq", "value": 12345});
    let mut plain = mk();
    let p = plain.call("sim.step_until", json!({"until": until, "max_ticks": 50})).unwrap();
    assert_eq!((p["met"].clone(), p["ticks_run"].clone()), (json!(false), json!(50)), "{p}");
    for slice in [1.0, 1e-6] {
        let mut app = mk();
        gv_script::set_agent_slice(&mut app, slice);
        let code = format!("local r = sim.step_until{{['until'] = {}, max_ticks = 50}}\nreturn {{r.met, r.ticks_run}}", lua(&until));
        let r = run_with(&mut app, json!({"code": code, "hash": true}), |_| {}).0.unwrap();
        assert_eq!(r["result"], json!([false, 50]), "slice {slice}: {r}");
        assert_eq!(r["hash"], json!(plain.state_hash_hex()), "slice {slice}");
    }
}

/// A JSON value as a Lua literal (tests only: objects with identifier keys, arrays, scalars).
fn lua(v: &Value) -> String {
    match v {
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, v)| format!("{k} = {}", lua(v))).collect::<Vec<_>>().join(", ")),
        Value::Array(a) => format!("{{{}}}", a.iter().map(lua).collect::<Vec<_>>().join(", ")),
        Value::String(s) => format!("{s:?}"),
        v => v.to_string(),
    }
}

/// Like the browser: IO completes between frames.
struct AsyncIo(SyncBackend);
impl gv_assets::io::IoBackend for AsyncIo {
    fn name(&self) -> &'static str {
        "async_test"
    }
    fn submit(&mut self, id: gv_assets::io::IoId, req: gv_assets::io::IoRequest) {
        self.0.submit(id, req)
    }
    fn cancel(&mut self, id: gv_assets::io::IoId) {
        self.0.cancel(id)
    }
    fn poll(&mut self, out: &mut Vec<gv_assets::io::IoCompletion>) {
        self.0.poll(out)
    }
    fn is_sync(&self) -> bool {
        false
    }
}

/// A package with a three-entity scene, read through `io` (not preloaded).
fn scene_app(name: &str, sync: bool) -> App {
    gv_core::log::set_echo(None);
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_script_agent").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    let d = root.join("pk");
    std::fs::create_dir_all(d.join("scenes")).unwrap();
    std::fs::write(d.join("package.toml"), "[package]\nid = \"pk\"\nversion = \"1.0.0\"\n").unwrap();
    std::fs::write(d.join("scenes/s.scene.json"), r#"{"entities": [{"name": "a"}, {"name": "b"}, {"name": "c"}]}"#).unwrap();
    std::fs::write(d.join("scenes/bad.scene.json"), r#"{"entities": [{"name": "#).unwrap();
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(&root).unwrap()).unwrap();
    let io: Box<dyn gv_assets::io::IoBackend> = if sync { Box::new(SyncBackend::new()) } else { Box::new(AsyncIo(SyncBackend::new())) };
    let mut app = App::new();
    let cfg = AssetsConfig { preload: false, hot_reload: false, ..AssetsConfig::default() };
    app.world.insert_runtime(Assets::with_backend(vec![root], io, cfg));
    app.add_plugin(AssetsPlugin { roots: Vec::new() });
    app.add_plugin(ScriptPlugin::default());
    for _ in 0..100 {
        gv_assets::pump(&mut app);
        app.prefetch();
        if app.loading_total() == 0 {
            break;
        }
    }
    assert_eq!(app.loading_total(), 0, "mounted");
    app
}

/// A scene that loads between frames is in before the program's next line, wherever the slices
/// fall (and the same as with synchronous IO): pending content never lands mid-program.
#[test]
fn a_scene_loading_between_frames_lands_where_the_program_loaded_it() {
    let code = "local r = scene.load{path = 'pk:/scenes/s.scene.json'}\nlocal x = 0\nfor i = 1, 200000 do x += 1 end\nlocal m = entity.spawn{name = 'mine'}.entity\ngv.step(1)\nreturn {m, r.pending == true}";
    let mut seen = Vec::new();
    for (sync, slice) in [(true, 10.0), (false, 10.0), (false, 1e-6)] {
        let mut app = scene_app(&format!("scene_{sync}_{slice}"), sync);
        gv_script::set_agent_slice(&mut app, slice);
        let r = run_with(&mut app, json!({"code": code, "hash": true}), gv_assets::pump).0.unwrap();
        assert_eq!(r["result"][0], json!("3v0"), "the scene's entities came first (sync {sync}, slice {slice}): {r}");
        assert_eq!(r["result"][1], json!(false), "the program got the loaded scene: {r}");
        seen.push(r["hash"].clone());
    }
    assert!(seen.windows(2).all(|w| w[0] == w[1]), "{seen:?}");
    // A scene that cannot be made once its files arrive is the call's error, as with sync IO.
    for sync in [true, false] {
        let mut app = scene_app(&format!("bad_scene_{sync}"), sync);
        gv_script::set_agent_slice(&mut app, 1e-6);
        let code = "local r, e = gv.try_call('scene.load', {path = 'pk:/scenes/bad.scene.json'})\nreturn {r == nil, e and e.message or ''}";
        let r = run_with(&mut app, json!({"code": code}), gv_assets::pump).0.unwrap();
        assert_eq!(r["result"][0], json!(true), "sync {sync}: {r}");
        assert!(r["result"][1].as_str().unwrap().contains("bad.scene.json"), "sync {sync}: {r}");
    }
}

/// A program starts on a loaded world: it waits for loading gates before its first line, and
/// while it holds the simulation content applies only while it waits for it.
#[test]
fn a_program_starts_once_content_has_loaded() {
    struct Loading(usize);
    let mut app = app();
    app.world.insert_runtime(Loading(1));
    app.add_loading_gate("test", |app| app.world.runtime::<Loading>().map_or(0, |l| l.0));
    let tok = match app.dispatch("agent.run", json!({"code": "entity.spawn{name = 'x'}\nreturn 1"}), true) {
        Reply::Deferred(t) => t,
        Reply::Now(r) => panic!("{r:?}"),
    };
    for _ in 0..3 {
        gv_script::agent_pump(&mut app);
    }
    assert!(app.world.find_by_name("x").is_empty(), "nothing ran while content loads");
    assert!(app.control.content_may_apply(), "the program waits for content: it may apply");
    let st = app.call("agent.status", json!({})).unwrap();
    assert_eq!(st["running"]["waiting"], json!("loading"), "{st}");
    app.world.runtime_mut::<Loading>().unwrap().0 = 0;
    gv_script::agent_pump(&mut app);
    assert_eq!(take(&mut app, tok).unwrap().unwrap()["result"], json!(1));
    assert_eq!(app.world.find_by_name("x").len(), 1);
    // While a program works (not waiting for content), pending content must not apply.
    gv_script::set_agent_slice(&mut app, 1e-6);
    let tok = match app.dispatch("agent.run", json!({"code": "for i = 1, 1e6 do end"}), true) {
        Reply::Deferred(t) => t,
        Reply::Now(r) => panic!("{r:?}"),
    };
    assert!(!app.control.content_may_apply(), "held and not waiting for content");
    app.call("agent.cancel", json!({})).unwrap();
    gv_script::agent_pump(&mut app);
    let _ = take(&mut app, tok);
    assert!(app.control.content_may_apply(), "released");
}

/// Nothing outside the program's own code runs Lua after it ended (an error value's
/// `__tostring` included), and there is no `newproxy` to make such values.
#[test]
fn an_error_value_runs_no_code_after_the_program() {
    let mut app = app();
    assert_eq!(ok(&mut app, "newproxy == nil")["result"], json!(true));
    let t0 = gv_core::perf::now();
    let e = run_with(
        &mut app,
        json!({"code": "error(setmetatable({}, {__tostring = function() while true do end end}))", "timeout_s": 1, "budget": 1000000000}),
        |_| {},
    )
    .0
    .unwrap_err();
    assert!(gv_core::perf::now() - t0 < 0.5, "replied without running __tostring");
    assert_eq!(e.data["kind"], json!("runtime"), "{}", e.data);
    let e = err(&mut app, "error(buffer.create(4))");
    assert!(e.data["message"].as_str().unwrap().contains("buffer"), "{}", e.data);
    // A table that only looks like an engine error is not reported as one.
    let e = err(&mut app, "error({code = 5, text = 'fake', message = 'fake'})");
    assert_eq!(e.data["kind"], json!("runtime"), "{}", e.data);
    assert!(e.data.get("api_error").is_none(), "{}", e.data);
}

/// Steps inside a program's rpc.batch would run unchunked, past the timeout and agent.cancel:
/// refused, nothing runs.
#[test]
fn a_program_steps_with_gv_step_not_inside_a_batch() {
    let mut app = app();
    for m in ["sim.step", "sim.step_until"] {
        let e = err(&mut app, &format!("rpc.batch{{calls = {{{{method = 'world.stats'}}, {{method = '{m}', params = {{ticks = 10}}}}}}}}"));
        assert_eq!(e.data["api_error"]["code"], json!(codes::BAD_STATE), "{m}: {}", e.data);
        assert!(e.data["hint"].as_str().unwrap().contains("gv.step"), "{}", e.data);
    }
    assert_eq!(app.world.tick, 0);
}

/// The reply has a size limit as a whole (not per returned value), and error texts are clipped.
#[test]
fn replies_and_error_texts_have_size_limits() {
    let mut app = app();
    let r = ok(&mut app, "local s = string.rep('x', 1e6)\nlocal t = {}\nfor i = 1, 64 do t[i] = s end\nreturn table.unpack(t)");
    assert!(r["result_error"].is_string(), "too big to send: {}", r["result_error"]);
    assert!(serde_json::to_string(&r).unwrap().len() < 20 << 20, "the reply stays small");
    let e = err(&mut app, "error(string.rep('y', 4e6))");
    let n = serde_json::to_string(&e.data).unwrap().len() + e.message.len();
    assert!(n < 64 << 10, "{n} bytes of error");
    let e = err(&mut app, "local _, e = gv.try_call('entity.get', {entity = 'nope'})\ne.message = string.rep('z', 4e6)\nerror(e)");
    assert!(serde_json::to_string(&e.data).unwrap().len() + e.message.len() < 64 << 10);
}

/// A step stops at the timeout within a tick or so, even when the world turns heavy mid-way
/// (batches sized while ticks were cheap must not overshoot).
#[test]
fn a_world_that_turns_heavy_does_not_overshoot_the_timeout() {
    let mut app = app();
    app.add_system(gv_core::Stage::Tick, "test.heavy", 0, |app| {
        if app.world.tick >= 400 {
            let t = gv_core::perf::now();
            while gv_core::perf::now() - t < 0.002 {}
        }
    });
    let t0 = gv_core::perf::now();
    let e = run_with(&mut app, json!({"code": "gv.step(100000)", "timeout_s": 0.3}), |_| {}).0.unwrap_err();
    assert_eq!(e.data["kind"], json!("timeout"));
    let took = gv_core::perf::now() - t0;
    assert!(took < 0.6, "stopped {took} s after it started (timeout 0.3 s)");
}

/// agent.cancel {tag} stops only the program started with that tag (a client that gave up on
/// its program must not stop the next one).
#[test]
fn cancel_with_a_tag_stops_only_that_program() {
    let mut app = app();
    gv_script::set_agent_slice(&mut app, 1e-6);
    let tok = match app.dispatch("agent.run", json!({"code": "while true do gv.step(1) end", "tag": "mine"}), true) {
        Reply::Deferred(t) => t,
        Reply::Now(r) => panic!("{r:?}"),
    };
    gv_script::agent_pump(&mut app);
    assert_eq!(app.call("agent.status", json!({})).unwrap()["running"]["tag"], json!("mine"));
    let r = app.call("agent.cancel", json!({"tag": "theirs"})).unwrap();
    assert_eq!(r["cancelled"], json!(false), "{r}");
    assert!(gv_script::agent_running(&app));
    let r = app.call("agent.cancel", json!({"tag": "mine"})).unwrap();
    assert_eq!(r["cancelled"], json!(true), "{r}");
    assert_eq!(take(&mut app, tok).unwrap().unwrap_err().data["kind"], json!("cancelled"));
    match app.dispatch("agent.run", json!({"code": "1", "tag": "x".repeat(200)}), true) {
        Reply::Now(Err(e)) => assert_eq!(e.code, codes::INVALID_PARAMS),
        _ => panic!("a 200-character tag was taken"),
    }
}

/// The API proxies and the error type cannot be changed by one program for the next.
#[test]
fn programs_cannot_poison_the_api_tables() {
    let mut app = app();
    let r = ok(&mut app, "return {getmetatable(entity) == false, pcall(function() getmetatable(entity).__index = 1 end) == false}");
    assert_eq!(r["result"], json!([true, true]), "{r}");
    let r = ok(
        &mut app,
        "local _, e = gv.try_call('entity.get', {entity = 'nope'})\nreturn {getmetatable(e) == false, pcall(rawset, e, 'x', 1)}",
    );
    assert_eq!(r["result"][0], json!(true), "{r}");
    let e = err(&mut app, "entity.spwan{}");
    assert!(e.data["message"].as_str().unwrap().contains("did you mean"), "{}", e.data);
    for m in ["agent.cancel", "agent.reset", "agent.run"] {
        assert!(app.api.info(m).unwrap().no_rollback, "{m} cannot be undone by an atomic batch");
    }
}

/// A call that must wait, from code that cannot (a sort comparator, a metamethod), says so.
#[test]
fn waiting_where_a_program_cannot_wait_says_where() {
    let mut app = app();
    with_screenshots(&mut app);
    let e = err(&mut app, "table.sort({3, 1, 2}, function(a, b) gv.screenshot{} return a < b end)");
    assert!(e.data["api_error"]["message"].as_str().unwrap().contains("cannot wait"), "{}", e.data);
    assert!(e.data["api_error"]["hint"].as_str().unwrap().contains("comparator"), "{}", e.data);
}

/// However short the slice, every frame gets the program on (the interrupt that yielded fires
/// again on resume and must not yield again at once).
#[test]
fn a_slice_shorter_than_anything_still_makes_progress_every_frame() {
    let mut app = app();
    gv_script::set_agent_slice(&mut app, 1e-9);
    let tok = match app.dispatch(
        "agent.run",
        json!({"code": "local n = 0\nfor i = 1, 1000 do\n  for j = 1, 50 do n += j end\n  gv.step(1)\nend\nreturn n"}),
        true,
    ) {
        Reply::Deferred(t) => t,
        Reply::Now(r) => panic!("{r:?}"),
    };
    let t0 = app.world.tick;
    for _ in 0..40 {
        gv_script::agent_pump(&mut app);
    }
    assert!(app.world.tick - t0 >= 10, "40 frames ran {} ticks", app.world.tick - t0);
    app.call("agent.cancel", json!({})).unwrap();
    let _ = take(&mut app, tok);
}
