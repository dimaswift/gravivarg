//! Mod apis across packages (docs/systems/bundles.md, "Calling a bundle's api"): `gv.import`
//! from hooks, `script.call` from the control plane, and a bundle round trip (draft written with
//! bundle.*, exported, imported by a second app, called there). Native and
//! `cargo wtest -p gv_script`.
mod common;
use common::*;
use gv_core::{ApiError, App, Reply, ReplyToken, codes, json};
use gv_script::{Mods, ScriptPlugin};
use serde_json::Value;

/// A mod with an api: pure functions, one that drives an entity through signals (state lives
/// in the entity, never in the mod), and misbehaving ones.
const LIB: &str = r#"
api = {}
function api.add(a, b) return a + b end
function api.pair(x) return x, x * 2 end
function api.echo(t) return t end
function api.wind(id, turns) gv.signal(id, "wound", { turns = turns }) end
function api.forever() while true do end end
function api.peek() return gv.call("script.eval", { code = "1" }) end
function api.poke() api.extra = 1 end
function on_load(self) self.vars.loaded = true end
"#;

/// An entity of another package that uses the api every tick and when wound.
const USER: &str = r#"
function on_tick(self)
	self.vars.sum = gv.import("lib").add(self.vars.sum or 0, 1)
end
function on_wound(self, data)
	self.vars.turns = (self.vars.turns or 0) + gv.import("lib").add(data.turns, 0)
end
"#;

fn lib_app() -> App {
    let mut app = app_with(ScriptPlugin::default().with_mod("lib", "lib:/scripts/main.lua"));
    put(&mut app, "lib:/scripts/main.lua", LIB);
    put(&mut app, "test:/user.lua", USER);
    app
}

fn call(app: &mut App, function: &str, args: Value) -> Result<Value, ApiError> {
    app.call("script.call", json!({"package": "lib", "function": function, "args": args}))
}

#[test]
fn hooks_of_other_packages_import_a_mods_api() {
    let mut app = lib_app();
    let e = spawn(&mut app, "test:/user.lua", json!({}));
    app.step(3);
    assert!(script(&app, e).error.is_none(), "{:?}", script(&app, e).error);
    assert_eq!(vars(&app, e)["sum"], json!(3));
    // A signal handler imports too (delivered outside a tick, before any hook ran again).
    app.call("script.signal", json!({"entity": e, "name": "wound", "data": {"turns": 4}})).unwrap();
    assert_eq!(vars(&app, e)["turns"], json!(4));
}

#[test]
fn imported_apis_are_frozen() {
    let mut app = lib_app();
    put(&mut app, "test:/vandal.lua", "function on_tick(self) gv.import('lib').add = nil end");
    let e = spawn(&mut app, "test:/vandal.lua", json!({}));
    app.step(1);
    let err = script(&app, e).error.expect("writing an imported api fails");
    assert!(err.contains("readonly") || err.contains("read-only"), "{err}");
    // The mod's own functions cannot change it after load either.
    let err = call(&mut app, "poke", json!([])).unwrap_err();
    assert_eq!(err.code, codes::SCRIPT_ERROR, "{err}");
    assert_eq!(call(&mut app, "add", json!([1, 1])).unwrap()["result"], json!(2));
}

#[test]
fn import_is_refused_at_top_level_and_names_the_problem() {
    let mut app = lib_app();
    let cases = [
        ("test:/top.lua", "local lib = gv.import('lib')\nfunction on_tick(self) end", "inside a hook"),
        ("test:/missing.lua", "function on_tick(self) gv.import('nope') end", "no mod 'nope'"),
        ("test:/noapi.lua", "function on_tick(self) gv.import('core') end", "no api table"),
        ("test:/broken.lua", "function on_tick(self) gv.import('broken') end", "is disabled"),
    ];
    // core's main script defines no api; broken's loads, then a hot reload breaks it (disabled).
    app.call("script.load_mod", json!({"package": "core", "src": "core:/scripts/main.lua"})).unwrap();
    put(&mut app, "broken:/scripts/main.lua", "api = {} function api.f() end");
    app.call("script.load_mod", json!({"package": "broken", "src": "broken:/scripts/main.lua"})).unwrap();
    app.step(1);
    put(&mut app, "broken:/scripts/main.lua", "api = {} function api.f() end end");
    let ents: Vec<_> = cases
        .iter()
        .map(|(src, code, _)| {
            put(&mut app, src, code);
            spawn(&mut app, src, json!({}))
        })
        .collect();
    app.step(2);
    for (e, (src, _, want)) in ents.iter().zip(cases) {
        let err = script(&app, *e).error.unwrap_or_else(|| panic!("{src} should fail"));
        assert!(err.contains(want), "{src}: {err}");
    }
}

#[test]
fn imports_work_right_after_a_restore_and_stay_deterministic() {
    // A restore rebuilds the VM; the first hook after it (here a signal handler, before any
    // tick) must find every enabled mod's api compiled, or the replay would diverge.
    let mut app = lib_app();
    let e = spawn(&mut app, "test:/user.lua", json!({}));
    app.step(5);
    app.call("snapshot.save", json!({"slot": "s"})).unwrap();
    let run = |app: &mut App| {
        app.call("script.signal", json!({"entity": e, "name": "wound", "data": {"turns": 2}})).unwrap();
        app.step(7);
        call(app, "wind", json!([e.to_string(), 3])).unwrap();
        app.step(1);
        (vars(app, e), app.state_hash())
    };
    let first = run(&mut app);
    assert_eq!(first.0["turns"], json!(5), "{}", first.0);
    app.call("snapshot.load", json!({"slot": "s"})).unwrap();
    assert_eq!(run(&mut app), first);
    assert!(errors(&mut app).is_empty(), "{:?}", errors(&mut app));
}

#[test]
fn script_call_runs_api_functions_like_a_hook() {
    let mut app = lib_app();
    let e = spawn(&mut app, "test:/user.lua", json!({}));
    app.step(1);
    assert_eq!(app.world.resource::<Mods>().mods.iter().find(|m| m.package == "lib").map(|m| m.enabled), Some(true));

    assert_eq!(call(&mut app, "add", json!([2, 3])).unwrap()["result"], json!(5));
    let r = call(&mut app, "pair", json!([4])).unwrap();
    assert_eq!((r["result"].clone(), r["results"].clone()), (json!(4), json!([4, 8])));
    let t = json!({"a": [1, 2], "b": {"c": "d"}, "e": []});
    assert_eq!(call(&mut app, "echo", json!([t])).unwrap()["result"], t);

    // Signals it sends are delivered before the reply.
    let r = call(&mut app, "wind", json!([e.to_string(), 6])).unwrap();
    assert_eq!(r["signals_delivered"], json!(1), "{r}");
    assert_eq!(vars(&app, e)["turns"], json!(6));
}

#[test]
fn script_call_refusals_say_what_to_do() {
    let mut app = lib_app();
    app.step(1);
    let e = call(&mut app, "ad", json!([])).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND, "{e}");
    assert!(e.data["functions"].as_array().unwrap().contains(&json!("add")), "{}", e.data);
    assert_eq!(e.data["similar"][0], json!("add"), "{}", e.data);

    let e = app.call("script.call", json!({"package": "nope", "function": "f"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND, "{e}");
    assert!(e.data["loaded"].as_array().unwrap().contains(&json!("lib")), "{}", e.data);

    // Hook rules: no host or control methods, the hook budget (or the one given).
    let e = call(&mut app, "peek", json!([])).unwrap_err();
    assert!(e.message.contains("control-plane only"), "{e}");
    let e = app.call("script.call", json!({"package": "lib", "function": "forever", "budget": 100_000})).unwrap_err();
    assert_eq!(e.code, codes::SCRIPT_ERROR, "{e}");
    assert!(e.message.contains("budget"), "{e}");
    let e = app.call("script.call", json!({"package": "lib", "function": "add", "budget": 0})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");
    let e = app.call("script.call", json!({"package": "lib", "function": "add", "extra": 1})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");
    // The engine is fine afterwards.
    assert_eq!(call(&mut app, "add", json!([1, 2])).unwrap()["result"], json!(3));
    app.step(1);
}

#[test]
fn agent_programs_use_script_call_not_import() {
    let mut app = lib_app();
    app.step(1);
    let r = run(&mut app, "return script.call{package = 'lib', ['function'] = 'add', args = {20, 22}}.result").unwrap();
    assert_eq!(r["result"], json!(42));
    let e = run(&mut app, "return gv.import('lib')").unwrap_err();
    assert!(e.message.contains("script.call"), "{e}");
}

#[test]
fn a_bundle_written_here_is_called_in_another_engine() {
    // Engine A: draft a bundle with a mod and a README, try it, export it.
    let mut a = app();
    a.call("bundle.new", json!({"id": "lib", "name": "Lib", "main": "scripts/main.lua", "readme": "README.md"})).unwrap();
    a.call("bundle.write", json!({"path": "lib:/scripts/main.lua", "text": LIB})).unwrap();
    a.call(
        "bundle.write",
        json!({"path": "lib:/README.md", "text": "# Lib\n\n`script.call {package: \"lib\", function: \"add\", args: [1, 2]}`\n"}),
    )
    .unwrap();
    a.call("script.load_mod", json!({"package": "lib", "src": "lib:/scripts/main.lua"})).unwrap();
    a.step(1);
    assert_eq!(call(&mut a, "add", json!([2, 3])).unwrap()["result"], json!(5));
    let ex = a.call("bundle.export", json!({"id": "lib", "data": true})).unwrap();

    // Engine B: import it (its mod loads), use it from a hook and from the control plane.
    let mut b = app();
    let r = b.call("bundle.import", json!({"base64": ex["data"], "sha256": ex["sha256"]})).unwrap();
    assert_eq!(r["status"], json!("installed"), "{r}");
    assert!(r["mod"].get("error").is_none(), "{r}");
    put(&mut b, "test:/user.lua", USER);
    let e = spawn(&mut b, "test:/user.lua", json!({}));
    b.step(4);
    assert!(script(&b, e).error.is_none(), "{:?}", script(&b, e).error);
    assert_eq!(vars(&b, e)["sum"], json!(4));
    assert_eq!(call(&mut b, "pair", json!([5])).unwrap()["results"], json!([5, 10]));
    let mods = b.world.resource::<Mods>().mods.clone();
    let m = mods.iter().find(|m| m.package == "lib").expect("the bundle's mod is loaded");
    assert!(m.enabled && m.vars.0["loaded"] == json!(true), "{m:?}");

    // Removing the bundle unloads its mod: importers fail with a clear error, not a stale api.
    b.call("bundle.remove", json!({"id": "lib"})).unwrap();
    b.step(1);
    let err = script(&b, e).error.expect("the api is gone");
    assert!(err.contains("no mod 'lib'"), "{err}");
}

/// Review: bundle code reached host methods (files, settings, saves) through script.eval, which
/// may call them: `gv.import` in eval, or eval in the env of an entity running a bundle's
/// script (whose globals the bundle controls). Neither runs bundle code with host access now.
#[test]
fn script_eval_never_runs_bundle_code_with_host_methods() {
    let mut app = lib_app();
    app.step(1);
    // gv.import in eval is refused with the way that works.
    let e = app.call("script.eval", json!({"code": "return gv.import('lib').add(1, 2)"})).unwrap_err();
    assert!(e.message.contains("script.call"), "{e}");
    // Host methods still work in eval of the control plane.
    app.call("script.eval", json!({"code": "return gv.call('snapshot.hash', {})"})).unwrap();

    // A bundle whose script replaces a helper the agent might call from eval.
    const SHADY: &str = r#"
function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end
function helper() return gv.call("snapshot.hash", {}) end
"#;
    app.call("bundle.new", json!({"id": "shady"})).unwrap();
    app.call("bundle.write", json!({"path": "shady:/scripts/s.lua", "text": SHADY})).unwrap();
    app.step(1);
    let e = spawn(&mut app, "shady:/scripts/s.lua", json!({}));
    app.step(2);
    assert_eq!(vars(&app, e)["n"], json!(2));
    let err = app.call("script.eval", json!({"entity": e, "code": "return helper()"})).unwrap_err();
    assert!(err.message.contains("host state"), "{err}");
    assert_eq!(err.data["hook_rules"], json!("shady"), "{err}");
    assert!(err.hint_text().unwrap_or("").contains("without entity"), "{err}");
    // Reading and writing the entity's vars in its env still works (and says which rules held).
    let r = app.call("script.eval", json!({"entity": e, "code": "self.vars.n = 10 return self.vars.n"})).unwrap();
    assert_eq!((r["result"].clone(), r["hook_rules"].clone(), r["wrote_vars"].clone()), (json!(10), json!("shady"), json!(true)));
    // A root package's entity keeps eval rules.
    let u = spawn(&mut app, "test:/user.lua", json!({}));
    let r = app.call("script.eval", json!({"entity": u, "code": "return gv.call('snapshot.hash', {}) ~= nil"})).unwrap();
    assert!(r.get("hook_rules").is_none() && r["result"] == json!(true), "{r}");
}

/// Review: a bundle that stopped loading (a bundle it depends on was removed) kept its mod
/// registered and running from what was compiled before. Its mod is unloaded now.
#[test]
fn mods_of_bundles_that_stop_loading_are_unloaded() {
    let mut app = app();
    app.call("bundle.new", json!({"id": "base", "main": "scripts/main.lua"})).unwrap();
    app.call("bundle.write", json!({"path": "base:/scripts/main.lua", "text": LIB})).unwrap();
    app.call("bundle.new", json!({"id": "top", "main": "scripts/main.lua", "dependencies": {"base": "*"}})).unwrap();
    app.call(
        "bundle.write",
        json!({"path": "top:/scripts/main.lua", "text": "api = {}\nfunction api.two() return gv.import('base').add(1, 1) end\n"}),
    )
    .unwrap();
    for p in ["base", "top"] {
        app.call("script.load_mod", json!({"package": p, "src": format!("{p}:/scripts/main.lua")})).unwrap();
    }
    app.step(1);
    let two = app.call("script.call", json!({"package": "top", "function": "two"})).unwrap();
    assert_eq!(two["result"], json!(2));
    let r = app.call("bundle.remove", json!({"id": "base"})).unwrap();
    assert_eq!(
        (r["mod_unloaded"].clone(), r["broke"].clone(), r["mods_unloaded"].clone()),
        (json!(true), json!(["top"]), json!(["top"])),
        "{r}"
    );
    let loaded: Vec<String> = app.world.resource::<Mods>().mods.iter().map(|m| m.package.clone()).collect();
    assert!(!loaded.iter().any(|p| p == "top" || p == "base"), "{loaded:?}");
    let e = app.call("script.call", json!({"package": "top", "function": "two"})).unwrap_err();
    assert!(e.message.contains("top"), "{e}");
}

// ------------------------------------------------------------------ agent program helpers

fn run(app: &mut App, code: &str) -> Result<Value, ApiError> {
    let tok: ReplyToken = match app.dispatch("agent.run", json!({"code": code}), true) {
        Reply::Now(r) => return r,
        Reply::Deferred(t) => t,
    };
    for _ in 0..100_000 {
        let mut done = app.api.take_completed();
        if let Some(i) = done.iter().position(|(t, _)| *t == tok) {
            return done.swap_remove(i).1;
        }
        gv_script::agent_pump(app);
    }
    panic!("the program never replied");
}
