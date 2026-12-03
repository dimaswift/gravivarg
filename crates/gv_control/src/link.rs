//! Transport abstraction. A link moves whole text messages between the engine main thread and
//! the bridge; it never touches the App.
//!
//! Every successful (re)connection gets a new **generation** number. Inbound messages are tagged
//! with the generation they arrived on and outbound messages with the generation they answer,
//! so nothing leaks across a reconnect: replies to the old bridge are dropped, requests from the
//! old connection are not executed, and the hello is always the first frame of a connection.
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkState {
    pub connected: bool,
    /// Increments on every successful (re)connect; 0 = never connected.
    pub generation: u64,
    /// The process that launched us and owned the bridge is gone (`GV_CONTROL_PARENT_PID`);
    /// the driver should quit instead of retrying forever.
    pub orphaned: bool,
}

/// An inbound message and the connection generation it arrived on.
pub type Inbound = (u64, String);

pub trait Link {
    fn state(&self) -> LinkState;
    /// Next queued inbound message, without blocking.
    fn try_recv(&mut self) -> Option<Inbound>;
    /// Block up to `timeout` for the next inbound message. Transports that cannot block
    /// (emscripten) return `try_recv()` immediately.
    fn wait(&mut self, timeout: Duration) -> Option<Inbound> {
        let _ = timeout;
        self.try_recv()
    }
    /// Queue a message for the connection with this generation (dropped if it is gone).
    fn send(&mut self, generation: u64, msg: String);
    /// Inbound messages received by the transport but not yet taken by the hub.
    fn queued(&self) -> usize;
    /// Human-readable target (token redacted), e.g. `ws://127.0.0.1:47800/engine?token=***`.
    fn target(&self) -> String;
    /// Flush queued outbound messages (bounded by `timeout`) and close the connection.
    fn shutdown(&mut self, timeout: Duration) {
        let _ = timeout;
    }
}
