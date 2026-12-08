//! # gv_control — the engine end of the agent link
//!
//! ```text
//! agent ⇄ (MCP stdio) ⇄ gv-mcp ⇄ (WebSocket, JSON-RPC 2.0) ⇄ gv_control::Hub ⇄ App API
//! ```
//! - The engine **dials out** to the bridge (`ws://127.0.0.1:<port>/engine[/<launch-id>]?token=…`),
//!   natively (tungstenite on one background I/O thread, see [`ws_native`]) and in the browser
//!   (emscripten `websocket.h`, see `ws_emscripten`). It reconnects with exponential backoff.
//! - [`Hub::pump`] runs on the main thread **between frames**: it sends `engine.hello` on every
//!   new connection, feeds queued requests to [`App::handle_json`], sends replies, matches
//!   deferred replies (`app.api.take_completed()`) to their JSON-RPC ids, and pushes new log
//!   records (`gv_core::log::tail` with a cursor) as batched, rate-limited `log` notifications.
//! - Natively, drivers spend idle time in [`Hub::pump_until`] instead of sleeping, so requests are
//!   served as they arrive (sub-millisecond engine-side latency) while still strictly between ticks.
//! - `--control=auto` discovers the bridge through `.gravivarg/bridge.json` (written by gv-mcp)
//!   before each connection attempt: start the game normally and it attaches to the agent session.
//! - Security: loopback hosts only; the bridge checks the token and the Origin header.
//!
//! The hub also registers `control.status`, `control.quit` and `control.log_push` on the App.
//!
//! ## CONTRACT (gv_engine calls exactly this)
//! `ControlConfig::from_env_and_args`, `Hub::start`, `Hub::pump(&mut App) -> usize`,
//! `Hub::connected`, `Hub::busy`, `Hub::config`. Extensions: [`Hub::pump_until`],
//! [`Hub::quit_requested`], [`Hub::shutdown`], [`Hub::with_link`] (custom/in-memory transports).
//!
//! ## Driver loop (gv_engine)
//! ```ignore
//! let mut hub = Hub::start(ControlConfig::from_env_and_args(&args));
//! loop {
//!     hub.pump(&mut app);                       // agent commands, before input/ticks
//!     app.update(real_dt);                      // 0..N fixed ticks + Frame stage
//!     render(&mut app);                         // completes deferred replies (screenshots)
//!     if hub.quit_requested() { break; }        // `control.quit`
//!     hub.pump_until(&mut app, next_frame_at);  // native idle time: serve requests as they arrive
//! }
//! hub.shutdown();                               // flush the last replies
//! ```
pub mod api;
pub mod link;
pub mod mem;
pub mod protocol;
#[cfg(target_os = "emscripten")]
pub mod ws_emscripten;
#[cfg(not(target_os = "emscripten"))]
pub mod ws_native;

pub use api::register_api;
pub use link::{Link, LinkState};
pub use protocol::ControlUrl;

use api::ControlShared;
use gv_core::{App, ReplyToken, perf};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::VecDeque, time::Duration};

/// Crate version reported in the hello (`control.version`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Web: call `f` right after a bridge message is queued, so a driver whose frames stopped (a
/// hidden tab gets no animation frames) can pump from the WebSocket event. `None` removes it.
/// Natively a no-op: native drivers wait on the link themselves ([`Hub::pump_until`]).
pub fn set_message_waker(f: Option<fn()>) {
    #[cfg(target_os = "emscripten")]
    ws_emscripten::set_message_waker(f);
    #[cfg(not(target_os = "emscripten"))]
    let _ = f;
}

#[derive(Clone, Debug, Default)]
pub struct ControlConfig {
    /// e.g. `ws://127.0.0.1:47800/engine`, or `auto` (discover via `.gravivarg/bridge.json`).
    /// None = control plane disabled.
    pub url: Option<String>,
    pub token: Option<String>,
    /// Shown to agents (e.g. "gravivarg-native", "gravivarg-web").
    pub client_name: String,
}

impl ControlConfig {
    /// From `--control=<url>` / `--control-token=<t>` args, then `GV_CONTROL_URL` /
    /// `GV_CONTROL_TOKEN` env vars (on web: `?control=...` URL params arrive as args).
    ///
    /// Also accepted: `--control <url>` (space form), bare `--control` (= `auto`),
    /// `--control-name=<name>` / `GV_CONTROL_NAME` (client name, default `gravivarg`).
    pub fn from_env_and_args(args: &[String]) -> Self {
        let arg = |k: &str| -> Option<String> {
            let eq = format!("--{k}=");
            let bare = format!("--{k}");
            for (i, a) in args.iter().enumerate() {
                if let Some(v) = a.strip_prefix(&eq) {
                    return Some(v.to_string());
                }
                if *a == bare {
                    return Some(match args.get(i + 1) {
                        Some(next) if !next.starts_with("--") => next.clone(),
                        _ => String::new(),
                    });
                }
            }
            None
        };
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let url = arg("control").map(|u| if u.is_empty() { "auto".to_string() } else { u }).or_else(|| env("GV_CONTROL_URL"));
        ControlConfig {
            url,
            token: arg("control-token").filter(|t| !t.is_empty()).or_else(|| env("GV_CONTROL_TOKEN")),
            client_name: arg("control-name")
                .filter(|n| !n.is_empty())
                .or_else(|| env("GV_CONTROL_NAME"))
                .unwrap_or_else(|| "gravivarg".into()),
        }
    }

    /// True when `url` is `auto` (bridge discovery through `.gravivarg/bridge.json`).
    pub fn is_auto(&self) -> bool {
        self.url.as_deref().is_some_and(|u| u.eq_ignore_ascii_case("auto"))
    }
}

/// Tuning knobs. `HubOptions::from_env()` reads `GV_CONTROL_LOG` (push level).
#[derive(Clone, Debug)]
pub struct HubOptions {
    /// Minimum level of log records pushed to the bridge (None = don't push). Default `info`.
    pub push_level: Option<log::Level>,
    /// Rate limit for pushed records; the excess is counted in `dropped`. Default 500/s.
    pub push_max_per_sec: u32,
    /// Max records per `log` notification (one notification per pump). Default 256.
    pub push_batch: usize,
    /// Records before the connection moment that are (re)sent on each new connection. Default 200.
    pub push_backlog: u64,
    /// Deferred requests older than this get an error reply. Default 120 s.
    pub deferred_timeout: Duration,
    /// Reconnect backoff (doubles from min to max). Default 200 ms .. 2 s.
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// Largest reply sent; a bigger one is replaced by an error reply (the link would drop it).
    /// Default [`protocol::MAX_MESSAGE_BYTES`].
    pub max_message_bytes: usize,
    /// A pushed record's `msg` is cut to this many bytes (`truncated` = original length).
    /// Default 16 KiB.
    pub push_max_record_bytes: usize,
    /// Bytes of records per `log` notification; the rest waits for the next pump. Default 1 MiB.
    pub push_max_batch_bytes: usize,
}

impl Default for HubOptions {
    fn default() -> Self {
        HubOptions {
            push_level: Some(log::Level::Info),
            push_max_per_sec: 500,
            push_batch: 256,
            push_backlog: 200,
            deferred_timeout: Duration::from_secs(120),
            backoff_min: Duration::from_millis(200),
            backoff_max: Duration::from_secs(2),
            max_message_bytes: protocol::MAX_MESSAGE_BYTES,
            push_max_record_bytes: 16 << 10,
            push_max_batch_bytes: 1 << 20,
        }
    }
}

impl HubOptions {
    pub fn from_env() -> Self {
        let mut o = HubOptions::default();
        if let Some(l) = std::env::var("GV_CONTROL_LOG").ok().as_deref().and_then(api::parse_push_level) {
            o.push_level = l;
        }
        o
    }
}

/// Counters reported by `control.status` and [`Hub::stats`].
#[derive(Serialize, Clone, Debug, Default)]
pub struct HubStats {
    /// Successful (re)connections.
    pub connects: u64,
    /// Requests and notifications handled.
    pub requests: u64,
    /// Responses sent (immediate + deferred + expired).
    pub replies: u64,
    pub deferred_completed: u64,
    pub deferred_expired: u64,
    /// Messages from a previous connection that were ignored.
    pub stale_ignored: u64,
    pub logs_pushed: u64,
    pub logs_dropped: u64,
    /// Engine-side handling time of the last request (ms).
    pub last_request_ms: f64,
    /// Exponential moving average of engine-side handling time (ms).
    pub avg_request_ms: f64,
    pub max_request_ms: f64,
}

struct PendingDeferred {
    tok: ReplyToken,
    id: Value,
    generation: u64,
    method: String,
    since: f64,
}

pub struct Hub {
    cfg: ControlConfig,
    opts: HubOptions,
    link: Option<Box<dyn Link>>,
    url: Option<ControlUrl>,
    /// Generation we sent the hello for (0 = none yet).
    generation: u64,
    was_connected: bool,
    inbox: VecDeque<link::Inbound>,
    pending: Vec<PendingDeferred>,
    push_level: Option<log::Level>,
    log_cursor: u64,
    log_tokens: f64,
    log_refill_at: f64,
    log_dropped_unsent: u64,
    stats: HubStats,
    quit: bool,
    first_pump: bool,
    instance: String,
    started_at: f64,
    published_at: f64,
    /// Count of deferred requests ever received (pump_until early return).
    deferred_received: u64,
}

impl Hub {
    /// Start the control plane (no-op hub when `cfg.url` is None). Never blocks: the transport
    /// connects in the background and keeps retrying.
    pub fn start(cfg: ControlConfig) -> Hub {
        Self::start_with(cfg, HubOptions::from_env())
    }

    pub fn start_with(cfg: ControlConfig, opts: HubOptions) -> Hub {
        let (link, url) = make_link(&cfg, &opts);
        let mut hub = Self::build(cfg, opts, link);
        hub.url = url;
        hub
    }

    /// Use a custom transport (tests: [`mem::pair`]).
    pub fn with_link(cfg: ControlConfig, opts: HubOptions, link: Box<dyn Link>) -> Hub {
        let url = cfg.url.as_deref().and_then(|u| ControlUrl::parse(u).ok());
        let mut hub = Self::build(cfg, opts, Some(link));
        hub.url = url;
        hub
    }

    fn build(cfg: ControlConfig, opts: HubOptions, link: Option<Box<dyn Link>>) -> Hub {
        let instance = instance_id(&cfg.client_name);
        Hub {
            push_level: opts.push_level,
            log_tokens: opts.push_max_per_sec as f64,
            cfg,
            opts,
            link,
            url: None,
            generation: 0,
            was_connected: false,
            inbox: VecDeque::new(),
            pending: Vec::new(),
            log_cursor: 0,
            log_refill_at: perf::now(),
            log_dropped_unsent: 0,
            stats: HubStats::default(),
            quit: false,
            first_pump: true,
            instance,
            started_at: perf::now(),
            published_at: f64::NEG_INFINITY,
            deferred_received: 0,
        }
    }

    /// Handle all queued requests; returns how many were handled. Call between frames
    /// (never from inside a system). Also sends the hello on new connections, deferred
    /// replies that completed since the last pump, and pushed logs.
    pub fn pump(&mut self, app: &mut App) -> usize {
        if self.link.is_none() {
            return 0;
        }
        if let Some(stage) = app.running_stage() {
            log::error!(target: "control", "Hub::pump called from inside stage {stage:?}; ignored (pump between frames)");
            return 0;
        }
        if self.first_pump {
            self.first_pump = false;
            register_api(app);
            if self.url.as_ref().is_some_and(ControlUrl::wants_paused) {
                app.control.paused = true;
                log::info!(target: "control", "starting paused (control URL has paused=1); use sim.step / sim.resume");
            }
        }
        let st = self.link.as_ref().map(|l| l.state()).unwrap_or_default();
        if st.orphaned && !self.quit {
            self.quit = true;
            log::warn!(target: "control", "launcher gone (GV_CONTROL_PARENT_PID / ?parent_pid); quit requested");
        }
        if st.connected && st.generation != self.generation {
            self.on_connect(app, st.generation);
        }
        if !st.connected && self.was_connected {
            self.was_connected = false;
            // Nobody will read these replies: whoever works on them may stop (agent programs).
            for p in &self.pending {
                app.api.abandon(p.tok);
            }
        }

        let mut handled = 0;
        while let Some((g, msg)) = self.next_inbound() {
            if g != self.generation || !self.was_connected {
                self.stats.stale_ignored += 1;
                continue;
            }
            self.publish(app); // so control.status sees fresh numbers (a few µs)
            self.handle(app, &msg);
            handled += 1;
        }
        self.flush_deferred(app);
        self.expire_deferred(app);
        self.push_logs();
        if handled > 0 || perf::now() - self.published_at > 0.5 {
            self.publish(app);
        }
        handled
    }

    /// Serve requests as they arrive until `deadline` (native idle time between frames), then
    /// return. Returns early when a *new* deferred request arrived (a driver that can render
    /// early may do so) or `control.quit` was called. Sleeps until the deadline when the control
    /// plane is disabled; never blocks on web (returns after one pump).
    pub fn pump_until(&mut self, app: &mut App, deadline: std::time::Instant) -> usize {
        let deferred_before = self.deferred_received;
        let mut n = self.pump(app);
        if cfg!(target_os = "emscripten") {
            return n;
        }
        loop {
            let now = std::time::Instant::now();
            if now >= deadline || self.deferred_received != deferred_before || self.quit {
                return n;
            }
            let Some(link) = self.link.as_mut() else {
                std::thread::sleep(deadline - now);
                return n;
            };
            match link.wait(deadline - now) {
                Some(m) => {
                    self.inbox.push_back(m);
                    n += self.pump(app);
                }
                None => return n,
            }
        }
    }

    /// True while connected to a bridge (hello sent).
    pub fn connected(&self) -> bool {
        self.was_connected && self.link.as_ref().is_some_and(|l| l.state().connected)
    }
    /// True while a request is in flight or queued (drivers pump more eagerly when idle/paused).
    pub fn busy(&self) -> bool {
        !self.inbox.is_empty() || !self.pending.is_empty() || self.link.as_ref().is_some_and(|l| l.queued() > 0)
    }
    pub fn config(&self) -> &ControlConfig {
        &self.cfg
    }
    /// False when the control plane is disabled (no `--control`).
    pub fn enabled(&self) -> bool {
        self.link.is_some()
    }
    /// An agent called `control.quit`: the driver should leave its loop and call [`Hub::shutdown`].
    pub fn quit_requested(&self) -> bool {
        self.quit
    }
    /// Deferred requests waiting for a reply (e.g. a screenshot waiting for the next render).
    pub fn pending_deferred(&self) -> usize {
        self.pending.len()
    }
    /// Unique id of this engine process for the bridge (`<client_name>-<pid>-<nonce>`).
    pub fn instance(&self) -> &str {
        &self.instance
    }
    pub fn stats(&self) -> &HubStats {
        &self.stats
    }
    /// Redacted transport target, e.g. `ws://127.0.0.1:47800/engine?token=***` (None if disabled).
    pub fn target(&self) -> Option<String> {
        self.link.as_ref().map(|l| l.target())
    }

    /// Flush queued replies (bounded, ~0.5 s) and close the connection. Idempotent.
    pub fn shutdown(&mut self) {
        if let Some(mut l) = self.link.take() {
            l.shutdown(Duration::from_millis(500));
        }
    }

    // ------------------------------------------------------------------------------ internals

    fn next_inbound(&mut self) -> Option<link::Inbound> {
        if let Some(m) = self.inbox.pop_front() {
            return Some(m);
        }
        self.link.as_mut()?.try_recv()
    }

    fn send(&mut self, msg: String) {
        if let Some(l) = self.link.as_mut() {
            l.send(self.generation, msg);
        }
    }

    fn on_connect(&mut self, app: &mut App, generation: u64) {
        self.generation = generation;
        self.was_connected = true;
        self.stats.connects += 1;
        // Requests from the previous connection were failed by the bridge already.
        for p in self.pending.iter().filter(|p| p.generation != generation) {
            app.api.abandon(p.tok);
        }
        self.pending.retain(|p| p.generation == generation);
        let info = app.call("engine.info", json!({})).unwrap_or(Value::Null);
        let hello = json!({
            "protocol": gv_core::app::PROTOCOL,
            "client_name": self.cfg.client_name,
            "instance": self.instance,
            "pid": std::process::id(),
            "target": if cfg!(target_os = "emscripten") { "web" } else { "native" },
            "launch": self.url.as_ref().and_then(ControlUrl::launch_id),
            "exe": exe_info(),
            "control": {"version": VERSION, "push_level": api::level_name(self.push_level)},
            "engine": info,
        });
        self.send(protocol::notification(protocol::HELLO, hello));
        // Re-send recent history so a new bridge sees what happened before it attached.
        self.log_cursor = gv_core::log::cursor().saturating_sub(self.opts.push_backlog);
        self.log_dropped_unsent = 0;
    }

    fn handle(&mut self, app: &mut App, raw: &str) {
        let t0 = perf::now();
        let out = app.handle_json(raw);
        let secs = perf::now() - t0;
        self.stats.requests += 1;
        let ms = secs * 1000.0;
        self.stats.last_request_ms = ms;
        self.stats.avg_request_ms =
            if self.stats.requests == 1 { ms } else { self.stats.avg_request_ms + 0.05 * (ms - self.stats.avg_request_ms) };
        self.stats.max_request_ms = self.stats.max_request_ms.max(ms);
        app.perf.record_span("control.request", secs);
        self.apply_shared(app);
        if let Some(resp) = out.response {
            let resp = self.fit_reply(
                resp,
                || serde_json::from_str::<Value>(raw).ok().and_then(|v| v.get("id").cloned()),
                || serde_json::from_str::<Value>(raw).ok().and_then(|v| v["method"].as_str().map(str::to_string)).unwrap_or_default(),
            );
            self.stats.replies += 1;
            self.send(resp);
        }
        if let Some((tok, id)) = out.deferred {
            let method = serde_json::from_str::<Value>(raw)
                .ok()
                .and_then(|v| v.get("method").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            self.pending.push(PendingDeferred { tok, id, generation: self.generation, method, since: perf::now() });
            self.deferred_received += 1;
        }
    }

    fn flush_deferred(&mut self, app: &mut App) {
        for (tok, result) in app.api.take_completed() {
            let Some(i) = self.pending.iter().position(|p| p.tok == tok) else {
                log::debug!(target: "control", "deferred reply {tok:?} has no pending request (expired or from a previous connection); dropped");
                continue;
            };
            let p = self.pending.swap_remove(i);
            self.stats.deferred_completed += 1;
            if p.generation == self.generation && self.was_connected {
                self.stats.replies += 1;
                let resp = gv_core::api::response_json(p.id.clone(), result).to_string();
                let resp = self.fit_reply(resp, || Some(p.id.clone()), || p.method.clone());
                self.send(resp);
            }
        }
    }

    /// A reply over `max_message_bytes` would make the bridge reset the link (failing every call
    /// in flight); send an error reply for that request instead.
    fn fit_reply(&self, resp: String, id: impl FnOnce() -> Option<Value>, method: impl FnOnce() -> String) -> String {
        let max = self.opts.max_message_bytes;
        if resp.len() <= max {
            return resp;
        }
        let method = method();
        let mib = |n: usize| (n as f64 / 1048576.0 * 10.0).round() / 10.0;
        log::warn!(target: "control", "reply to '{method}' is {} MiB, over the {} MiB link limit; sent an error instead", mib(resp.len()), mib(max));
        let err = gv_core::ApiError::invalid(format!("the reply to '{method}' would be {} MiB, over the {} MiB link limit", mib(resp.len()), mib(max)))
            .hint("ask for less: a smaller limit or include list, fewer entities, or for render.screenshot a smaller size or path + include_data:false")
            .with("reply_bytes", json!(resp.len()))
            .with("max_bytes", json!(max));
        gv_core::api::response_json(id().unwrap_or(Value::Null), Err(err)).to_string()
    }

    fn expire_deferred(&mut self, app: &mut App) {
        if self.pending.is_empty() {
            return;
        }
        let now = perf::now();
        let default = self.opts.deferred_timeout.as_secs_f64();
        let mut i = 0;
        while i < self.pending.len() {
            // A request may ask for longer (an agent program that runs for minutes).
            let limit = app.api.lifetime(self.pending[i].tok).map_or(default, |l| l.max(default));
            if now - self.pending[i].since > limit {
                let p = self.pending.swap_remove(i);
                app.api.abandon(p.tok);
                self.stats.deferred_expired += 1;
                log::warn!(target: "control", "deferred '{}' did not complete within {limit:.0} s", p.method);
                if p.generation == self.generation && self.was_connected {
                    let err =
                        gv_core::ApiError::bad_state(format!("'{}' did not produce its deferred reply within {limit:.0} s", p.method))
                            .hint("the engine may not be rendering frames (nogpu mode, minimized window?); check sim.status and log.tail");
                    self.stats.replies += 1;
                    self.send(gv_core::api::response_json(p.id, Err(err)).to_string());
                }
            } else {
                i += 1;
            }
        }
    }

    fn push_logs(&mut self) {
        let Some(level) = self.push_level else { return };
        if !self.was_connected {
            return;
        }
        let now = perf::now();
        let rate = self.opts.push_max_per_sec as f64;
        self.log_tokens = (self.log_tokens + (now - self.log_refill_at) * rate).min(rate.max(1.0));
        self.log_refill_at = now;
        let tail = gv_core::log::tail(Some(self.log_cursor), self.opts.push_batch.max(1), level, None);
        self.log_cursor = tail.cursor;
        // Bounded notifications: a huge message is cut, and a batch stops at push_max_batch_bytes
        // (the rest is sent by the next pump; at least one record always goes).
        let mut records: Vec<Value> = Vec::with_capacity(tail.records.len());
        let mut bytes = 0;
        for r in tail.records {
            let v = cut_record(r, self.opts.push_max_record_bytes);
            let n = serde_json::to_string(&v).map_or(0, |s| s.len());
            if let Some(last) = records.last()
                && bytes + n > self.opts.push_max_batch_bytes
            {
                self.log_cursor = last["seq"].as_u64().unwrap_or(self.log_cursor);
                break;
            }
            bytes += n;
            records.push(v);
        }
        let allowed = self.log_tokens.max(0.0) as usize;
        let mut dropped = tail.dropped;
        if records.len() > allowed {
            dropped += (records.len() - allowed) as u64;
            records.truncate(allowed);
        }
        self.log_tokens -= records.len() as f64;
        self.log_dropped_unsent += dropped;
        self.stats.logs_dropped += dropped;
        if records.is_empty() && (self.log_dropped_unsent == 0 || allowed == 0) {
            return;
        }
        self.stats.logs_pushed += records.len() as u64;
        let msg = protocol::notification(
            protocol::LOG,
            json!({"records": records, "dropped": self.log_dropped_unsent, "cursor": self.log_cursor}),
        );
        self.log_dropped_unsent = 0;
        self.send(msg);
    }

    /// Apply requests made through `control.*` methods.
    fn apply_shared(&mut self, app: &mut App) {
        let Some(mut s) = app.world.runtime_mut::<ControlShared>() else { return };
        if s.quit && !self.quit {
            self.quit = true;
            log::info!(target: "control", "control.quit received; the driver should exit");
        }
        if let Some(l) = s.push_level.take() {
            self.push_level = l;
        }
    }

    /// Publish status for `control.status` and perf gauges.
    fn publish(&mut self, app: &mut App) {
        self.published_at = perf::now();
        let connected = self.connected();
        app.perf.gauge("control.connected", if connected { 1.0 } else { 0.0 });
        app.perf.gauge("control.pending_deferred", self.pending.len() as f64);
        let status = json!({
            "connected": connected,
            "target": self.link.as_ref().map(|l| l.target()),
            "client_name": self.cfg.client_name,
            "instance": self.instance,
            "generation": self.generation,
            "pending_deferred": self.pending.iter().map(|p| json!({"method": p.method, "age_s": ((perf::now() - p.since) * 10.0).round() / 10.0})).collect::<Vec<_>>(),
            "push_level": api::level_name(self.push_level),
            "uptime_s": ((perf::now() - self.started_at) * 10.0).round() / 10.0,
            "quit_requested": self.quit,
            "stats": self.stats,
        });
        if let Some(mut s) = app.world.runtime_mut::<ControlShared>() {
            s.status = status;
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn make_link(cfg: &ControlConfig, opts: &HubOptions) -> (Option<Box<dyn Link>>, Option<ControlUrl>) {
    let Some(raw) = cfg.url.as_deref() else { return (None, None) };
    let auto = cfg.is_auto();
    let url = if auto {
        None
    } else {
        match ControlUrl::parse(raw) {
            Ok(u) if u.is_loopback() => Some(u),
            Ok(u) => {
                log::error!(target: "control", "control disabled: host '{}' is not loopback (the control plane is local-only)", u.host);
                return (None, None);
            }
            Err(e) => {
                log::error!(target: "control", "control disabled: {e}");
                return (None, None);
            }
        }
    };
    #[cfg(not(target_os = "emscripten"))]
    {
        let target = match &url {
            Some(u) => ws_native::Target::Fixed { url: u.clone(), token: cfg.token.clone() },
            None => ws_native::Target::Auto,
        };
        match ws_native::WsLink::spawn(target, ws_native::Backoff { min: opts.backoff_min, max: opts.backoff_max }) {
            Ok(l) => {
                log::info!(target: "control", "control plane: dialing {}", l.target());
                (Some(Box::new(l)), url)
            }
            Err(e) => {
                log::error!(target: "control", "control disabled: cannot start I/O thread: {e}");
                (None, None)
            }
        }
    }
    #[cfg(target_os = "emscripten")]
    {
        let Some(u) = url else {
            log::error!(target: "control", "control disabled: --control=auto needs a filesystem; pass ?control=ws://127.0.0.1:<port>/engine&control-token=<t>");
            return (None, None);
        };
        let full = u.with_token(cfg.token.as_deref());
        let shown = ControlUrl::parse(&full).map(|x| x.redacted()).unwrap_or_default();
        log::info!(target: "control", "control plane: dialing {shown}");
        let l = ws_emscripten::WsLink::connect(
            full,
            shown,
            opts.backoff_min.as_millis() as i32,
            opts.backoff_max.as_millis() as i32,
            u.parent_pid(),
        );
        (Some(Box::new(l)), Some(u))
    }
}

/// A log record for the `log` notification, its `msg` cut to `max` bytes (at a char boundary,
/// `…` appended) with `truncated` = the original length in bytes.
fn cut_record(mut r: gv_core::log::Record, max: usize) -> Value {
    let full = r.msg.len();
    let cut = full > max;
    if cut {
        let mut at = max;
        while !r.msg.is_char_boundary(at) {
            at -= 1;
        }
        r.msg.truncate(at);
        r.msg.push('…');
    }
    let mut v = serde_json::to_value(&r).unwrap_or(Value::Null);
    if cut {
        v["truncated"] = json!(full);
    }
    v
}

fn instance_id(client_name: &str) -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // pid is constant (42) on emscripten, so the nonce carries the uniqueness there.
    format!("{}-{}-{:x}", client_name, std::process::id(), (nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15)) & 0xffff_ffff)
}

/// Executable path and modification time (agents use it to spot a stale binary).
fn exe_info() -> Value {
    #[cfg(not(target_os = "emscripten"))]
    {
        let Ok(path) = std::env::current_exe() else { return Value::Null };
        let mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        json!({"path": path.display().to_string(), "mtime_unix": mtime})
    }
    #[cfg(target_os = "emscripten")]
    {
        Value::Null
    }
}
