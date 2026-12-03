//! In-memory link: a scripted "bridge" for tests (no sockets, works natively and under node).
//!
//! ```ignore
//! let (link, peer) = gv_control::mem::pair();
//! let mut hub = Hub::with_link(ControlConfig::default(), HubOptions::default(), Box::new(link));
//! peer.connect();
//! hub.pump(&mut app);                       // sends engine.hello
//! peer.request(1, "sim.step", json!({"ticks": 10}));
//! hub.pump(&mut app);
//! let replies = peer.take();                // [hello, {"id":1,"result":...}]
//! ```
use crate::link::{Inbound, Link, LinkState};
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
};

#[derive(Default)]
struct Shared {
    connected: bool,
    generation: u64,
    to_engine: VecDeque<Inbound>,
    from_engine: Vec<String>,
}

/// Engine side (give it to [`crate::Hub::with_link`]).
pub struct MemLink(Arc<Mutex<Shared>>);
/// Bridge side (the test drives this).
#[derive(Clone)]
pub struct MemPeer(Arc<Mutex<Shared>>);

pub fn pair() -> (MemLink, MemPeer) {
    let s = Arc::new(Mutex::new(Shared::default()));
    (MemLink(s.clone()), MemPeer(s))
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl MemPeer {
    /// Simulate a (re)connection: new generation, pending inbound from the old one is kept
    /// (the hub must ignore it).
    pub fn connect(&self) {
        let mut s = lock(&self.0);
        s.generation += 1;
        s.connected = true;
    }
    pub fn disconnect(&self) {
        lock(&self.0).connected = false;
    }
    /// Send a raw message to the engine on the current connection.
    pub fn send(&self, msg: impl Into<String>) {
        let mut s = lock(&self.0);
        let g = s.generation;
        s.to_engine.push_back((g, msg.into()));
    }
    pub fn request(&self, id: impl Into<Value>, method: &str, params: Value) {
        self.send(crate::protocol::request(id, method, params));
    }
    /// Messages the engine sent (raw), draining them.
    pub fn take_raw(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.0).from_engine)
    }
    /// Messages the engine sent, parsed as JSON, draining them.
    pub fn take(&self) -> Vec<Value> {
        self.take_raw().iter().map(|m| serde_json::from_str(m).expect("engine sent invalid JSON")).collect()
    }
}

impl Link for MemLink {
    fn state(&self) -> LinkState {
        let s = lock(&self.0);
        LinkState { connected: s.connected, generation: s.generation, orphaned: false }
    }
    fn try_recv(&mut self) -> Option<Inbound> {
        lock(&self.0).to_engine.pop_front()
    }
    fn send(&mut self, generation: u64, msg: String) {
        let mut s = lock(&self.0);
        if s.connected && s.generation == generation {
            s.from_engine.push(msg);
        }
    }
    fn queued(&self) -> usize {
        lock(&self.0).to_engine.len()
    }
    fn target(&self) -> String {
        "mem://test".into()
    }
}
