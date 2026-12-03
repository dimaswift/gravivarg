//! `control.*` API methods. Registered on the App by the first [`crate::Hub::pump`] (or
//! explicitly with [`crate::register_api`]). They talk to the hub through a runtime resource:
//! the hub publishes its status there every pump and reads back requests (quit, push level).
use gv_core::{ApiError, App, json, spec};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

/// Runtime resource shared between the hub and the `control.*` handlers. Not simulation state.
#[derive(Default)]
pub struct ControlShared {
    /// Last status published by the hub (returned by `control.status`).
    pub status: Value,
    /// Set by `control.quit`; the hub latches it into [`crate::Hub::quit_requested`].
    pub quit: bool,
    /// Set by `control.log_push`: `Some(new level)` until the hub applies it.
    pub push_level: Option<Option<log::Level>>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogPushParams {
    /// Minimum level pushed to the bridge as `log` notifications: off|error|warn|info|debug|trace.
    pub level: String,
}

/// Parse `off|none|error|warn|info|debug|trace`.
pub fn parse_push_level(s: &str) -> Option<Option<log::Level>> {
    match s.to_ascii_lowercase().as_str() {
        "off" | "none" => Some(None),
        other => gv_core::log::parse_level(other).map(Some),
    }
}

pub fn level_name(l: Option<log::Level>) -> &'static str {
    match l {
        None => "off",
        Some(log::Level::Error) => "error",
        Some(log::Level::Warn) => "warn",
        Some(log::Level::Info) => "info",
        Some(log::Level::Debug) => "debug",
        Some(log::Level::Trace) => "trace",
    }
}

/// Register `control.status`, `control.quit` and `control.log_push` (idempotent).
pub fn register_api(app: &mut App) {
    if !app.world.has_runtime::<ControlShared>() {
        app.world.insert_runtime(ControlShared::default());
    }
    if app.api.info("control.status").is_some() {
        return;
    }
    app.api.add(
        "control.status",
        spec("control", "Agent link status: connection, request counts/latency, deferred replies, log push").control_only(),
        |app, _: NoParams| {
            let s = app.world.runtime::<ControlShared>().map(|s| s.status.clone()).unwrap_or(Value::Null);
            if s.is_null() {
                return Err(ApiError::bad_state("no control hub is attached to this App")
                    .hint("control.* methods only work when the engine runs with --control=<url>|auto"));
            }
            Ok(s)
        },
    );
    app.api.add(
        "control.quit",
        spec("control", "Ask the engine process to exit cleanly (replies first, then the driver stops)")
            .mutates()
            .control_only()
            .no_rollback(),
        |app, _: NoParams| {
            let mut s = app
                .world
                .runtime_mut::<ControlShared>()
                .ok_or_else(|| ApiError::bad_state("control hub state missing").hint("restart the engine with --control"))?;
            s.quit = true;
            Ok(json!({"quitting": true, "tick": app.world.tick}))
        },
    );
    app.api.add(
        "control.log_push",
        spec("control", "Set the minimum level of log records pushed to the bridge").control_only().example(json!({"level": "warn"})),
        |app, p: LogPushParams| {
            let lvl = parse_push_level(&p.level).ok_or_else(|| {
                ApiError::invalid(format!("unknown level '{}'", p.level)).hint("use one of off|error|warn|info|debug|trace")
            })?;
            let mut s = app
                .world
                .runtime_mut::<ControlShared>()
                .ok_or_else(|| ApiError::bad_state("control hub state missing").hint("restart the engine with --control"))?;
            s.push_level = Some(lvl);
            Ok(json!({"push_level": level_name(lvl)}))
        },
    );
}
