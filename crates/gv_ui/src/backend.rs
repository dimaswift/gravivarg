//! What draws the view tree. The UI layer (documents, expressions, views, actions, themes as
//! data) knows nothing about the widget library: a backend takes this frame's views, lays
//! them out and draws them, and says what the user did. `imgui::ImguiBackend` is the one the
//! engine ships; a test or another library implements the same trait.
use crate::{
    draw::UiDraw,
    input::{Capture, Host, UiInput},
    theme::Theme,
    view::View,
};
use serde_json::Value;

/// Something the user did to a view.
#[derive(Clone, Debug, PartialEq)]
pub struct UiEvent {
    /// The view's id.
    pub id: String,
    /// One of the view kind's events: click, double_click, change, commit, submit, close.
    pub event: &'static str,
    /// The new value for change / commit / submit; null otherwise.
    pub value: Value,
}

/// One frame's input to a backend.
pub struct FrameIn<'a> {
    pub frame: u64,
    pub host: Host,
    pub input: &'a [UiInput],
    pub theme: &'a Theme,
    /// Changes whenever the theme does (a backend applies a theme once per version).
    pub theme_version: u64,
    /// The system clipboard's text, when it changed since the last frame.
    pub clipboard: Option<&'a str>,
}

/// What a backend made of a frame.
#[derive(Default)]
pub struct FrameOut {
    pub events: Vec<UiEvent>,
    pub capture: Capture,
    /// Text the user copied (for the system clipboard).
    pub clipboard: Option<String>,
    pub draw: UiDraw,
    /// Things that went wrong inside the backend (they go to the log and `ui.list`).
    pub problems: Vec<String>,
}

pub trait Backend {
    fn name(&self) -> &'static str;
    /// Lay out and draw `views` (the roots of the shown panels, back to front), writing each
    /// view's `rect`.
    fn frame(&mut self, input: FrameIn<'_>, views: &mut [View]) -> FrameOut;
}
