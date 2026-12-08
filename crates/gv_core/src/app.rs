//! App = World + ordered systems + API registry. The same App runs windowed, headless, under
//! node, and inside `cargo test`; drivers (gv_engine / gv_platform) only decide *when* to call
//! [`App::update`] / [`App::tick`] and when to render.
//!
//! ## Frame anatomy (driver-side)
//! ```text
//! input → control.pump (agent commands, between ticks) → app.update(real_dt) → render → present
//!                                                          └ 0..N × tick(): PreTick → Tick → PostTick
//!                                                          └ Frame stage (variable rate, non-sim)
//! ```
//! Systems in `PreTick/Tick/PostTick` are simulation: deterministic, fixed dt, may mutate state.
//! `Frame` systems must not mutate simulation state (camera smoothing, UI, audio params...).
use crate::{Rng, SimControl, Time, World, api::Api, perf::Perf, snapshot::hash_hex};
use std::{cell::Cell, panic::AssertUnwindSafe};

/// Control protocol identifier reported by `rpc.discover` and `engine.hello`.
pub const PROTOCOL: &str = "gv-control/1";

/// Why [`App::step_checked`] stopped before running every requested tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stopped {
    /// A tick left simulation-critical work pending (a loading gate closed).
    Loading,
    /// A system panicked; the sim is paused.
    Panic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
pub enum Stage {
    /// Once, on the first update/tick (after all plugins are built).
    Startup,
    /// Start of each fixed tick: clear per-tick event queues, apply queued input.
    PreTick,
    /// Simulation: scripts, game logic, physics step. Deterministic order (by `order`, then registration).
    Tick,
    /// After simulation: write-back, derived state, event dispatch.
    PostTick,
    /// Once per `update` call, variable rate. Must not mutate simulation state.
    Frame,
    /// After `restore()` replaced the world: rebuild runtime caches from serialized state.
    PostRestore,
}

/// A plugin bundles components, resources, systems and API methods. Engine subsystems
/// (physics, scripting, assets, render extraction) and the game itself are plugins.
pub trait Plugin {
    fn name(&self) -> &'static str;
    fn build(&self, app: &mut App);
}

type SystemFn = Box<dyn FnMut(&mut App)>;

struct System {
    name: String,
    stage: Stage,
    order: i32,
    seq: u32,
    f: SystemFn,
}

impl System {
    fn info(&self) -> SystemInfo {
        SystemInfo { name: self.name.clone(), stage: self.stage, order: self.order }
    }
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct SystemInfo {
    pub name: String,
    pub stage: Stage,
    pub order: i32,
}

/// Work queued by [`App::defer`] while a stage runs.
type Deferred = Box<dyn FnOnce(&mut App)>;

pub struct App {
    pub world: World,
    pub api: Api,
    pub control: SimControl,
    pub perf: Perf,
    systems: Vec<System>,
    /// Systems added while a stage was running; merged after the stage.
    pending_systems: Vec<System>,
    next_seq: u32,
    plugins: Vec<&'static str>,
    started: bool,
    running_stage: Cell<Option<Stage>>,
    /// Depth of [`App::call_read_only`] calls in progress.
    read_only_calls: Cell<u32>,
    /// Set when a simulation system panicked; the sim is paused and the message kept for agents.
    pub last_panic: Option<String>,
    /// Commands queued with [`App::defer`] while a stage was running.
    deferred: Vec<Deferred>,
    /// One clear function per registered event type ([`App::add_event`]).
    pub(crate) event_clears: Vec<fn(&World)>,
    /// [`App::systems`] as of the last schedule change (readable while a stage runs).
    system_infos: Vec<SystemInfo>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    /// A bare app with core components, resources and API methods registered.
    pub fn new() -> Self {
        crate::log::init();
        let mut app = App {
            world: World::new(),
            api: Api::default(),
            control: SimControl::default(),
            perf: Perf::default(),
            systems: Vec::new(),
            pending_systems: Vec::new(),
            next_seq: 0,
            plugins: Vec::new(),
            started: false,
            running_stage: Cell::new(None),
            read_only_calls: Cell::new(0),
            last_panic: None,
            deferred: Vec::new(),
            event_clears: Vec::new(),
            system_infos: Vec::new(),
        };
        crate::components::register(&mut app.world);
        app.world
            .register_resource::<Time>("Fixed simulation step (seconds per tick).")
            .register_resource::<Rng>("Deterministic PCG32 random state. The only allowed randomness in simulation.");
        app.add_event::<crate::Signal>();
        crate::builtin::register(&mut app);
        app
    }

    pub fn add_plugin(&mut self, p: impl Plugin) -> &mut Self {
        let name = p.name();
        if self.plugins.contains(&name) {
            log::warn!(target: "core", "plugin '{name}' added twice; ignored");
            return self;
        }
        self.plugins.push(name);
        p.build(self);
        self
    }
    pub fn plugins(&self) -> &[&'static str] {
        &self.plugins
    }
    pub fn has_plugin(&self, name: &str) -> bool {
        self.plugins.contains(&name)
    }

    /// Add a system. Within a stage, systems run by ascending `order`, then registration order.
    /// Conventional orders in `Tick`: scripts 100, game logic 200, physics 500, post-physics 600.
    pub fn add_system(&mut self, stage: Stage, name: impl Into<String>, order: i32, f: impl FnMut(&mut App) + 'static) -> &mut Self {
        let s = System { name: name.into(), stage, order, seq: self.next_seq, f: Box::new(f) };
        self.next_seq += 1;
        if self.running_stage.get().is_some() {
            self.pending_systems.push(s);
        } else {
            self.systems.push(s);
            self.sort_systems();
        }
        self
    }
    fn sort_systems(&mut self) {
        self.systems.sort_by_key(|s| (s.stage, s.order, s.seq));
        self.system_infos = self.systems.iter().map(System::info).collect();
    }
    /// Systems in run order, including those added while a stage runs (they join after it).
    /// Works from inside a stage too (e.g. a script calling `app.systems`).
    pub fn systems(&self) -> Vec<SystemInfo> {
        let mut v = self.system_infos.clone();
        if !self.pending_systems.is_empty() {
            v.extend(self.pending_systems.iter().map(System::info));
            v.sort_by_key(|s| (s.stage, s.order)); // stable: registration order within ties
        }
        v
    }

    /// Run one stage's systems in order. Panics in simulation stages pause the sim and are
    /// reported via `last_panic` + the log instead of killing the process (dev builds).
    pub fn run_stage(&mut self, stage: Stage) {
        if self.running_stage.get().is_some() {
            log::error!(target: "core", "run_stage({stage:?}) called re-entrantly from a system; ignored");
            return;
        }
        let mut systems = std::mem::take(&mut self.systems);
        self.running_stage.set(Some(stage));
        for s in systems.iter_mut().filter(|s| s.stage == stage) {
            let t0 = crate::perf::now();
            let r = std::panic::catch_unwind(AssertUnwindSafe(|| (s.f)(self)));
            self.perf.record_system(&s.name, crate::perf::now() - t0);
            if let Err(p) = r {
                let msg = if let Some(m) = p.downcast_ref::<&str>() {
                    m.to_string()
                } else if let Some(m) = p.downcast_ref::<String>() {
                    m.clone()
                } else {
                    "non-string panic".into()
                };
                let full = format!("system '{}' ({stage:?}) panicked at tick {}: {msg}", s.name, self.world.tick);
                log::error!(target: "core", "{full}; simulation paused");
                self.last_panic = Some(full);
                self.control.paused = true;
                break;
            }
        }
        self.running_stage.set(None);
        systems.append(&mut self.pending_systems);
        self.systems = systems;
        self.sort_systems();
    }
    /// The stage currently executing, if any (re-entrancy guards for API methods).
    pub fn running_stage(&self) -> Option<Stage> {
        self.running_stage.get()
    }
    /// Inside [`App::call_read_only`]: the caller must not change the world, so methods that
    /// would apply pending edits as a side effect (physics queries inside a tick) skip that.
    pub fn in_read_only_call(&self) -> bool {
        self.read_only_calls.get() > 0
    }
    pub(crate) fn enter_read_only_call(&self, enter: bool) {
        let d = self.read_only_calls.get();
        self.read_only_calls.set(if enter { d + 1 } else { d.saturating_sub(1) });
    }

    /// Run `f` at the next safe point: immediately when no stage is running (control plane),
    /// otherwise at the end of the current tick (after `PostTick`, before the next tick) or after
    /// the `Frame` stage. FIFO, deterministic. Use it for operations that must not run inside a
    /// stage — replacing the world (`snapshot.load`, `save.load`), enabling packages, loading
    /// scenes — when they are requested from scripts or systems.
    pub fn defer(&mut self, f: impl FnOnce(&mut App) + 'static) {
        if self.running_stage.get().is_some() {
            self.deferred.push(Box::new(f));
        } else {
            f(self);
            self.flush_deferred();
        }
    }
    /// Number of queued deferred commands.
    pub fn deferred_len(&self) -> usize {
        self.deferred.len()
    }
    /// Run queued deferred commands (also called by `tick`/`update`). Commands may defer more;
    /// at most 64 rounds per flush (a command that keeps re-deferring itself is a bug).
    pub fn flush_deferred(&mut self) {
        if self.running_stage.get().is_some() {
            return;
        }
        for _ in 0..64 {
            if self.deferred.is_empty() {
                return;
            }
            for f in std::mem::take(&mut self.deferred) {
                f(self);
            }
        }
        log::error!(target: "core", "deferred commands still re-queueing after 64 rounds; {} dropped", self.deferred.len());
        self.deferred.clear();
    }

    /// Run `Startup` once. Called automatically by `tick`/`update`.
    pub fn startup(&mut self) {
        if !self.started {
            self.started = true;
            self.run_stage(Stage::Startup);
            self.flush_deferred();
        }
    }

    /// Advance exactly one fixed tick (ignores `paused` and the loading gates).
    pub fn tick(&mut self) {
        self.startup();
        let t0 = crate::perf::now();
        crate::log::set_tick(self.world.tick);
        self.run_stage(Stage::PreTick);
        self.run_stage(Stage::Tick);
        self.run_stage(Stage::PostTick);
        // Events are tick-local even when a panic stopped PostTick before its clear systems.
        self.clear_all_events();
        self.world.tick += 1;
        crate::log::set_tick(self.world.tick);
        self.flush_deferred();
        self.perf.record_tick(crate::perf::now() - t0);
    }

    /// Advance `n` ticks; stops early if a system panicked or a tick closed an open loading gate.
    /// Returns ticks executed. See [`App::step_checked`].
    pub fn step(&mut self, n: u64) -> u64 {
        self.step_checked(n).0
    }

    /// Advance up to `n` ticks and say why the batch stopped early, if it did:
    /// - [`Stopped::Panic`]: a system panicked (the sim is paused, `last_panic` is set);
    /// - [`Stopped::Loading`]: the loading gates were open before a tick and that tick left
    ///   simulation-critical work pending (e.g. a script spawned an entity whose collider is not
    ///   loaded). The rest of the batch would run without it, so how many ticks miss it would
    ///   depend on how the caller batched its ticks; stopping makes every driver (one `sim.step`
    ///   of N, N steps of 1, real-time frames) run the same ticks.
    ///
    /// When the gates already hold before a tick (a test driving the app on purpose while
    /// content loads), that tick runs regardless; `sim.step` refuses that case up front.
    pub fn step_checked(&mut self, n: u64) -> (u64, Option<Stopped>) {
        self.step_checked_until(n, f64::INFINITY)
    }

    /// [`App::step_checked`] that also ends the batch, without a `Stopped` reason, once the wall
    /// clock ([`crate::perf::now`]) passes `deadline` after a tick: for callers that run the
    /// rest in later frames (agent programs). Ticks are ticks: how the work is cut changes only
    /// when it runs, never what it computes.
    pub fn step_checked_until(&mut self, n: u64, deadline: f64) -> (u64, Option<Stopped>) {
        let mut done = 0;
        let panics_before = self.last_panic.clone();
        if n > 0 {
            self.prefetch();
        }
        let mut open = n > 0 && self.loading_total() == 0;
        while done < n {
            self.tick();
            done += 1;
            if self.last_panic != panics_before {
                return (done, Some(Stopped::Panic));
            }
            // What this tick introduced (a spawned script or collider asset) is requested now,
            // at the same tick boundary for every driver.
            self.prefetch();
            let pending = self.loading_total();
            if open && pending > 0 {
                return (done, Some(Stopped::Loading));
            }
            open = pending == 0;
            if done < n && crate::perf::now() > deadline {
                break;
            }
        }
        (done, None)
    }

    /// Real-time driver entry: accumulate `real_dt * timescale` and run 0..max fixed ticks,
    /// then the `Frame` stage. Returns ticks executed. No tick runs while a loading gate holds
    /// (prefetch + check before every tick, so a tick that starts a critical load ends the
    /// batch); the accumulated time is dropped then, as after a hitch, so frame pacing never
    /// decides how many ticks run without content. Nothing ticks while the simulation is held
    /// ([`SimControl::hold`](crate::SimControl::hold)): its owner steps it.
    pub fn update(&mut self, real_dt: f64) -> u32 {
        self.startup();
        let mut ticks = 0;
        if !self.control.paused && self.control.hold.is_none() {
            let dt = self.world.resource::<Time>().dt as f64;
            self.control.accumulator += real_dt.max(0.0) * self.control.timescale;
            while self.control.accumulator >= dt
                && ticks < self.control.max_ticks_per_update
                && !self.control.paused
                && self.control.hold.is_none()
            {
                self.prefetch();
                if self.loading_total() > 0 {
                    self.control.accumulator = 0.0;
                    break;
                }
                self.tick();
                self.control.accumulator -= dt;
                ticks += 1;
            }
            if ticks == self.control.max_ticks_per_update {
                // Drop the backlog instead of spiralling; the sim runs slower than real time.
                self.control.accumulator = self.control.accumulator.min(dt);
            }
        }
        self.run_stage(Stage::Frame);
        self.flush_deferred();
        ticks
    }

    /// Fraction of a tick accumulated but not yet simulated (for render interpolation).
    pub fn alpha(&self) -> f32 {
        let dt = self.world.resource::<Time>().dt as f64;
        if dt.is_nan() || dt <= 0.0 {
            return 0.0;
        }
        (self.control.accumulator / dt).clamp(0.0, 1.0) as f32
    }

    /// Binary snapshot of all simulation state.
    pub fn snapshot(&self) -> Result<Vec<u8>, crate::ReflectError> {
        self.world.to_postcard()
    }

    /// Replace simulation state with a snapshot, then run `PostRestore` systems and the
    /// prefetchers, so the loading gates cover whatever the restored state references before
    /// anything can tick it.
    /// A refused snapshot changes nothing. [`crate::World::restore_notes`] says what the restore
    /// had to do beyond a plain load.
    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), crate::ReflectError> {
        let w = self.world.decode_postcard(bytes)?;
        self.restore_decoded(w);
        Ok(())
    }

    /// [`App::restore`] for a world already decoded (and validated) by
    /// [`crate::World::decode_postcard`] or [`crate::World::decode_json`].
    pub fn restore_decoded(&mut self, w: crate::World) {
        self.world.adopt_state(w);
        self.clear_all_events(); // nothing from before the restore leaks into the restored state
        crate::log::set_tick(self.world.tick);
        self.control.accumulator = 0.0;
        self.run_stage(Stage::PostRestore);
        self.prefetch();
    }

    pub fn state_hash(&self) -> u64 {
        self.world.state_hash()
    }
    pub fn state_hash_hex(&self) -> String {
        hash_hex(self.state_hash())
    }

    /// Register a loading gate: `pending(app)` counts simulation-critical work in flight. While
    /// any gate reports `> 0`, `sim.step` / `sim.step_until` refuse to tick (BAD_STATE with a
    /// hint), [`App::update`] and engine drivers hold real-time ticks, and a batch
    /// ([`App::step_checked`]) ends at the tick that closed a gate, so results never depend on
    /// IO timing or on how ticks were batched. Re-registering a name replaces the previous gate.
    pub fn add_loading_gate(&mut self, name: &'static str, pending: fn(&App) -> usize) {
        self.control.gates.retain(|g| g.name != name);
        self.control.gates.push(crate::LoadingGate { name, pending });
    }

    /// Gates that currently hold the simulation, with their pending counts (registration order).
    pub fn loading(&self) -> Vec<(&'static str, usize)> {
        self.control.gates.iter().map(|g| (g.name, (g.pending)(self))).filter(|(_, n)| *n > 0).collect()
    }

    /// Total pending simulation-critical work over all gates (0 = ticks may run).
    pub fn loading_total(&self) -> usize {
        self.control.gates.iter().map(|g| (g.pending)(self)).sum()
    }

    /// Register a prefetcher (see [`crate::Prefetcher`]): `run(app)` requests the
    /// simulation-critical assets the current state references, so the loading gates see them.
    /// Re-registering a name replaces the previous one.
    pub fn add_prefetch(&mut self, name: &'static str, run: fn(&App)) {
        self.control.prefetchers.retain(|p| p.name != name);
        self.control.prefetchers.push(crate::Prefetcher { name, run });
    }

    /// Run every prefetcher (registration order). Called before API ticks (`sim.step`,
    /// `sim.step_until`), after every tick of [`App::step_checked`] / [`App::update`], after
    /// [`App::restore`] and by engine drivers before their gate check.
    pub fn prefetch(&self) {
        for p in self.control.prefetchers.clone() {
            (p.run)(self);
        }
    }

    /// Re-seed the deterministic RNG.
    pub fn seed(&mut self, seed: u64) {
        *self.world.resource_mut::<Rng>() = Rng::seeded(seed);
    }
}
