//! # gv_render — what to draw (no GPU code; testable everywhere)
//!
//! **Status: stub.** To implement (docs/ARCHITECTURE.md §9, spike: headless-render-readback):
//! - Components: `render.Visual {mesh, material, scale, z, layer, tint, visible}`,
//!   `render.Camera` (ortho/perspective, follow target, zoom), `render.Light` (directional/point).
//! - Procedural materials: `"pm/<id>?k=v"` keys → material params (base color, metal, roughness,
//!   noise type/scale for brushed/cast/painted/rubber...). Textures are generated in shaders
//!   (triplanar, object space), so meshes need no UVs.
//! - Extraction (Frame stage): build a `RenderFrame` runtime resource (camera matrices, instance
//!   list sorted by mesh/material, lights, debug lines/text) with interpolation between the last
//!   two ticks (`app.alpha()`). gv_gfx consumes it; tests can inspect it without a GPU.
//! - API: render.camera {set/get}, render.stats, render.debug {physics shapes, aabbs, names}.
//!   (`render.screenshot` is registered by gv_gfx, which owns the GPU.)
//!
//! CONTRACT: [`RenderPlugin`].
#[derive(Default)]
pub struct RenderPlugin {}
impl gv_core::Plugin for RenderPlugin {
    fn name(&self) -> &'static str {
        "render"
    }
    fn build(&self, _app: &mut gv_core::App) {
        log::debug!(target: "render", "RenderPlugin: stub (not implemented yet)");
    }
}
