//! Engine-wide logging: a `log` facade backend that keeps the last N records in a ring buffer so
//! agents can read them (`log.tail`) with a cursor, and echoes to stderr (native) / the browser
//! console (emscripten maps stderr to `console.error`).
//!
//! - Every record carries the simulation tick it was emitted in.
//! - Panics are recorded too (with location) before unwinding/aborting.
//! - Thread-safe: audio and IO threads may log.
//!
//! Echo level comes from `GV_LOG` (`error|warn|info|debug|trace`, default `info`); the ring always
//! keeps `debug` and above so agents can look closer after the fact without a restart.
use serde::Serialize;
use std::{
    cell::Cell,
    collections::VecDeque,
    sync::{
        Mutex, MutexGuard, Once,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
};

/// Records kept in memory.
pub const RING_CAPACITY: usize = 4096;

#[derive(Serialize, Clone, Debug)]
pub struct Record {
    /// Monotonic sequence number; pass the last one you saw as `after` to get only newer records.
    pub seq: u64,
    pub tick: u64,
    pub level: &'static str,
    pub target: String,
    pub msg: String,
}

struct Ring {
    buf: VecDeque<Record>,
    next_seq: u64,
}

static RING: Mutex<Ring> = Mutex::new(Ring { buf: VecDeque::new(), next_seq: 1 });
static TICK: AtomicU64 = AtomicU64::new(0);
/// 0 = off, 1 = error .. 5 = trace
static ECHO: AtomicU8 = AtomicU8::new(3);
static INIT: Once = Once::new();

thread_local! {
    /// This thread holds [`RING`] (see [`ring`]). A panic raised meanwhile must not lock it again
    /// from the panic hook: `Mutex` is not reentrant, so that would deadlock the thread (and,
    /// through std's panic-hook lock, every later panic in the process).
    static HOLDING_RING: Cell<bool> = const { Cell::new(false) };
}

/// The locked ring; [`HOLDING_RING`] stays set until the guard drops (also while unwinding).
struct RingGuard(MutexGuard<'static, Ring>);
impl Drop for RingGuard {
    fn drop(&mut self) {
        HOLDING_RING.with(|h| h.set(false));
    }
}
impl std::ops::Deref for RingGuard {
    type Target = Ring;
    fn deref(&self) -> &Ring {
        &self.0
    }
}
impl std::ops::DerefMut for RingGuard {
    fn deref_mut(&mut self) -> &mut Ring {
        &mut self.0
    }
}
fn ring() -> RingGuard {
    let g = RING.lock().unwrap_or_else(|p| p.into_inner());
    HOLDING_RING.with(|h| h.set(true));
    RingGuard(g)
}

struct Logger;
static LOGGER: Logger = Logger;

fn level_num(l: log::Level) -> u8 {
    match l {
        log::Level::Error => 1,
        log::Level::Warn => 2,
        log::Level::Info => 3,
        log::Level::Debug => 4,
        log::Level::Trace => 5,
    }
}
fn level_str(l: log::Level) -> &'static str {
    match l {
        log::Level::Error => "error",
        log::Level::Warn => "warn",
        log::Level::Info => "info",
        log::Level::Debug => "debug",
        log::Level::Trace => "trace",
    }
}
/// Parse `error|warn|info|debug|trace` (as used by `log.tail {level}` and `GV_LOG`).
pub fn parse_level(s: &str) -> Option<log::Level> {
    Some(match s.to_ascii_lowercase().as_str() {
        "error" => log::Level::Error,
        "warn" | "warning" => log::Level::Warn,
        "info" => log::Level::Info,
        "debug" => log::Level::Debug,
        "trace" => log::Level::Trace,
        _ => return None,
    })
}

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Debug || level_num(m.level()) <= ECHO.load(Ordering::Relaxed)
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let msg = r.args().to_string();
        let tick = TICK.load(Ordering::Relaxed);
        if level_num(r.level()) <= ECHO.load(Ordering::Relaxed) {
            eprintln!("[{tick:>6}] {:<5} {}: {msg}", level_str(r.level()), r.target());
        }
        push(level_str(r.level()), r.target(), msg, tick);
    }
    fn flush(&self) {}
}

fn push(level: &'static str, target: &str, msg: String, tick: u64) {
    if HOLDING_RING.with(Cell::get) {
        // Logging (or panicking) while this thread holds the ring: echo to stderr only.
        eprintln!("[{tick:>6}] {level:<5} {target}: {msg} (not kept for log.tail: the log ring was busy)");
        return;
    }
    let mut ring = ring();
    let seq = ring.next_seq;
    ring.next_seq += 1;
    if ring.buf.len() == RING_CAPACITY {
        ring.buf.pop_front();
    }
    ring.buf.push_back(Record { seq, tick, level, target: target.to_string(), msg });
}

/// Install the logger and panic hook. Idempotent; `App::new` calls it.
/// If another logger was installed first, records still reach it but not the ring.
pub fn init() {
    INIT.call_once(|| {
        if let Some(l) = std::env::var("GV_LOG").ok().as_deref().and_then(parse_level) {
            ECHO.store(level_num(l), Ordering::Relaxed);
        }
        if log::set_logger(&LOGGER).is_ok() {
            log::set_max_level(log::LevelFilter::Trace);
        }
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let loc = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
            let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "non-string panic".into()
            };
            push("error", "panic", format!("panic at {loc}: {msg}"), TICK.load(Ordering::Relaxed));
            prev(info);
        }));
    });
}

/// Set stderr echo level (`None` = silent). The ring buffer is unaffected.
pub fn set_echo(level: Option<log::Level>) {
    ECHO.store(level.map_or(0, level_num), Ordering::Relaxed);
}

pub(crate) fn set_tick(t: u64) {
    TICK.store(t, Ordering::Relaxed);
}

#[derive(Serialize, Debug)]
pub struct Tail {
    pub records: Vec<Record>,
    /// Pass as `after` next time.
    pub cursor: u64,
    /// Records newer than `after` that were already evicted from the ring.
    pub dropped: u64,
}

/// Records with `seq > after`, at or above `min_level`, whose target starts with `target`.
/// Without `after`, returns the *last* `limit` matching records.
pub fn tail(after: Option<u64>, limit: usize, min_level: log::Level, target: Option<&str>) -> Tail {
    let ring = ring();
    let cursor = ring.next_seq - 1;
    let oldest = ring.buf.front().map_or(ring.next_seq, |r| r.seq);
    // Records in (after, oldest) were evicted. `after` is agent input: no overflowing arithmetic.
    let dropped = after.map_or(0, |a| oldest.saturating_sub(a.saturating_add(1)));
    let keep = |r: &&Record| {
        after.is_none_or(|a| r.seq > a)
            && parse_level(r.level).is_some_and(|l| l <= min_level)
            && target.is_none_or(|t| r.target.starts_with(t))
    };
    let records: Vec<Record> = match after {
        Some(_) => ring.buf.iter().filter(keep).take(limit).cloned().collect(),
        None => {
            let mut v: Vec<Record> = ring.buf.iter().rev().filter(keep).take(limit).cloned().collect();
            v.reverse();
            v
        }
    };
    // When paging forward and the page was cut by `limit`, the cursor is the last returned seq.
    let cursor = match (after, records.last()) {
        (Some(_), Some(last)) if records.len() == limit => last.seq,
        _ => cursor,
    };
    Tail { records, cursor, dropped }
}

/// Count of error records with `seq > after` (cheap health check for tests/CI).
pub fn errors_since(after: u64) -> usize {
    let ring = ring();
    ring.buf.iter().filter(|r| r.seq > after && r.level == "error").count()
}

/// Current cursor (seq of the newest record).
pub fn cursor() -> u64 {
    ring().next_seq - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// core-2: a panic raised while this thread holds the ring must not deadlock in the panic
    /// hook (which used to lock the ring again through `push`).
    #[test]
    fn panic_while_holding_the_ring_does_not_deadlock() {
        init();
        let r = std::panic::catch_unwind(|| {
            let _g = ring();
            panic!("boom while holding the log ring");
        });
        assert!(r.is_err());
        assert!(!HOLDING_RING.with(Cell::get), "the guard clears the flag while unwinding");
        log::error!(target: "test.ring", "after the panic");
        assert!(tail(None, 10, log::Level::Error, Some("test.ring")).records.iter().any(|r| r.msg == "after the panic"));
    }

    #[test]
    fn tail_after_u64_max_is_empty_not_an_overflow() {
        init();
        let t = tail(Some(u64::MAX), usize::MAX, log::Level::Trace, None);
        assert!(t.records.is_empty());
        assert_eq!(t.dropped, 0);
    }
}
