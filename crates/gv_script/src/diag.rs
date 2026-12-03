//! Script diagnostics (runtime resource, never serialized or hashed): recent errors, per-hook
//! timings, loaded chunks. Kept outside the VM so `script.errors/list/stats` also work from
//! inside a running hook (`gv.call`), when the VM is checked out of the world.
use crate::math::FloatParity;
use gv_core::Entity;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};

/// Errors kept for `script.errors`.
pub const ERROR_RING: usize = 256;
/// Entities listed in one compile/load error record (`ScriptError::entities`).
pub const MAX_ATTRIBUTED: usize = 32;

/// What went wrong.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The source does not compile.
    Syntax,
    /// A Lua error was raised (including errors from gv.* calls).
    Runtime,
    /// The hook used more than its interrupt budget and was killed.
    Budget,
    /// The VM hit its memory limit. A fault: the simulation pauses (heap sizes are
    /// platform-dependent, so this must not change script state).
    Memory,
    /// The script asset could not be loaded (missing file, bad path).
    Load,
    /// `self.vars` could not be converted back to JSON.
    Vars,
    /// The call ran past the wall-clock watchdog. A fault like `Memory`.
    Timeout,
}

/// One recorded script error.
#[derive(Serialize, Clone, Debug)]
pub struct ScriptError {
    /// Monotonic id; pass the last one you saw as `after` to `script.errors`.
    pub seq: u64,
    pub tick: u64,
    pub kind: ErrorKind,
    /// Script asset path ("eval" for script.eval).
    pub src: String,
    /// Entity whose script failed (null for mods, eval without entity, compile errors).
    pub entity: Option<Entity>,
    /// Compile/load errors: the entities running this source, which are disabled with this error
    /// (first [`MAX_ATTRIBUTED`]; the hint gives the total). `script.errors {entity}` matches them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<Entity>,
    /// Package of a failing mod script.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// Hook that failed: on_tick, on_spawn, on_<signal>, on_load, chunk (top-level code), eval.
    pub hook: String,
    /// First line: `<src>:<line>: <message>`.
    pub message: String,
    /// Trimmed Lua stack (script frames only), innermost first.
    pub traceback: Vec<String>,
    /// What to do about it.
    pub hint: String,
}

/// Timing of one (src, hook) pair. Wall-clock: diagnostics only, never fed to the simulation.
#[derive(Serialize, Clone, Debug, Default)]
pub struct HookStat {
    pub calls: u64,
    pub total_ms: f64,
    pub max_us: f64,
}
impl HookStat {
    pub fn record(&mut self, secs: f64) {
        self.calls += 1;
        self.total_ms += secs * 1e3;
        self.max_us = self.max_us.max(secs * 1e6);
    }
}

/// Compile status of one script source.
#[derive(Serialize, Clone, Debug)]
pub struct ChunkInfo {
    pub src: String,
    /// Asset generation the chunk was compiled from (bumps on hot reload).
    pub generation: u64,
    /// "ok" | "error" | "pending"
    pub status: &'static str,
    /// Hooks the script defines.
    pub hooks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Default)]
pub struct ScriptDiag {
    pub errors: VecDeque<ScriptError>,
    pub next_seq: u64,
    pub total_errors: u64,
    pub kills: u64,
    /// src → hook → timing.
    pub hooks: BTreeMap<String, BTreeMap<String, HookStat>>,
    pub chunks: BTreeMap<String, ChunkInfo>,
    pub mod_chunks: BTreeMap<String, ChunkInfo>,
    pub used_memory: usize,
    pub memory_limit: usize,
    pub float_parity: Option<FloatParity>,
    /// Sources already warned about (pending during a tick) so the log is not spammed.
    pub warned_pending: std::collections::BTreeSet<String>,
    /// Signals not queued or not delivered because a cascade exceeded `max_signal_rounds` or
    /// `ScriptPlugin::max_signals_per_tick`.
    pub dropped_signals: u64,
    /// Tick of the last "too many signals" warning (one per tick).
    pub dropped_warn_tick: Option<u64>,
}

impl ScriptDiag {
    pub fn push(&mut self, mut e: ScriptError) {
        self.next_seq += 1;
        e.seq = self.next_seq;
        self.total_errors += 1;
        if matches!(e.kind, ErrorKind::Budget | ErrorKind::Timeout) {
            self.kills += 1;
        }
        let who = match (&e.entity, &e.package) {
            (Some(ent), _) => format!(" entity {ent}"),
            (None, Some(p)) => format!(" mod {p}"),
            _ => String::new(),
        };
        log::error!(target: "script", "{}{who} {} ({:?}): {}{}", e.src, e.hook, e.kind, e.message,
            if e.traceback.is_empty() { String::new() } else { format!("\n  {}", e.traceback.join("\n  ")) });
        if self.errors.len() == ERROR_RING {
            self.errors.pop_front();
        }
        self.errors.push_back(e);
    }
    pub fn record_hook(&mut self, src: &str, hook: &str, secs: f64) {
        // No key allocation on the hot path once the entry exists.
        if !self.hooks.contains_key(src) {
            self.hooks.insert(src.to_string(), BTreeMap::new());
        }
        let per_src = self.hooks.get_mut(src).expect("inserted above");
        match per_src.get_mut(hook) {
            Some(s) => s.record(secs),
            None => {
                let mut s = HookStat::default();
                s.record(secs);
                per_src.insert(hook.to_string(), s);
            }
        }
    }
}
