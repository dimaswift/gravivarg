//! # gv_render — what to draw (no GPU code; testable everywhere, native and wasm)
//!
//! - Components ([`components`]): `render.Visual` (mesh asset + procedural material + z/scale/
//!   tint/layer), `render.Camera` (perspective/ortho, follow, zoom), `render.Light`
//!   (directional/point).
//! - Procedural materials ([`material`]): keys `"pm/<id>?k=v"` → [`material::MaterialParams`].
//! - Primitive meshes ([`prim`]): `builtin:/prim/<name>[?k=v]` (box, cylinder, sphere, tube,
//!   gear, plate, arrow, quad), registered at build / generated on first use.
//! - Extraction ([`extract`]) in the `Frame` stage → [`frame::RenderFrame`] runtime resource
//!   (camera, sorted instances + batches, lights, sprites, debug lines/text), interpolated
//!   between the last two ticks with `app.alpha()`.
//! - Unlit sprites ([`sprite`]): the [`Sprites`] runtime resource holds what feeders (a game's
//!   particles, markers) add for the coming frame; the extraction sorts them back to front.
//! - Runtime settings/debug toggles ([`settings`]), never simulation state.
//! - API ([`api`]): `render.camera|settings|debug|stats|screenshot|materials|prims|draw|pick|
//!   project`. `render.screenshot` is deferred: the token is queued in
//!   [`settings::ScreenshotQueue`] and gv_gfx completes it after rendering; without a renderer
//!   it fails immediately with a hint.
//!
//! Systems: PreTick `render.capture_prev` (order -1_000_000), Frame `render.extract` (order 0),
//! PostRestore `render.invalidate_prev`, Startup `render.prims`.
//!
//! CONTRACT: [`RenderPlugin`].
pub mod api;
pub mod color;
pub mod components;
pub mod demo;
pub mod extract;
pub mod frame;
pub mod material;
pub mod prim;
pub mod settings;
pub mod sprite;

pub use components::{Camera, Light, LightKind, Projection, Visual};
pub use frame::{Batch, CameraFrame, Instance, RenderFrame};
pub use material::{MaterialParams, MaterialTable};
pub use settings::{DebugToggles, OverlayLines, RenderSettings, RendererStatus, ScreenshotQueue, ScreenshotRequest};
pub use sprite::{Sprite, SpriteBlend, SpriteInstance, SpriteShape, Sprites};

use gv_core::{App, Stage, Transform2D};

#[derive(Default)]
pub struct RenderPlugin {}

impl gv_core::Plugin for RenderPlugin {
    fn name(&self) -> &'static str {
        "render"
    }
    fn build(&self, app: &mut App) {
        components::register(&mut app.world);
        if !app.world.has_runtime::<gv_assets::Assets>() {
            // Tests/tools without AssetsPlugin: an empty cache still serves primitives. If
            // AssetsPlugin is added later it replaces this; primitives are regenerated on demand.
            app.world.insert_runtime(gv_assets::Assets::new(Vec::new()));
        }
        if let Some(mut a) = app.world.runtime_mut::<gv_assets::Assets>() {
            prim::register_defaults(&mut a);
        }
        app.world.insert_runtime(RenderSettings::default());
        app.world.insert_runtime(DebugToggles::default());
        app.world.insert_runtime(RendererStatus::default());
        app.world.insert_runtime(ScreenshotQueue::default());
        app.world.insert_runtime(settings::DebugDraw::default());
        app.world.insert_runtime(Sprites::default());
        app.world.insert_runtime(MaterialTable::default());
        app.world.insert_runtime(extract::MeshResolver::default());
        app.world.insert_runtime(extract::PrevTransforms::default());
        app.world.insert_runtime(RenderFrame::default());

        app.add_system(Stage::Startup, "render.prims", 0, |app| {
            if let Some(mut a) = app.world.runtime_mut::<gv_assets::Assets>() {
                prim::register_defaults(&mut a);
            }
        });
        app.add_system(Stage::PreTick, "render.capture_prev", -1_000_000, |app| {
            let tick = app.world.tick;
            let tr = app.world.store::<Transform2D>();
            if let Some(mut prev) = app.world.runtime_mut::<extract::PrevTransforms>() {
                prev.capture(tick, tr.iter());
            }
        });
        app.add_system(Stage::PostRestore, "render.invalidate_prev", 0, |app| {
            if let Some(mut prev) = app.world.runtime_mut::<extract::PrevTransforms>() {
                prev.invalidate();
            }
        });
        app.add_system(Stage::Frame, "render.extract", 0, |app| {
            let n = app.world.runtime::<RenderFrame>().map_or(0, |f| f.frame) + 1;
            // the frame boundary of the sprites: what nobody fed again since the last frame
            // is stale, and what this frame draws is not drawn again
            if let Some(mut s) = app.world.runtime_mut::<Sprites>() {
                s.begin_frame();
            }
            let mut frame = extract::extract(app);
            frame.frame = n;
            if let Some(mut s) = app.world.runtime_mut::<Sprites>() {
                let fed_dropped: usize = s.feeders().iter().map(|f| f.dropped).sum();
                s.end_frame(frame.stats.sprites.dropped.saturating_sub(fed_dropped));
            }
            app.perf.gauge("render.instances", frame.stats.instances as f64);
            app.perf.gauge("render.batches", frame.stats.batches as f64);
            app.perf.gauge("render.triangles", frame.stats.triangles as f64);
            app.perf.gauge("render.sprites", frame.stats.sprites.drawn as f64);
            app.perf.record_span("render.extract", frame.stats.extract_ms / 1000.0);
            app.world.insert_runtime(frame);
            let tick = app.world.tick;
            if let Some(mut dd) = app.world.runtime_mut::<settings::DebugDraw>() {
                dd.expire(gv_core::perf::now(), tick);
            }
        });
        api::register(app);
    }
}

/// Mark a GPU renderer as attached (gv_gfx calls this; tests can too). Enables
/// `render.screenshot`.
pub fn set_renderer_active(app: &mut App, backend: &str) {
    let mut s = app.world.runtime_or_default::<RendererStatus>();
    s.active = true;
    s.backend = backend.to_string();
}

/// Take all pending screenshot requests (gv_gfx fulfils them after rendering).
pub fn take_screenshot_requests(app: &mut App) -> Vec<ScreenshotRequest> {
    app.world.runtime_mut::<ScreenshotQueue>().map(|mut q| std::mem::take(&mut q.pending)).unwrap_or_default()
}
