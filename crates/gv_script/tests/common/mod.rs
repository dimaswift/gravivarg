//! Shared test scaffolding: an App with assets + scripting, script sources inserted from memory
//! (works natively and under node/wasm, where the package folder is not mounted).
#![allow(dead_code)]
use gv_assets::{Assets, AssetsPlugin};
use gv_core::{ApiError, App, Entity, Transform2D, json};
use gv_script::{Script, ScriptPlugin};
use serde_json::Value;

pub const SPINNER: &str = include_str!("../../../../packages/core/scripts/spinner.lua");
pub const ECHO: &str = include_str!("../../../../packages/core/scripts/echo.lua");
pub const WANDERER: &str = include_str!("../../../../packages/core/scripts/wanderer.lua");
pub const MAIN: &str = include_str!("../../../../packages/core/scripts/main.lua");

/// App with the example scripts of packages/core/scripts registered as in-memory assets.
pub fn app_with(plugin: ScriptPlugin) -> App {
    let mut app = App::new();
    app.add_plugin(AssetsPlugin { roots: Vec::new() });
    app.add_plugin(plugin);
    put(&mut app, "core:/scripts/spinner.lua", SPINNER);
    put(&mut app, "core:/scripts/echo.lua", ECHO);
    put(&mut app, "core:/scripts/wanderer.lua", WANDERER);
    put(&mut app, "core:/scripts/main.lua", MAIN);
    app
}

pub fn app() -> App {
    app_with(ScriptPlugin::default())
}

/// Insert (or hot-replace) a script asset.
pub fn put(app: &mut App, path: &str, code: &str) {
    app.world.runtime_mut::<Assets>().expect("AssetsPlugin").insert_bytes(path, code.as_bytes().to_vec()).expect("valid asset path");
}

/// Spawn an entity running `src` with initial `vars`, at the origin.
pub fn spawn(app: &mut App, src: &str, vars: Value) -> Entity {
    let e = app.world.spawn();
    app.world.insert(e, Transform2D::default());
    app.world.insert(e, Script::new(src).with_vars(vars));
    e
}

pub fn script(app: &App, e: Entity) -> Script {
    app.world.get_cloned::<Script>(e).expect("entity has script.Script")
}

pub fn vars(app: &App, e: Entity) -> Value {
    Value::Object(script(app, e).vars.0)
}

pub fn eval(app: &mut App, code: &str) -> Result<Value, ApiError> {
    app.call("script.eval", json!({ "code": code })).map(|r| r["result"].clone())
}

pub fn eval_as(app: &mut App, e: Entity, code: &str) -> Result<Value, ApiError> {
    app.call("script.eval", json!({ "code": code, "entity": e })).map(|r| r["result"].clone())
}

pub fn errors(app: &mut App) -> Vec<Value> {
    app.call("script.errors", json!({ "limit": 1000 })).unwrap()["errors"].as_array().cloned().unwrap_or_default()
}
