//! # gv_control — the engine end of the agent link
//!
//! **Status: stub** (never connects). To implement (docs/ARCHITECTURE.md §12, spike:
//! mcp-and-agent-tooling):
//! - The engine *dials out* to the bridge (`ws://127.0.0.1:<port>/engine?token=...`), so the
//!   same code works natively (tungstenite on a background thread + channels) and in the browser
//!   (emscripten websocket.h). Reconnects with backoff; hello message carries engine.info.
//! - [`Hub::pump`] runs on the main thread between frames: drains queued JSON-RPC messages into
//!   `App::handle_json`, sends replies, tracks deferred replies (screenshots) via
//!   `app.api.take_completed()`, and pushes new log records as notifications.
//! - Security: token + loopback only; Origin check on the bridge side.
//!
//! ## CONTRACT (gv_engine calls exactly this)
use gv_core::App;

#[derive(Clone, Debug, Default)]
pub struct ControlConfig {
    /// e.g. `ws://127.0.0.1:47800/engine`. None = control plane disabled.
    pub url: Option<String>,
    pub token: Option<String>,
    /// Shown to agents (e.g. "gravivarg-native", "gravivarg-web").
    pub client_name: String,
}

impl ControlConfig {
    /// From `--control=<url>` / `--control-token=<t>` args, then `GV_CONTROL_URL` /
    /// `GV_CONTROL_TOKEN` env vars (on web: `?control=...` URL params arrive as args).
    pub fn from_env_and_args(args: &[String]) -> Self {
        let arg = |k: &str| args.iter().find_map(|a| a.strip_prefix(&format!("--{k}=")).map(str::to_string));
        ControlConfig {
            url: arg("control").or_else(|| std::env::var("GV_CONTROL_URL").ok()),
            token: arg("control-token").or_else(|| std::env::var("GV_CONTROL_TOKEN").ok()),
            client_name: "gravivarg".into(),
        }
    }
}

pub struct Hub {
    cfg: ControlConfig,
}

impl Hub {
    pub fn start(cfg: ControlConfig) -> Hub {
        if cfg.url.is_some() {
            log::warn!(target: "control", "gv_control is a stub; not connecting to {:?}", cfg.url);
        }
        Hub { cfg }
    }
    /// Handle all queued requests; returns how many were handled. Call between frames.
    pub fn pump(&mut self, _app: &mut App) -> usize {
        0
    }
    pub fn connected(&self) -> bool {
        false
    }
    /// True while a request is in flight or queued (drivers pump more eagerly when idle/paused).
    pub fn busy(&self) -> bool {
        false
    }
    pub fn config(&self) -> &ControlConfig {
        &self.cfg
    }
}
