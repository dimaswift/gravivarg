//! What the UI needs from its host each frame: the viewport and the input events. gv_engine
//! turns platform events into these (every frame, also while the simulation is paused);
//! `ui.input` injects them for tests and agents.
use gv_core::JsonSchema;
use serde::{Deserialize, Serialize};

/// The viewport the UI is laid out in.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Host {
    /// Size in points (framebuffer pixels / `scale`).
    pub size: [f32; 2],
    /// Framebuffer pixels per point (2 on a retina display).
    pub scale: f32,
    /// Seconds since the last UI frame.
    pub dt: f32,
}
impl Default for Host {
    fn default() -> Self {
        Host { size: [1280.0, 720.0], scale: 1.0, dt: 1.0 / 60.0 }
    }
}

/// One input event for the UI. Positions are viewport points, top-left origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiInput {
    /// The pointer moved to `pos`.
    MouseMove { pos: [f32; 2] },
    /// The pointer left the viewport.
    MouseLeave,
    /// A mouse button changed: `button` is "left", "right" or "middle".
    MouseButton { button: MouseButton, down: bool },
    /// The wheel moved (+y = away from the user).
    Wheel { delta: [f32; 2] },
    /// A key changed; `key` is an engine key name ("a", "enter", "left_shift", ...).
    Key { key: String, down: bool },
    /// Typed text (after the keyboard layout).
    Text { text: String },
    /// The window gained or lost focus.
    Focus { focused: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// What the UI claimed in its last frame. While `mouse` is set, clicks and the wheel belong to
/// the UI and must not reach the game; `keyboard` likewise for keys and text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Capture {
    pub mouse: bool,
    pub keyboard: bool,
    /// A text field has the focus.
    pub text: bool,
}

/// Input events queued for one UI frame at most; more are dropped (a held key repeats, it does
/// not pile up).
pub const MAX_INPUT_EVENTS: usize = 1024;
