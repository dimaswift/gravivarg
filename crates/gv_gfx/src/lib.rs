//! # gv_gfx — sokol_gfx renderer
//!
//! **Status: stub** (clears the screen). To implement (docs/ARCHITECTURE.md §9, spikes:
//! sokol-rust-build, headless-render-readback):
//! - Shaders in `shaders/*.glsl` compiled by build.rs with the pinned `tools/bin/sokol-shdc`
//!   (`-l metal_macos:glsl300es:wgsl -f sokol_rust`). WebGL2 limits: no compute/storage
//!   buffers/base_instance; per-instance vertex buffers.
//! - Mesh upload cache keyed by (AssetId, generation); instanced draws; procedural material
//!   shader; directional shadow map; debug lines/text overlay.
//! - Offscreen render + CPU readback: Metal (`sg::mtl_*` + blit to shared buffer after commit),
//!   WebGL2 (`sg::gl_query_image_info` + own read FBO + glReadPixels + `sg::reset_state_cache`).
//! - `render.screenshot {width?, height?}` deferred API method → PNG (base64) completed via
//!   `app.api.complete` after the next rendered frame.
//! - [`headless::setup`]: sokol_gfx on a bare Metal device (no window) for tests/CI/agents.
//!
//! ## CONTRACT (gv_engine / gv_platform call exactly this)
//! - `sg::setup` is done by the caller (windowed: gv_platform in the sokol_app init callback;
//!   headless: [`headless::setup`]). Then [`Gfx::new`].
//! - Per frame: [`Gfx::render_to_swapchain`] (windowed) — it begins/ends passes AND calls
//!   `sg::commit()`. Or [`Gfx::render_offscreen`] (headless) — returns the RGBA8 image.
use gv_core::App;
use sokol::gfx as sg;

pub use gv_render;

#[derive(Clone, Debug)]
pub struct GfxDesc {
    pub sample_count: i32,
    pub clear_color: [f32; 4],
}
impl Default for GfxDesc {
    fn default() -> Self {
        GfxDesc { sample_count: 1, clear_color: [0.08, 0.09, 0.11, 1.0] }
    }
}

/// RGBA8, top-left origin, tightly packed (`rgba.len() == width * height * 4`).
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct Gfx {
    desc: GfxDesc,
}

impl Gfx {
    pub fn new(desc: &GfxDesc) -> Self {
        Gfx { desc: desc.clone() }
    }
    /// Render the current frame to the window and commit. Call once per sokol_app frame.
    pub fn render_to_swapchain(&mut self, _app: &mut App, swapchain: sg::Swapchain) {
        let c = self.desc.clear_color;
        let mut action = sg::PassAction::new();
        action.colors[0] = sg::ColorAttachmentAction {
            load_action: sg::LoadAction::Clear,
            clear_value: sg::Color { r: c[0], g: c[1], b: c[2], a: c[3] },
            ..Default::default()
        };
        sg::begin_pass(&sg::Pass { action, swapchain, ..Default::default() });
        sg::end_pass();
        sg::commit();
    }
    /// Render the current frame offscreen and read it back. STUB: unsupported.
    pub fn render_offscreen(&mut self, _app: &mut App, _width: u32, _height: u32) -> Result<Image, String> {
        Err("gv_gfx: offscreen rendering not implemented yet".into())
    }
    pub fn shutdown(&mut self) {}
}

pub mod headless {
    /// Set up sokol_gfx without a window (macOS: bare Metal device). STUB: unsupported.
    pub fn setup() -> Result<(), String> {
        Err("gv_gfx::headless::setup not implemented yet".into())
    }
    pub fn shutdown() {}
}
