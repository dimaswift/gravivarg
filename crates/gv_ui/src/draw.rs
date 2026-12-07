//! The neutral 2D draw list a UI frame becomes: what gv_gfx draws over the scene. No GPU or
//! ImGui types, so gv_gfx depends on this crate the way it depends on gv_render.
use std::sync::Arc;

/// Position in points (top-left origin), texture coordinate, colour as RGBA bytes in memory
/// order (straight alpha, sRGB as authored).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: u32,
}

/// One draw call: `index_count` indices from `first_index`, clipped to `clip`
/// (`[x0, y0, x1, y1]` in points), sampling `texture`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiCmd {
    pub clip: [f32; 4],
    pub texture: u64,
    pub first_index: u32,
    pub index_count: u32,
}

/// A texture the commands sample (the font atlas). The renderer uploads it when it first sees
/// `id`, uploads it again when `version` changes, and frees it once it is no longer listed.
#[derive(Clone, Debug)]
pub struct UiTexture {
    pub id: u64,
    pub version: u64,
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, rows top to bottom.
    pub rgba: Arc<[u8]>,
}

/// A frame of UI. Stored as a runtime resource by the `ui.frame` system; empty when nothing
/// is shown or no backend runs.
#[derive(Clone, Debug, Default)]
pub struct UiDraw {
    /// The UI frame it was made in.
    pub frame: u64,
    /// The viewport the UI was laid out for, in points.
    pub size: [f32; 2],
    /// Framebuffer pixels per point.
    pub scale: f32,
    pub vertices: Vec<UiVertex>,
    pub indices: Vec<u32>,
    pub cmds: Vec<UiCmd>,
    pub textures: Vec<UiTexture>,
}

impl UiDraw {
    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }
}
