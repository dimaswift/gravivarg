//! The frame loop shared by every run mode, the run-mode drivers and the `engine.*` API.
use crate::{
    config::{AudioMode, EngineConfig, RunMode},
    input,
};
use gv_core::{ApiError, App, Deserialize, JsonSchema, Plugin, ReplyToken, Stage, json, spec};
use gv_platform::{FrameHandler, InputEvent, audio::AudioDevice};
use std::{cell::RefCell, path::Path, rc::Rc};

/// Ticks per batch in fast mode (between batches: control pump + Frame stage).
pub const FAST_BATCH: u64 = 64;
/// Fast mode gives up when Critical assets stay pending this long (seconds); real-time runs
/// log a warning (once per episode) and keep waiting.
pub const GATE_TIMEOUT_S: f64 = 60.0;
/// Web: when no frame came for this long (a hidden tab gets no animation frames), timers and
/// incoming control messages pump the control link instead ([`Engine::pump_idle`]).
pub const IDLE_PUMP_AFTER_S: f64 = 0.25;
/// Seconds of agent-program work per frame where nobody watches the frames (nogpu, headless,
/// node): long, so programs lose little time to frames.
pub const AGENT_SLICE_S: f64 = 0.1;
/// The same in a window or a web page: short, so the picture keeps moving while a program runs.
pub const AGENT_SLICE_WATCHED_S: f64 = 0.012;

/// Exit codes of the engine process (`engine.quit {code}` takes any of 0..=125).
pub mod exit {
    pub const OK: i32 = 0;
    pub const CONFIG: i32 = 2;
    pub const SCREENSHOT: i32 = 3;
    /// Package roots unreadable, the start scene failed, or critical assets never loaded.
    pub const LOADING: i32 = 4;
    pub const PANIC: i32 = 101;
    /// Highest code `engine.quit` accepts: 126+ mean "not executable" / signals to shells, and
    /// POSIX keeps only the low 8 bits.
    pub const MAX_QUIT: i32 = 125;
}

/// Runtime resource read by `engine.mode` / written by `engine.quit`.
#[derive(Clone, Debug)]
pub struct EngineCtl {
    pub mode: RunMode,
    pub fast: bool,
    pub gpu: bool,
    pub ticks_target: Option<u64>,
    pub quit: Option<i32>,
    /// Simulation-critical work pending at the last frame (all loading gates).
    pub loading: usize,
    pub args: Vec<String>,
    /// Package content (mod main scripts, start scene) has been applied. False from
    /// `Engine::new` until the packages are mounted and booted; true when no Engine drives the
    /// app (nothing to boot). The "boot" loading gate reports `!booted`.
    pub booted: bool,
    /// `engine.wait_ready` requests waiting for every loading gate to open.
    pub ready_waiters: Vec<ReadyWaiter>,
    /// A restore (snapshot.load/import, save.load) happened before content boot: the restored
    /// state is authoritative, so boot skips the start scene and the mod main scripts.
    pub restored_before_boot: bool,
    /// Package files are watched and edits reloaded (`--hot-reload`).
    pub hot_reload: bool,
}

/// A pending `engine.wait_ready` reply.
#[derive(Clone, Debug)]
pub struct ReadyWaiter {
    pub tok: ReplyToken,
    /// `gv_core::perf::now()` deadline (control plane only, never simulation state).
    pub deadline: f64,
    pub since: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaitReadyParams {
    /// Give up after this many seconds with a BAD_STATE error listing what is still loading
    /// (default 60, max 3600).
    #[serde(default = "default_wait_ready_timeout")]
    pub timeout_s: f64,
}
fn default_wait_ready_timeout() -> f64 {
    60.0
}

/// The "boot" loading gate: package content not applied yet.
fn boot_gate(app: &App) -> usize {
    app.world.runtime::<EngineCtl>().map_or(0, |c| usize::from(!c.booted))
}

fn ready_json(app: &App, waited_s: f64) -> serde_json::Value {
    json!({"ready": true, "tick": app.world.tick, "paused": app.control.paused, "entities": app.world.entity_count(), "waited_ms": (waited_s * 1e4).round() / 10.0})
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuitParams {
    /// Process exit code, 0..=125 (default 0). The engine's own: 0 ok, 2 config, 3 screenshot,
    /// 4 loading, 101 panic.
    #[serde(default)]
    pub code: i32,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

/// Registers `engine.quit` / `engine.mode` and the [`EngineCtl`] runtime resource.
pub struct EnginePlugin {
    pub mode: RunMode,
    pub fast: bool,
    pub ticks_target: Option<u64>,
    pub args: Vec<String>,
}

impl Plugin for EnginePlugin {
    fn name(&self) -> &'static str {
        "engine"
    }
    fn build(&self, app: &mut App) {
        app.world.insert_runtime(EngineCtl {
            mode: self.mode,
            fast: self.fast,
            gpu: false,
            ticks_target: self.ticks_target,
            quit: None,
            loading: 0,
            args: self.args.clone(),
            booted: true,
            ready_waiters: Vec::new(),
            restored_before_boot: false,
            hot_reload: app.world.runtime::<gv_assets::Assets>().is_some_and(|a| a.config().hot_reload),
        });
        app.add_loading_gate("boot", boot_gate);
        // render.debug {"physics": true}: the physics outlines, handed to the renderer each frame
        app.add_system(Stage::Frame, "engine.physics_overlay", crate::debug_overlay::ORDER, crate::debug_overlay::physics_overlay);
        app.add_system(Stage::PostRestore, "engine.restore_before_boot", 0, |app| {
            if let Some(mut c) = app.world.runtime_mut::<EngineCtl>()
                && !c.booted
            {
                c.restored_before_boot = true;
            }
        });
        app.api.add_deferred(
            "engine.wait_ready",
            spec("engine", "Reply once content is booted and nothing simulation-critical is loading (sim.step is refused until then)")
                .control_only()
                .example(json!({"timeout_s": 30})),
            |app, p: WaitReadyParams, tok| {
                if !(p.timeout_s > 0.0 && p.timeout_s <= 3600.0) {
                    return Err(ApiError::invalid(format!("timeout_s must be within (0, 3600], got {}", p.timeout_s))
                        .hint("omit it for the 60 s default"));
                }
                // what the control plane just introduced (spawned scripts, colliders) counts too
                app.prefetch();
                if app.loading_total() == 0 {
                    let v = ready_json(app, 0.0);
                    app.api.complete(tok, Ok(v));
                    return Ok(());
                }
                let now = gv_core::perf::now();
                let mut ctl = app.world.runtime_mut::<EngineCtl>().ok_or_else(|| {
                    ApiError::unsupported("no engine driver in this app").hint("engine.wait_ready works in apps started by gv_engine::run")
                })?;
                ctl.ready_waiters.push(ReadyWaiter { tok, deadline: now + p.timeout_s, since: now });
                Ok(())
            },
        );
        app.api.add(
            "engine.quit",
            spec("engine", "Quit the engine after this frame (process exit code)").control_only().no_rollback().example(json!({"code": 0})),
            |app, p: QuitParams| {
                if !(0..=exit::MAX_QUIT).contains(&p.code) {
                    return Err(ApiError::invalid(format!("code {} is outside 0..={}", p.code, exit::MAX_QUIT)).hint(
                        "exit codes are 0..=125 (the OS keeps 8 bits; 126+ read as signals): 0 ok, 2 config, 3 screenshot, 4 loading, 101 panic, others for your own failures",
                    ));
                }
                let mut ctl = app.world.runtime_mut::<EngineCtl>().ok_or_else(|| {
                    ApiError::unsupported("no engine driver in this app").hint("engine.quit works in apps started by gv_engine::run")
                })?;
                ctl.quit = Some(p.code);
                Ok(json!({"quitting": true, "code": p.code}))
            },
        );
        app.api.add("engine.mode", spec("engine", "Run mode (windowed|headless|nogpu), platform, GPU, fast/real-time, tick target, audio output, page visibility, panic strategy").host(), |app, _: NoParams| {
            let ctl = app
                .world
                .runtime::<EngineCtl>()
                .ok_or_else(|| ApiError::unsupported("no engine driver in this app").hint("engine.mode works in apps started by gv_engine::run"))?
                .clone();
            let audio = app.call("audio.status", json!({})).ok().map(|s| s["output"].clone());
            Ok(json!({
                "mode": ctl.mode,
                "platform": if gv_platform::IS_WEB { "web" } else { "native" },
                "gpu": ctl.gpu,
                "fast": ctl.fast,
                "ticks_target": ctl.ticks_target,
                "tick": app.world.tick,
                "paused": app.control.paused,
                "timescale": app.control.timescale,
                "loading": app.loading_total(),
                "loading_gates": app.loading().into_iter().map(|(g, n)| (g.to_string(), json!(n))).collect::<serde_json::Map<_, _>>(),
                "hot_reload": ctl.hot_reload,
                "window": if ctl.mode == RunMode::Windowed { json!({"framebuffer": gv_platform::framebuffer_size(), "dpi_scale": gv_platform::dpi_scale()}) } else { json!(null) },
                "audio": audio,
                "page_visible": gv_platform::web::page_visible(),
                "panic": if cfg!(panic = "abort") { "abort" } else { "unwind" },
                "args": ctl.args,
            }))
        });
    }
}

/// What the driver should do after a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Continue,
    Exit(i32),
}

/// An App plus everything that drives it (control hub, GPU, audio device, exit conditions).
pub struct Engine {
    pub app: App,
    pub cfg: EngineConfig,
    pub hub: gv_control::Hub,
    pub gfx: Option<gv_gfx::Gfx>,
    pub audio: Option<AudioDevice>,
    headless_gpu: bool,
    render_each_frame: bool,
    started: Option<f64>,
    gate_since: Option<f64>,
    /// The real-time gate warning was logged for the current gate episode.
    gate_warned: bool,
    scene: Option<String>,
    /// The start scene while its load is pending (async backends): its failure ends the run.
    boot_scene: Option<String>,
    /// `gv_assets::scene::SceneErrors::total` already handled.
    scene_errors_seen: u64,
    /// `--bundle=` imports were started (once the packages are mounted).
    bundles_started: bool,
    /// `--bundle=<url>` downloads content boot waits for: (download id, source).
    boot_downloads: Vec<(u64, String)>,
    frames: u64,
    /// `perf::now()` at the start of the last frame (None before the first).
    last_frame: Option<f64>,
    /// The exit code once [`Engine::finish`] ran (it runs once; later calls return this).
    finished: Option<i32>,
    /// Headless real time: (tick, control requests handled) at the last per-frame render. A
    /// paused engine renders again only when one of them changed.
    rendered_at: Option<(u64, u64)>,
}

fn packages_mounted(app: &App) -> bool {
    app.world.runtime::<gv_assets::Assets>().is_none_or(|a| a.is_mounted())
}

impl Engine {
    /// Build the app (engine plugins + `game`), apply the config, start the control hub.
    pub fn new(cfg: EngineConfig, game: impl FnOnce(&mut App)) -> Engine {
        // `--log` first: building the app mounts the packages and preloads simulation files,
        // which log at info. `init` reads GV_LOG once, so it runs before `--log` overrides it.
        gv_core::log::init();
        match cfg.log.as_deref() {
            Some("off") => gv_core::log::set_echo(None),
            Some(l) => gv_core::log::set_echo(gv_core::log::parse_level(l)),
            None => {}
        }
        // wasm under node: see the host working dir (packages/) before the assets plugin mounts.
        let node = gv_platform::web::is_node();
        if node && !gv_platform::web::mount_host_cwd() {
            log::warn!(target: "engine", "could not mount the host working directory; packages will be missing");
        }
        // ... and the package roots outside it (`--packages=<a copy elsewhere>`), at their own
        // paths: an agent's copy in a temp folder reads and saves as natively.
        if node {
            for root in &cfg.package_roots {
                let dir = root.to_string_lossy();
                if !gv_platform::web::mount_host_dir(&dir) {
                    log::warn!(target: "engine", "could not mount package root '{dir}' from the host");
                }
            }
        }
        // browser: build_app installs the HTTP fetch backend (packages/index.json)
        let mut app = crate::build_app(&cfg);
        if let Some(mut c) = app.world.runtime_mut::<EngineCtl>() {
            c.booted = false; // this driver boots package content once the packages are mounted
        }
        game(&mut app);
        app.control.paused = cfg.paused;
        app.control.timescale = cfg.timescale;
        // Agent programs work in slices between frames: short where someone watches the frames
        // (a window, a page), so drawing goes on while a program runs.
        gv_script::set_agent_slice(&mut app, if cfg.mode == RunMode::Windowed { AGENT_SLICE_WATCHED_S } else { AGENT_SLICE_S });
        input::set_viewport(&mut app, cfg.width as f32, cfg.height as f32);
        let hub = gv_control::Hub::start(cfg.control.clone());
        let scene = cfg.scene.clone();
        Engine {
            app,
            cfg,
            hub,
            gfx: None,
            audio: None,
            headless_gpu: false,
            render_each_frame: false,
            started: None,
            gate_since: None,
            gate_warned: false,
            scene,
            boot_scene: None,
            scene_errors_seen: 0,
            bundles_started: false,
            boot_downloads: Vec::new(),
            frames: 0,
            last_frame: None,
            finished: None,
            rendered_at: None,
        }
    }

    /// Frames run so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Package content has been applied (see [`EngineCtl::booted`]).
    pub fn booted(&self) -> bool {
        self.app.world.runtime::<EngineCtl>().is_none_or(|c| c.booted)
    }

    /// Answer `engine.wait_ready` requests: ready when every gate is open, else time out.
    fn resolve_ready_waiters(&mut self, pending: usize, now: f64) {
        let waiters = match self.app.world.runtime_mut::<EngineCtl>() {
            Some(mut c) if !c.ready_waiters.is_empty() => std::mem::take(&mut c.ready_waiters),
            _ => return,
        };
        let mut keep = Vec::new();
        for w in waiters {
            if pending == 0 {
                let v = ready_json(&self.app, now - w.since);
                self.app.api.complete(w.tok, Ok(v));
            } else if now >= w.deadline {
                let loading = self.app.loading();
                let err = ApiError::bad_state(format!("engine.wait_ready: still loading after {:.1} s: {loading:?}", now - w.since))
                    .hint("log.tail shows asset errors; assets.stats / physics.stats (pending_colliders) show what is stuck")
                    .with("loading", json!(loading.iter().map(|(g, n)| (g.to_string(), json!(n))).collect::<serde_json::Map<_, _>>()));
                self.app.api.complete(w.tok, Err(err));
            } else {
                keep.push(w);
            }
        }
        if let Some(mut c) = self.app.world.runtime_mut::<EngineCtl>() {
            c.ready_waiters.extend(keep);
        }
    }

    fn set_gpu(&mut self, gpu: bool) {
        if let Some(mut c) = self.app.world.runtime_mut::<EngineCtl>() {
            c.gpu = gpu;
        }
    }

    /// Start audio output per `--audio` (device falls back to virtual).
    pub fn start_audio(&mut self) {
        match self.cfg.audio_mode() {
            AudioMode::Device => {
                let Some(mut mixer) = gv_audio::take_mixer(&mut self.app) else { return };
                match AudioDevice::start(48_000, 2, move |out, ch| mixer.render(out, ch)) {
                    Ok(dev) => {
                        gv_audio::set_output(
                            &mut self.app,
                            gv_audio::OutputInfo {
                                backend: dev.backend().into(),
                                sample_rate: dev.sample_rate(),
                                channels: dev.channels(),
                                suspended: dev.suspended(),
                            },
                        );
                        log::info!(target: "engine", "audio: {} {} Hz, {} ch, {} frames/buffer", dev.backend(), dev.sample_rate(), dev.channels(), dev.buffer_frames());
                        self.audio = Some(dev);
                    }
                    Err(e) => {
                        log::warn!(target: "engine", "audio device unavailable ({e}); using virtual audio output");
                        gv_audio::detach_output(&mut self.app);
                        gv_audio::set_virtual_output(&mut self.app, true);
                    }
                }
            }
            AudioMode::Virtual => gv_audio::set_virtual_output(&mut self.app, true),
            AudioMode::Off => {}
        }
    }

    /// Headless: sokol_gfx without a window if the platform supports it.
    pub fn start_headless_gpu(&mut self) {
        match gv_gfx::headless::setup() {
            Ok(()) => {
                let mut gfx = gv_gfx::Gfx::new(&gv_gfx::GfxDesc { sample_count: 1, ..Default::default() });
                gfx.attach(&mut self.app);
                self.gfx = Some(gfx);
                self.headless_gpu = true;
                self.render_each_frame = !self.cfg.fast();
                self.set_gpu(true);
                log::info!(target: "engine", "headless GPU ready ({}x{})", self.cfg.width, self.cfg.height);
            }
            Err(e) => {
                log::warn!(target: "engine", "headless GPU unavailable ({e}); running without GPU (screenshots will fail)");
            }
        }
    }

    fn pump(&mut self) {
        let t0 = gv_core::perf::now();
        loop {
            let n = self.hub.pump(&mut self.app);
            // while paused, agents drive the sim: serve queued requests eagerly (≤ 4 ms)
            if n == 0 || !self.app.control.paused || gv_core::perf::now() - t0 > 0.004 {
                break;
            }
        }
    }

    /// Package roots that could not be read (missing or unreadable directory, HTTP error on the
    /// web): the run would otherwise go on as an empty world and print a valid-looking hash.
    fn package_root_errors(&self) -> Result<(), String> {
        let Some(assets) = self.app.world.runtime::<gv_assets::Assets>() else { return Ok(()) };
        let errors = &assets.vfs().root_errors;
        if errors.is_empty() {
            return Ok(());
        }
        let cwd = std::env::current_dir().map_or_else(|_| "?".to_string(), |d| d.display().to_string());
        Err(format!(
            "{} (working directory {cwd}). A package root is a directory of <package>/package.toml folders: run from the repository root, pass --packages=DIR[,DIR...] (env GV_PACKAGES), or --packages= for none",
            errors.join("; ")
        ))
    }

    /// Serve the control link while no frames come (web: a hidden tab gets no animation
    /// frames). Requests are answered and deferred ones complete or expire as usual, but
    /// nothing ticks on its own (an agent's `sim.step` still steps). Queued `render.screenshot`
    /// requests render offscreen. Does nothing while frames arrive, inside a stage, or after
    /// [`Engine::finish`].
    ///
    /// A quit served here (`engine.quit`, `control.quit`, gv-mcp's `engine_stop`) ends the run
    /// at once: the reply goes out, [`Engine::finish`] runs, and the final exit code is
    /// returned for the driver to report (the next [`Engine::frame`], if frames resume,
    /// returns `Step::Exit` with it). None otherwise.
    pub fn pump_idle(&mut self) -> Option<i32> {
        let now = gv_core::perf::now();
        if self.finished.is_some() || self.last_frame.is_some_and(|t| now - t < IDLE_PUMP_AFTER_S) || self.app.running_stage().is_some() {
            return None;
        }
        self.pump();
        gv_script::agent_pump(&mut self.app);
        if let Some(code) = self.quit_requested() {
            log::info!(target: "engine", "quit requested while no frames come (hidden tab); finishing now");
            return Some(self.finish(code));
        }
        self.resolve_ready_waiters(self.app.loading_total(), now);
        let shots = self.app.world.runtime::<gv_render::ScreenshotQueue>().is_some_and(|q| !q.pending.is_empty());
        if shots && let Some(g) = self.gfx.as_mut() {
            self.app.run_stage(Stage::Frame); // extract the current state for the renderer
            self.app.flush_deferred();
            g.fulfil_screenshots(&mut self.app);
            self.hub.pump(&mut self.app); // send the replies now
        }
        None
    }

    /// The exit code once the run has finished ([`Engine::finish`] ran), e.g. from
    /// [`Engine::pump_idle`].
    pub fn finished(&self) -> Option<i32> {
        self.finished
    }

    /// Node: serve a control message as soon as it arrives instead of at the next frame (the
    /// main loop runs on a ~16 ms timer there, which was the floor of every agent call).
    /// Requests run between ticks, as they do at the start of a frame, so the simulation sees
    /// the same calls in the same order; nothing ticks unless a request asks (`sim.step`).
    /// Does nothing before the first frame (startup and boot happen there) or inside a stage.
    pub fn pump_message(&mut self) {
        if self.last_frame.is_none() || self.app.running_stage().is_some() {
            return;
        }
        self.pump();
        self.resolve_ready_waiters(self.app.loading_total(), gv_core::perf::now());
    }

    fn quit_requested(&mut self) -> Option<i32> {
        if let Some(code) = self.app.world.runtime_mut::<EngineCtl>().and_then(|mut c| c.quit.take()) {
            return Some(code);
        }
        // the bridge asked this engine to stop (gv-mcp engine_stop)
        self.hub.quit_requested().then_some(exit::OK)
    }

    /// Once packages are mounted: load mod main scripts (`[scripts] main`, load order), then the
    /// scene (`--scene`, else the topmost package's `[scenes] start`; `--scene=none` skips it),
    /// then run the prefetchers so the loading gate covers the scripts and colliders they use.
    /// After a restore that came first (an agent's save.load), the restored state stands: no
    /// mods, no scene.
    fn boot_content(&mut self) -> Result<(), String> {
        self.package_root_errors()?;
        let (mods, start) = match self.app.world.runtime::<gv_assets::Assets>() {
            Some(a) => (a.main_scripts(), a.start_scene()),
            None => (Vec::new(), None),
        };
        if self.app.world.runtime::<EngineCtl>().is_some_and(|c| c.restored_before_boot) {
            self.scene = None;
            log::info!(target: "engine", "state was restored before content boot: keeping it (no start scene, no mod main scripts)");
            self.app.prefetch();
            return Ok(());
        }
        if self.cfg.mods && self.app.api.info("script.load_mod").is_some() {
            for (package, src) in mods {
                match self.app.call("script.load_mod", json!({ "package": package, "src": src })) {
                    Ok(_) => log::info!(target: "engine", "mod script {src} loaded"),
                    // A broken mod script must not take the engine down; it is reported in script.errors.
                    Err(e) => log::error!(target: "engine", "mod script {src}: {e}"),
                }
            }
        }
        let scene = match self.scene.take() {
            Some(s) if s == "none" => None,
            Some(s) => Some(s),
            None => start,
        };
        if let Some(scene) = scene {
            if self.app.api.info("scene.load").is_none() {
                return Err(format!("scene {scene}: no scene.load method (scene loading is not available in this build)"));
            }
            let r = self.app.call("scene.load", json!({ "path": scene })).map_err(|e| format!("scene {scene}: {e}"))?;
            log::info!(target: "engine", "scene {scene} requested");
            if r["pending"] == true {
                self.boot_scene = Some(scene);
            }
        }
        self.app.prefetch();
        Ok(())
    }

    /// `--bundle=`: once the packages are mounted, import the files and start the downloads;
    /// then collect the downloads as they are installed (`gv_assets::pump`, between ticks).
    /// Content boot waits until none is left, so the bundles' mods load with the packages' and
    /// their prefabs are there for the start scene. A bundle that cannot be read, downloaded or
    /// verified ends the run (`exit::LOADING`), like a package root that cannot be read.
    fn boot_bundles(&mut self) -> Option<i32> {
        if !self.bundles_started {
            self.bundles_started = true;
            for src in self.cfg.bundles.clone() {
                match gv_assets::bundle::api::import_at_boot(&mut self.app, &src) {
                    Ok(v) => match v["download"].as_u64() {
                        Some(id) => self.boot_downloads.push((id, src)),
                        None => log::info!(target: "engine", "bundle {} {} imported from {src} ({})", v["id"], v["version"], v["sha256"]),
                    },
                    Err(e) => {
                        log::error!(target: "engine", "--bundle={src}: {e}{}", e.hint_text().map(|h| format!(" (hint: {h})")).unwrap_or_default());
                        return Some(exit::LOADING);
                    }
                }
            }
        }
        let mut a = self.app.world.runtime_mut::<gv_assets::Assets>()?;
        let mut i = 0;
        while i < self.boot_downloads.len() {
            match a.take_download_outcome(self.boot_downloads[i].0) {
                None => i += 1,
                Some(Ok(v)) => {
                    let (_, src) = self.boot_downloads.remove(i);
                    log::info!(target: "engine", "bundle {} {} downloaded from {src} ({})", v["id"], v["version"], v["sha256"]);
                }
                Some(Err(e)) => {
                    let src = &self.boot_downloads[i].1;
                    log::error!(target: "engine", "--bundle={src}: {e}{}", e.hint_text().map(|h| format!(" (hint: {h})")).unwrap_or_default());
                    return Some(exit::LOADING);
                }
            }
        }
        None
    }

    /// Pending scene loads that failed since the last frame (`gv_assets::scene::SceneErrors`):
    /// the start scene failing ends every run (`exit::LOADING`, as a synchronous failure does);
    /// another scene ends a non-interactive run nobody is attached to. Otherwise the failure is
    /// logged and listed by `scene.list` (`failed_loads`).
    fn check_scene_errors(&mut self) -> Option<i32> {
        let (total, recent) = {
            let e = self.app.world.runtime::<gv_assets::scene::SceneErrors>()?;
            if e.total == self.scene_errors_seen {
                return None;
            }
            (e.total, e.recent.clone())
        };
        let new = (total - self.scene_errors_seen) as usize;
        self.scene_errors_seen = total;
        let fresh = &recent[recent.len().saturating_sub(new)..];
        if let Some(boot) = &self.boot_scene
            && let Some(f) = fresh.iter().find(|f| &f.path == boot)
        {
            log::error!(target: "engine", "start scene {boot} failed to load: {}", f.error);
            return Some(exit::LOADING);
        }
        if self.non_interactive() && !self.hub.connected() {
            for f in fresh {
                log::error!(target: "engine", "scene {} failed to load: {}", f.path, f.error);
            }
            return Some(exit::LOADING);
        }
        None
    }

    /// Runs that end by themselves (`--ticks` fast runs, `--exit-after`): nobody may be there to
    /// look at a failure, so failures end them with an error code.
    fn non_interactive(&self) -> bool {
        self.cfg.fast() || self.cfg.exit_after.is_some()
    }

    /// The UI's viewport for this frame, in points: the window (framebuffer ÷ dpi scale), or the
    /// configured size without one.
    fn set_ui_host(&self, real_dt: f64) {
        let (size, scale) = match self.cfg.mode {
            RunMode::Windowed => {
                let fb = gv_platform::framebuffer_size();
                let s = gv_platform::dpi_scale();
                let s = if s.is_finite() && s > 0.05 { s } else { 1.0 };
                ([fb[0] as f32 / s, fb[1] as f32 / s], s)
            }
            _ => ([self.cfg.width as f32, self.cfg.height as f32], 1.0),
        };
        gv_ui::set_host(&self.app, gv_ui::Host { size, scale, dt: real_dt as f32 });
    }

    /// One frame: control → (startup, scene) → loading gate → update (or a fast batch) → exits.
    pub fn frame(&mut self, real_dt: f64) -> Step {
        if let Some(code) = self.finished {
            return Step::Exit(code); // finished between frames (a quit served by pump_idle)
        }
        let now = gv_core::perf::now();
        let started = *self.started.get_or_insert(now);
        self.frames += 1;
        self.last_frame = Some(now);
        self.pump();
        // A running agent program continues here, between ticks (it holds the simulation: no
        // ticks of the frame's own run while it does).
        gv_script::agent_pump(&mut self.app);
        crate::ui_input::flush_held_releases(&mut self.app);
        if let Some(code) = self.quit_requested() {
            return Step::Exit(code);
        }
        self.app.startup();
        if !self.booted()
            && packages_mounted(&self.app)
            && let Some(code) = self.boot_bundles()
        {
            return Step::Exit(code);
        }
        // Content boot changes the world: never in the middle of an agent program's work.
        if !self.booted() && packages_mounted(&self.app) && self.boot_downloads.is_empty() && self.app.control.content_may_apply() {
            if let Some(mut c) = self.app.world.runtime_mut::<EngineCtl>() {
                c.booted = true;
            }
            if let Err(e) = self.boot_content() {
                log::error!(target: "engine", "{e}");
                return Step::Exit(exit::LOADING);
            }
        }
        if let Some(code) = self.check_scene_errors() {
            return Step::Exit(code);
        }
        if let Some(boot) = &self.boot_scene
            && !self.app.world.runtime::<gv_assets::scene::PendingScenes>().is_some_and(|p| p.0.iter().any(|(s, _)| s == boot))
        {
            self.boot_scene = None; // loaded (or dropped by a restore)
        }
        self.set_ui_host(real_dt);
        // Whatever the control plane changed this frame (spawns, restores, scene loads) is
        // requested before the gate is read, so it is covered before the next tick.
        self.app.prefetch();
        // Every loading gate: package mount + critical assets + pending scenes ("assets"),
        // content boot ("boot"), and whatever games register.
        let pending = self.app.loading_total();
        if let Some(mut c) = self.app.world.runtime_mut::<EngineCtl>() {
            c.loading = pending;
        }
        self.resolve_ready_waiters(pending, now);
        if pending > 0 {
            // loading gate: no ticks while simulation-critical assets load. Time an agent
            // program holds content back (it works, it does not wait) does not count.
            if !self.app.control.content_may_apply() {
                self.gate_since = None;
            }
            let since = *self.gate_since.get_or_insert(now);
            if now - since > GATE_TIMEOUT_S {
                let loading = self.app.loading();
                if self.cfg.fast() {
                    log::error!(target: "engine", "simulation-critical loads still pending after {GATE_TIMEOUT_S} s: {loading:?}; giving up");
                    return Step::Exit(exit::LOADING);
                }
                if !self.gate_warned {
                    self.gate_warned = true;
                    log::warn!(target: "engine", "simulation held for {GATE_TIMEOUT_S} s by loads that never finish: {loading:?} (assets.stats / log.tail show what is stuck; assets.reload {{path}} retries)");
                }
            }
            self.app.control.accumulator = 0.0;
            self.app.run_stage(Stage::Frame);
            self.app.flush_deferred(); // what the UI did this frame (app.update does the same)
        } else {
            self.gate_since = None;
            self.gate_warned = false;
            if self.cfg.fast() {
                let target = self.cfg.ticks.unwrap_or(u64::MAX);
                if !self.app.control.paused && self.app.control.hold.is_none() {
                    // ends early at a tick that starts a critical load (same ticks as any driver)
                    self.app.step_checked(FAST_BATCH.min(target.saturating_sub(self.app.world.tick)));
                }
                self.app.run_stage(Stage::Frame);
                self.app.flush_deferred();
            } else {
                self.app.update(real_dt);
            }
        }
        if let Some(code) = self.quit_requested() {
            return Step::Exit(code);
        }
        // A panic (not cleared by sim.resume) decides the exit code of a run that ends by
        // itself: at once when nobody is attached to resume it, else when the run ends.
        if self.non_interactive() && self.app.last_panic.is_some() && self.app.control.paused && !self.hub.connected() {
            log::error!(target: "engine", "simulation paused by a panic ({}); no agent connected to resume it", self.app.last_panic.as_deref().unwrap_or("?"));
            return Step::Exit(exit::PANIC);
        }
        let ended = self.cfg.ticks.is_some_and(|t| self.app.world.tick >= t) || self.cfg.exit_after.is_some_and(|s| now - started >= s);
        if ended {
            if let Some(p) = &self.app.last_panic {
                log::error!(target: "engine", "run ended after an unresolved panic ({p})");
                return Step::Exit(exit::PANIC);
            }
            return Step::Exit(exit::OK);
        }
        Step::Continue
    }

    /// Headless with a GPU: render offscreen (per frame in real-time mode). Queued
    /// `render.screenshot` requests are completed every frame either way.
    ///
    /// While paused, a frame renders only when the tick changed (`sim.step`) or the control
    /// link handled requests since the last render (camera, settings, edits, restores): nobody
    /// looks at the offscreen target, and an idle paused engine would otherwise draw the same
    /// picture 60 times a second. Screenshots always render the current state.
    pub fn render_headless(&mut self) {
        let Some(g) = self.gfx.as_mut() else { return };
        if !self.render_each_frame {
            // fast mode, or the per-frame render failed: screenshots still render on demand
            g.fulfil_screenshots(&mut self.app);
            return;
        }
        let now = (self.app.world.tick, self.hub.stats().requests);
        if self.app.control.paused && self.rendered_at == Some(now) {
            g.fulfil_screenshots(&mut self.app);
            return;
        }
        self.rendered_at = Some(now);
        if let Err(e) = g.render_offscreen(&mut self.app, self.cfg.width, self.cfg.height)
            && !g.context_lost()
        {
            log::warn!(target: "engine", "headless render failed ({e}); not rendering every frame any more");
            self.render_each_frame = false;
        }
    }

    /// Run frames back to back (no pacing) until an exit condition; returns the exit code after
    /// [`Engine::finish`]. For fast headless/nogpu runs and tests.
    pub fn run_to_exit(&mut self) -> i32 {
        let mut last = gv_core::perf::now();
        loop {
            let t = gv_core::perf::now();
            let dt = t - last;
            last = t;
            let tick = self.app.world.tick;
            if let Step::Exit(code) = self.frame(dt) {
                return self.finish(code);
            }
            self.render_headless();
            if self.app.world.tick == tick {
                self.idle_wait();
            }
        }
    }

    /// Nothing ticked in the last frame (paused, or a loading gate holds): wait a moment for
    /// agent requests or loads instead of spinning a core.
    fn idle_wait(&mut self) {
        // under node (wasm tests) sleeping would only busy-wait; the browser never gets here
        #[cfg(not(target_os = "emscripten"))]
        {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2);
            if self.hub.enabled() {
                self.hub.pump_until(&mut self.app, deadline);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }

    /// Exit work: `--screenshot`, `--print-hash`, GPU/audio shutdown. Returns the final code.
    /// Runs once: later calls (the window cleanup after a quit served by [`Engine::pump_idle`])
    /// return the first final code and do nothing.
    pub fn finish(&mut self, mut code: i32) -> i32 {
        if let Some(done) = self.finished {
            return done;
        }
        if let Some(path) = self.cfg.screenshot.clone() {
            match self.screenshot(&path) {
                Ok(()) => log::info!(target: "engine", "screenshot saved to {}", path.display()),
                Err(e) => {
                    log::error!(target: "engine", "--screenshot={}: {e}", path.display());
                    eprintln!("screenshot failed: {e}");
                    if code == exit::OK {
                        code = exit::SCREENSHOT;
                    }
                }
            }
        }
        if self.cfg.print_hash {
            // fixed key order: {"tick":N,"hash":"…"}
            println!("{{\"tick\":{},\"hash\":\"{}\"}}", self.app.world.tick, self.app.state_hash_hex());
        }
        if let Some(g) = self.gfx.as_mut() {
            g.shutdown();
        }
        self.gfx = None;
        if self.headless_gpu {
            gv_gfx::headless::shutdown();
            self.headless_gpu = false;
        }
        if let Some(dev) = self.audio.take() {
            dev.stop();
            gv_audio::detach_output(&mut self.app);
        }
        log::info!(target: "engine", "exit {code} at tick {} after {} frames", self.app.world.tick, self.frames);
        self.hub.shutdown();
        self.finished = Some(code);
        code
    }

    fn screenshot(&mut self, path: &Path) -> Result<(), String> {
        if gv_platform::IS_WEB {
            return Err("--screenshot writes files; not available on the web (use render.screenshot through the control link)".into());
        }
        let Some(g) = self.gfx.as_mut() else {
            return Err("no GPU in this run mode (use --mode=windowed or --mode=headless on a machine with Metal)".into());
        };
        let img = g.render_offscreen(&mut self.app, self.cfg.width, self.cfg.height)?;
        if img.rgba.len() != (img.width * img.height * 4) as usize {
            return Err(format!("renderer returned {} bytes for {}x{}", img.rgba.len(), img.width, img.height));
        }
        let file = std::fs::File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&img.rgba).map_err(|e| e.to_string())?;
        Ok(())
    }
}

// ------------------------------------------------------------------------------------- drivers

struct WindowedHandler {
    /// Shared with the web idle pump ([`idle_pump`]), which serves the control link while the
    /// browser sends no frames.
    engine: Rc<RefCell<Engine>>,
    exit: Option<i32>,
    ready: bool,
}

impl FrameHandler for WindowedHandler {
    fn init(&mut self) {
        #[cfg(target_os = "emscripten")]
        idle_pump::install(&self.engine);
        let mut e = self.engine.borrow_mut();
        let fb = gv_platform::framebuffer_size();
        input::set_viewport(&mut e.app, fb[0] as f32, fb[1] as f32);
        let mut gfx = gv_gfx::Gfx::new(&gv_gfx::GfxDesc { sample_count: e.cfg.msaa as i32, ..Default::default() });
        gfx.attach(&mut e.app);
        e.gfx = Some(gfx);
        e.set_gpu(true);
        e.start_audio();
        gv_platform::web::set_status("running");
    }

    fn frame(&mut self, dt: f64) {
        let mut e = self.engine.borrow_mut();
        let e = &mut *e;
        if self.exit.is_none()
            && let Step::Exit(code) = e.frame(dt)
        {
            self.exit = Some(code);
            gv_platform::set_exit_code(code);
            gv_platform::request_quit();
        }
        if let Some(text) = gv_ui::take_clipboard(&e.app) {
            gv_platform::set_clipboard(&text);
        }
        if let Some(g) = e.gfx.as_mut() {
            g.render_to_swapchain(&mut e.app, gv_platform::swapchain());
        }
        if let Some(dev) = &e.audio {
            gv_audio::set_suspended(&mut e.app, dev.suspended());
        }
        if !self.ready {
            self.ready = true;
            gv_platform::web::notify_ready();
        }
    }

    fn event(&mut self, ev: &InputEvent) {
        crate::ui_input::platform_event(&mut self.engine.borrow_mut().app, ev, gv_platform::dpi_scale());
        if matches!(ev, InputEvent::QuitRequested) && self.exit.is_none() {
            self.exit = Some(gv_platform::exit_code());
        }
    }

    fn cleanup(&mut self) {
        #[cfg(target_os = "emscripten")]
        idle_pump::uninstall();
        let code = self.engine.borrow_mut().finish(self.exit.unwrap_or_else(gv_platform::exit_code));
        gv_platform::set_exit_code(code);
    }
}

#[cfg(not(target_os = "emscripten"))]
fn run_windowless(mut engine: Engine) -> i32 {
    if engine.cfg.fast() {
        return engine.run_to_exit();
    }
    // real time: ~60 frames per second; while paused, poll the control link every ~2 ms
    let mut last = gv_core::perf::now();
    loop {
        let t = gv_core::perf::now();
        let dt = t - last;
        last = t;
        if let Step::Exit(code) = engine.frame(dt) {
            return engine.finish(code);
        }
        engine.render_headless();
        let budget = if engine.hub.busy() {
            0.0
        } else if engine.app.control.paused {
            0.002
        } else {
            1.0 / 60.0
        };
        let left = budget - (gv_core::perf::now() - t);
        if left > 0.0 {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(left);
            if engine.hub.enabled() {
                // serve agent requests while idle: sub-millisecond control latency
                engine.hub.pump_until(&mut engine.app, deadline);
            } else {
                std::thread::sleep(deadline.saturating_duration_since(std::time::Instant::now()));
            }
        }
    }
}

#[cfg(target_os = "emscripten")]
fn run_windowless(engine: Engine) -> i32 {
    // the browser drives the loop (requestAnimationFrame); fast mode spends ≤ 12 ms per frame
    let mut last = gv_core::perf::now();
    let engine = Rc::new(RefCell::new(engine));
    idle_pump::install(&engine);
    gv_platform::web::notify_ready();
    gv_platform::web::main_loop(move || {
        let t = gv_core::perf::now();
        let dt = t - last;
        last = t;
        let mut engine = engine.borrow_mut();
        loop {
            if let Step::Exit(code) = engine.frame(dt) {
                idle_pump::uninstall();
                if engine.finished().is_none() {
                    let code = engine.finish(code);
                    gv_platform::web::notify_exit(code);
                } // else the idle pump finished it (and told the page) while the tab was hidden
                return false;
            }
            engine.render_headless();
            if !engine.cfg.fast() || gv_core::perf::now() - t > 0.012 {
                return true;
            }
        }
    });
    exit::OK
}

/// Web: while the browser sends no frames (hidden tab: no `requestAnimationFrame`), a 1 s
/// interval and every incoming control message call [`Engine::pump_idle`], so agents keep
/// getting replies (and timeouts) instead of a frozen control plane. Under node, where frames
/// never stop but come on a ~16 ms timer, every incoming control message calls
/// [`Engine::pump_message`] instead (no interval), so a call costs no frame wait.
#[cfg(target_os = "emscripten")]
mod idle_pump {
    use super::Engine;
    use std::{
        cell::{Cell, RefCell},
        ffi::{c_long, c_void},
        rc::{Rc, Weak},
    };

    unsafe extern "C" {
        fn emscripten_set_interval(cb: extern "C" fn(*mut c_void), msecs: f64, user_data: *mut c_void) -> c_long;
        fn emscripten_clear_interval(id: c_long);
    }

    thread_local! {
        static ENGINE: RefCell<Weak<RefCell<Engine>>> = const { RefCell::new(Weak::new()) };
        static INTERVAL: Cell<Option<c_long>> = const { Cell::new(None) };
    }

    pub fn install(engine: &Rc<RefCell<Engine>>) {
        if !engine.borrow().hub.enabled() {
            return;
        }
        ENGINE.with(|e| *e.borrow_mut() = Rc::downgrade(engine));
        if !gv_platform::web::is_node() && INTERVAL.with(Cell::get).is_none() {
            // SAFETY: registers a JS interval; the callback ignores its argument.
            let id = unsafe { emscripten_set_interval(on_interval, 1000.0, std::ptr::null_mut()) };
            INTERVAL.with(|i| i.set(Some(id)));
        }
        gv_control::set_message_waker(Some(wake));
    }

    pub fn uninstall() {
        gv_control::set_message_waker(None);
        if let Some(id) = INTERVAL.with(Cell::take) {
            // SAFETY: `id` came from emscripten_set_interval and was not cleared yet.
            unsafe { emscripten_clear_interval(id) };
        }
        ENGINE.with(|e| *e.borrow_mut() = Weak::new());
    }

    extern "C" fn on_interval(_: *mut c_void) {
        wake();
    }

    fn wake() {
        let Some(rc) = ENGINE.with(|e| e.borrow().upgrade()) else { return };
        // busy: called from inside a frame (cannot happen from a JS task, but be safe)
        let Ok(mut engine) = rc.try_borrow_mut() else { return };
        let node = gv_platform::web::is_node();
        let quit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if node {
                // node: a control message arrived; answer it now instead of at the next frame
                engine.pump_message();
                None
            } else {
                engine.pump_idle()
            }
        }))
        .unwrap_or_else(|_| {
            log::error!(target: "engine", "{} control pump panicked", if node { "message" } else { "idle" });
            None
        });
        drop(engine);
        if let Some(code) = quit {
            // finished while hidden: tell the page now. When frames resume, the driver sees
            // `Step::Exit` (the window closes; its cleanup's `finish` is a no-op).
            gv_platform::set_exit_code(code);
            uninstall();
            gv_platform::web::notify_exit(code);
        }
    }
}

/// Run the engine: build the app (engine plugins + `game`), then drive it in the configured
/// mode. Returns the process exit code. Native windowed mode exits the process from the window
/// cleanup and never returns; on the web the browser drives the loop and this returns at once.
pub fn run(cfg: EngineConfig, game: impl FnOnce(&mut App)) -> i32 {
    if cfg.fast() && cfg.paused && cfg.control.url.is_none() {
        eprintln!("--paused with --ticks in {} mode and no --control link would never finish", cfg.mode.name());
        return exit::CONFIG;
    }
    let mut engine = Engine::new(cfg, game);
    log::info!(target: "engine", "mode {} ({}), {} API methods, plugins {:?}", engine.cfg.mode.name(), if engine.cfg.fast() { "fast" } else { "real-time" }, engine.app.api.len(), engine.app.plugins());
    match engine.cfg.mode {
        RunMode::Windowed => {
            let c = &engine.cfg;
            let wc = gv_platform::WindowConfig {
                title: c.title.clone(),
                width: c.width as i32,
                height: c.height as i32,
                sample_count: c.msaa as i32,
                fullscreen: c.fullscreen,
                ..Default::default()
            };
            gv_platform::run(wc, Box::new(WindowedHandler { engine: Rc::new(RefCell::new(engine)), exit: None, ready: false }));
            gv_platform::exit_code()
        }
        RunMode::Headless => {
            engine.start_headless_gpu();
            engine.start_audio();
            run_windowless(engine)
        }
        RunMode::NoGpu => {
            engine.start_audio();
            run_windowless(engine)
        }
    }
}
