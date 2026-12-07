//! # gv_ui — UI as data, drawn with Dear ImGui
//!
//! Read `docs/systems/ui.md` first. In short:
//! - **Panels** ([`doc`]) are JSON documents (`ui.define`, or `/ui/*.ui.json` in any package):
//!   a tree of widget nodes whose properties are templates over the panel's **data sources**
//!   (read-only API calls), the UI **state** and the viewport (`ui`), with **actions** on
//!   events (call an API method, set or toggle UI state). Mistakes are reported with their
//!   place when the panel is defined.
//! - **Expressions** ([`expr`]): `"{sim.paused ? 'Resume' : 'Pause'}"`, never failing at run
//!   time (a missing value is null).
//! - **Views** ([`view`]): every frame the shown panels expand into a tree of views with stable
//!   ids; `ui.tree` returns it and `ui.act` acts on a view by id, so an agent drives the UI
//!   without pixels.
//! - **Themes** ([`theme`]): colours, sizes and role colours by name; `ui.theme` switches them.
//! - **Backends** ([`backend`]): [`imgui::ImguiBackend`] lays the views out and draws them into
//!   a neutral [`draw::UiDraw`] that gv_gfx renders over the scene. Without a backend
//!   (simulation-only engines) the tree is built on demand only.
//!
//! The UI is host state: never hashed, saved or rolled back. It changes the game only by
//! calling the API, like an agent.
pub mod api;
pub mod backend;
pub mod doc;
pub mod draw;
pub mod expr;
pub mod imgui;
pub mod input;
pub mod theme;
pub mod ui;
pub mod view;

pub use backend::{Backend, FrameIn, FrameOut, UiEvent};
pub use draw::{UiCmd, UiDraw, UiTexture, UiVertex};
pub use input::{Capture, Host, MouseButton, UiInput};
pub use ui::{Ui, capture, push_input, set_clipboard, set_host, take_clipboard};

use gv_core::{App, Plugin, Stage};

/// Which backend draws the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    /// Nothing is drawn; `ui.tree` and `ui.act` still work (simulation-only engines).
    None,
    /// Dear ImGui (windowed, web, headless screenshots).
    Imgui,
}

/// Runs the UI in the `Frame` stage after the other frame systems.
pub const ORDER: i32 = 800;

pub struct UiPlugin {
    pub backend: BackendKind,
}

impl Plugin for UiPlugin {
    fn name(&self) -> &'static str {
        "ui"
    }
    fn build(&self, app: &mut App) {
        let backend: Option<Box<dyn Backend>> = match self.backend {
            BackendKind::None => None,
            BackendKind::Imgui => match imgui::ImguiBackend::new() {
                Ok(b) => Some(Box::new(b)),
                Err(e) => {
                    log::error!(target: "ui", "the UI will not be drawn: {e}");
                    None
                }
            },
        };
        app.world.insert_runtime(Ui::new(backend));
        app.world.insert_runtime(UiDraw::default());
        api::register(app);
        app.add_system(Stage::Frame, "ui.frame", ORDER, ui::frame_system);
    }
}
