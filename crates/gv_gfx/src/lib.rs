//! # gv_gfx — sokol_gfx renderer (Metal native, WebGL2 web)
//!
//! Draws the [`gv_render::RenderFrame`] that `gv_render` extracts every frame:
//! - shaders in `shaders/scene.glsl`, compiled by build.rs with the pinned
//!   `tools/bin/sokol-shdc` (`-l metal_macos:glsl300es:wgsl -f sokol_rust`);
//! - GPU mesh cache keyed by `(AssetId, generation)` (u32 indices, evicted when unused);
//! - one instanced draw per (mesh, submesh, material) batch; per-instance data in a
//!   `write_transient` vertex buffer bound with an offset per batch (WebGL2 has no
//!   base_instance);
//! - procedural PBR material shader (GGX + analytic studio environment, solid object-space
//!   noise patterns: brushed, cast, painted+wear, wood, rubber, glass, checker), derivative
//!   bump mapping, directional shadow map with 3x3 hardware PCF, lit backdrop with grid,
//!   Khronos-neutral tone mapping + sRGB encode, MSAA (window: swapchain; offscreen:
//!   `RenderSettings.msaa`);
//! - unlit sprites (dot, puff, spark; alpha blended or additive): one instanced pipeline, the
//!   quad's corners from the vertex index, the shape computed in the fragment shader, one draw
//!   of the frame's sorted list after the translucent batches;
//! - debug lines and sokol_debugtext labels/stats overlay;
//! - offscreen render + CPU readback (Metal blit / WebGL2 glReadPixels) → [`Image`] / PNG,
//!   which also fulfils the deferred `render.screenshot` API method.
//!
//! ## CONTRACT (gv_engine / gv_platform call exactly this)
//! - `sg::setup` is done by the caller (windowed: gv_platform in the sokol_app init callback;
//!   headless: [`headless::setup`]). Then [`Gfx::new`].
//! - Per frame: [`Gfx::render_to_swapchain`] (windowed) — it begins/ends passes AND calls
//!   `sg::commit()`. Or [`Gfx::render_offscreen`] (headless) — returns the RGBA8 image.
//!   Both mark the renderer active (enables `render.screenshot`) and complete pending
//!   screenshot requests after the frame.
//! - [`Gfx::shutdown`] before `sg::shutdown` / [`headless::shutdown`].
pub mod image;
mod readback;
pub mod renderer;
mod shaders;

pub use gv_render;
pub use image::ImageDiff;

use gv_core::{ApiError, App};
use gv_render::{RenderFrame, RendererStatus, ScreenshotRequest, api::ScreenshotReply, settings::MAX_INLINE_SCREENSHOT_BYTES};
use renderer::{DrawStats, Offscreen, Renderer, Target};
use sokol::gfx as sg;

#[derive(Clone, Debug)]
pub struct GfxDesc {
    /// MSAA sample count the platform configured for the window swapchain (informational:
    /// the `sg::Swapchain` passed each frame is authoritative; offscreen renders use
    /// `RenderSettings.msaa`).
    pub sample_count: i32,
    /// Clear colour (sRGB) used when no `RenderFrame` exists (RenderPlugin missing) or sokol
    /// could not be initialised.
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

/// Default screenshot size when neither the request nor a previous render gives one.
pub const DEFAULT_SHOT_SIZE: (u32, u32) = (1280, 720);
/// Largest offscreen/screenshot edge.
pub const MAX_TARGET_SIZE: u32 = 8192;
/// Screenshot render targets larger than this (pixels) are released right after the frame's
/// screenshots instead of being kept for the next one (an 8192² target with 4x MSAA holds
/// ~2.25 GiB of GPU memory).
pub const KEEP_SHOT_TARGET_PIXELS: u64 = 1920 * 1080;
/// Screenshot pixels rendered, read back and encoded in one frame: the first queued request is
/// always served, more only while the total stays within this; the rest wait for the next frame
/// (bounds the memory peak, which matters on the 2 GB wasm heap).
pub const MAX_SHOT_PIXELS_PER_FRAME: u64 = 4096 * 4096;

const CONTEXT_LOST: &str = "GPU context lost";

pub struct Gfx {
    desc: GfxDesc,
    r: Option<Renderer>,
    error: Option<String>,
    /// Target of the per-frame offscreen render (headless), kept between frames.
    target: Option<Offscreen>,
    /// Target of screenshots whose size differs from `target` (released when large).
    shot_target: Option<Offscreen>,
    frames: u64,
    /// The GPU context was lost at the last check (WebGL context loss).
    lost: bool,
    /// Test hook replacing the platform's context-lost state.
    lost_override: Option<bool>,
}

impl Gfx {
    /// Create the renderer. Requires a set-up sokol_gfx; if it is not, every render call
    /// reports the reason instead of drawing (never panics).
    pub fn new(desc: &GfxDesc) -> Self {
        let (r, error) = match Renderer::new() {
            Ok(r) => (Some(r), None),
            Err(e) => {
                log::error!("gv_gfx: {e}");
                (None, Some(e))
            }
        };
        Gfx { desc: desc.clone(), r, error, target: None, shot_target: None, frames: 0, lost: false, lost_override: None }
    }

    /// The GPU context is lost (WebGL): nothing is drawn, screenshots fail with a specific error,
    /// and the renderer rebuilds all GPU resources when the browser restores the context.
    pub fn context_lost(&self) -> bool {
        self.lost
    }

    /// Test hook: `Some(true)` behaves as if the GPU context were lost, `Some(false)` as if it
    /// were back (the next render call rebuilds the renderer), `None` follows the platform.
    pub fn set_context_lost_override(&mut self, lost: Option<bool>) {
        self.lost_override = lost;
    }

    /// Poll the context state; on a loss update `RendererStatus`, on a restore rebuild sokol_gfx
    /// and the renderer. True while lost.
    fn check_context(&mut self, app: &mut App) -> bool {
        let lost = self.lost_override.unwrap_or_else(platform_context_lost);
        if lost != self.lost {
            self.lost = lost;
            {
                let mut s = app.world.runtime_or_default::<RendererStatus>();
                s.context_lost = lost;
                if lost {
                    s.context_losses += 1;
                    s.error = Some(CONTEXT_LOST.into());
                }
            }
            if lost {
                log::warn!("gv_gfx: the GPU context was lost; not rendering until it is restored");
            } else {
                self.recover(app);
            }
        }
        self.lost
    }

    /// After a context restore every sokol object is dead: shut sokol_gfx down, set it up again
    /// with the same desc and recreate the renderer (meshes are re-uploaded on use).
    fn recover(&mut self, app: &mut App) {
        let (target, shot) = (self.target.take(), self.shot_target.take());
        let had_renderer = self.r.is_some();
        readback::with_pool(|| {
            if let Some(mut r) = self.r.take()
                && sg::isvalid()
            {
                for t in [target, shot].into_iter().flatten() {
                    r.destroy_offscreen(t);
                }
                r.destroy();
            }
            if had_renderer && sg::isvalid() {
                let desc = sg::query_desc();
                sg::shutdown();
                sg::setup(&desc);
            }
        });
        let mut s = app.world.runtime_or_default::<RendererStatus>();
        match Renderer::new() {
            Ok(r) => {
                log::info!("gv_gfx: GPU context restored; renderer rebuilt");
                s.active = true;
                s.backend = r.backend_name().to_string();
                s.error = None;
                self.r = Some(r);
                self.error = None;
            }
            Err(e) => {
                let msg = format!("renderer rebuild after a GPU context loss failed: {e}");
                log::error!("gv_gfx: {msg}");
                s.active = false;
                s.error = Some(msg.clone());
                self.error = Some(msg);
            }
        }
    }

    /// True when sokol is up and the shaders compiled.
    pub fn is_ready(&self) -> bool {
        self.r.is_some()
    }

    /// "metal", "webgl2", ... ("none" when not ready).
    pub fn backend(&self) -> &'static str {
        self.r.as_ref().map_or("none", |r| r.backend_name())
    }

    /// Why the renderer is unavailable, if it is.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Mark the renderer active in `RendererStatus` (enables `render.screenshot`). Called by
    /// the render functions; call it early (after creating the Gfx) so screenshot requests
    /// arriving before the first frame are queued instead of rejected.
    pub fn attach(&mut self, app: &mut App) {
        if let Some(r) = &self.r {
            gv_render::set_renderer_active(app, r.backend_name());
        }
    }

    /// Render the current frame to the window and commit. Call once per sokol_app frame.
    pub fn render_to_swapchain(&mut self, app: &mut App, swapchain: sg::Swapchain) {
        if self.check_context(app) {
            // nothing can be drawn into a lost context; fail queued screenshots with the reason
            self.fulfil_screenshots(app);
            return;
        }
        let Some(r) = self.r.as_mut() else {
            let c = self.desc.clear_color;
            let mut pass = sg::Pass { swapchain, ..Default::default() };
            pass.action.colors[0] = sg::ColorAttachmentAction {
                load_action: sg::LoadAction::Clear,
                clear_value: sg::Color { r: c[0], g: c[1], b: c[2], a: c[3] },
                ..Default::default()
            };
            sg::begin_pass(&pass);
            sg::end_pass();
            sg::commit();
            return;
        };
        gv_render::set_renderer_active(app, r.backend_name());
        ensure_frame(app);
        let t0 = gv_core::perf::now();
        let stats = {
            let frame = app.world.runtime::<RenderFrame>();
            let empty = RenderFrame::default();
            let f = frame.as_deref().unwrap_or(&empty);
            let overlay = overlay_lines(app, f, r, swapchain.width, swapchain.height);
            let ui = app.world.runtime::<gv_ui::UiDraw>();
            readback::with_pool(|| r.draw(f, ui.as_deref(), Target::Swapchain(swapchain), &overlay))
        };
        self.after_frame(app, &stats, gv_core::perf::now() - t0, true);
        if let Some(mut s) = app.world.runtime_mut::<RendererStatus>() {
            s.error = None;
        }
        self.fulfil_screenshots(app);
    }

    /// Render the current frame offscreen at `width` x `height` (MSAA per
    /// `RenderSettings.msaa`) and read it back as RGBA8 (top-left origin). Queued screenshots
    /// are completed either way (they render at their own size, so they can succeed when this
    /// render failed); the failure is kept in `RendererStatus.error` until a render succeeds.
    pub fn render_offscreen(&mut self, app: &mut App, width: u32, height: u32) -> Result<Image, String> {
        let res = if self.check_context(app) { Err(CONTEXT_LOST.to_string()) } else { self.render_image(app, width, height, true) };
        if let Some(mut s) = app.world.runtime_mut::<RendererStatus>() {
            s.error = res.as_ref().err().cloned();
        }
        self.fulfil_screenshots(app);
        res
    }

    fn render_image(&mut self, app: &mut App, width: u32, height: u32, main: bool) -> Result<Image, String> {
        if self.r.is_none() {
            return Err(self.error.clone().unwrap_or_else(|| "renderer unavailable".into()));
        }
        if width == 0 || height == 0 || width > MAX_TARGET_SIZE || height > MAX_TARGET_SIZE {
            return Err(format!("size {width}x{height} out of range 1..{MAX_TARGET_SIZE}"));
        }
        ensure_frame(app);
        let samples = app.world.runtime::<RenderFrame>().map_or(4, |f| f.settings.msaa).clamp(1, 8) as i32;
        let samples = if samples >= 4 {
            4
        } else if samples >= 2 {
            2
        } else {
            1
        };
        let r = self.r.as_mut().unwrap();
        gv_render::set_renderer_active(app, r.backend_name());
        let (w, h) = (width as i32, height as i32);
        let fits = |t: &Option<Offscreen>| t.as_ref().is_some_and(|t| (t.width, t.height, t.samples) == (w, h, samples));
        // the main render keeps its target; a screenshot reuses it when the size matches and
        // otherwise gets its own (released after the frame's screenshots when large)
        let slot = if main || fits(&self.target) { &mut self.target } else { &mut self.shot_target };
        if !fits(slot) {
            if let Some(t) = slot.take() {
                r.destroy_offscreen(t);
            }
            *slot = Some(r.make_offscreen(w, h, samples)?);
        }
        let target = slot.as_ref().unwrap();
        let t0 = gv_core::perf::now();
        let (stats, img) = {
            let frame = app.world.runtime::<RenderFrame>();
            let empty = RenderFrame::default();
            let f = frame.as_deref().unwrap_or(&empty);
            let overlay = overlay_lines(app, f, r, w, h);
            let ui = app.world.runtime::<gv_ui::UiDraw>();
            readback::with_pool(|| {
                let stats = r.draw(f, ui.as_deref(), Target::Offscreen(target), &overlay);
                (stats, readback::read_rgba8(target.output()))
            })
        };
        self.after_frame(app, &stats, gv_core::perf::now() - t0, main);
        img
    }

    /// GPU cache and target memory into `RendererStatus`.
    fn report_memory(&self, app: &mut App) {
        let Some(r) = &self.r else { return };
        let c = r.cache_stats();
        let mut s = app.world.runtime_or_default::<RendererStatus>();
        s.gpu_meshes = c.meshes;
        s.gpu_mesh_bytes = c.mesh_bytes;
        s.gpu_failed_meshes = c.failed;
        s.gpu_failed_transient = c.failed_transient;
        s.gpu_stream_bytes = c.stream_bytes;
        s.gpu_target_bytes = self.target.iter().chain(self.shot_target.iter()).map(Offscreen::bytes).sum();
    }

    fn after_frame(&mut self, app: &mut App, st: &DrawStats, secs: f64, main: bool) {
        self.report_memory(app);
        let Some(r) = &self.r else { return };
        let mut s = app.world.runtime_or_default::<RendererStatus>();
        s.active = true;
        s.backend = r.backend_name().to_string();
        if main {
            self.frames += 1;
            s.frames = self.frames;
            s.width = st.width as u32;
            s.height = st.height as u32;
            s.draw_calls = st.draw_calls;
            s.triangles = st.triangles;
            s.sprites = st.sprites as usize;
            s.render_ms = secs * 1000.0;
            drop(s);
            app.perf.record_span("render.draw", secs);
        } else {
            s.screenshot_ms = secs * 1000.0;
        }
    }

    /// Complete queued `render.screenshot` requests (each renders at its own size): the first
    /// one always, more while they fit in [`MAX_SHOT_PIXELS_PER_FRAME`]; the rest stay queued
    /// for the next call. Cheap when nothing is queued: call it every frame (also when the main
    /// render is off). While the GPU context is lost they fail with a specific error.
    pub fn fulfil_screenshots(&mut self, app: &mut App) {
        let mut reqs = gv_render::take_screenshot_requests(app);
        if reqs.is_empty() {
            return;
        }
        if self.check_context(app) {
            for req in reqs {
                app.api.complete(req.token, Err(gv_render::api::context_lost_error()));
            }
            return;
        }
        let status = app.world.runtime::<RendererStatus>().map(|s| s.clone());
        let later = reqs.split_off(shots_this_frame(&reqs, status.as_ref()));
        if !later.is_empty()
            && let Some(mut q) = app.world.runtime_mut::<gv_render::ScreenshotQueue>()
        {
            q.pending.splice(0..0, later);
        }
        for req in reqs {
            let t0 = gv_core::perf::now();
            let res = self.screenshot(app, &req);
            if let Some(mut s) = app.world.runtime_mut::<RendererStatus>() {
                s.screenshot_ms = (gv_core::perf::now() - t0) * 1000.0;
            }
            app.api.complete(req.token, res);
        }
        if let (Some(r), Some(t)) = (&self.r, self.shot_target.take_if(|t| t.width as u64 * t.height as u64 > KEEP_SHOT_TARGET_PIXELS)) {
            r.destroy_offscreen(t);
        }
        self.report_memory(app);
    }

    fn screenshot(&mut self, app: &mut App, req: &ScreenshotRequest) -> Result<serde_json::Value, ApiError> {
        let status = app.world.runtime::<RendererStatus>().map(|s| s.clone());
        let (w, h) = gv_render::settings::screenshot_size(status.as_ref(), req.width, req.height);
        let img = self.render_image(app, w, h, false).map_err(|e| {
            ApiError::internal(format!("screenshot failed: {e}")).hint(
                "check render.stats (renderer.error, renderer.context_lost); a smaller width/height helps if GPU memory is \
                 short; in the browser a lost WebGL context also fails readback",
            )
        })?;
        let png = img.to_png().map_err(|e| ApiError::internal(format!("PNG encode failed: {e}")))?;
        drop(img);
        let omitted = inline_policy(png.len(), req, (w, h))?;
        let mut reply = ScreenshotReply {
            width: w,
            height: h,
            mime: "image/png".into(),
            data: None,
            data_omitted: None,
            path: None,
            bytes: png.len(),
            tick: app.world.tick,
            backend: self.backend().to_string(),
            // the frame just drawn (render_image extracted it): nothing in it says why
            hint: app.world.runtime::<RenderFrame>().and_then(|f| gv_render::api::empty_picture_hint(&f)),
        };
        if let Some(p) = &req.path {
            let path = std::path::PathBuf::from(p);
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir).map_err(|e| {
                    ApiError::internal(format!("cannot create directory {}: {e}", dir.display()))
                        .hint("use a writable path, e.g. target/shots/x.png")
                })?;
            }
            std::fs::write(&path, &png).map_err(|e| {
                ApiError::internal(format!("cannot write {}: {e}", path.display())).hint("use a writable path, e.g. target/shots/x.png")
            })?;
            let abs = std::fs::canonicalize(&path).unwrap_or(path);
            reply.path = Some(abs.display().to_string());
        }
        if omitted.is_some() {
            reply.data_omitted = omitted;
        } else if req.include_data {
            use base64::Engine;
            reply.data = Some(base64::engine::general_purpose::STANDARD.encode(&png));
        }
        serde_json::to_value(reply).map_err(|e| ApiError::internal(e.to_string()))
    }

    pub fn shutdown(&mut self) {
        if let Some(mut r) = self.r.take()
            && sg::isvalid()
        {
            for t in [self.target.take(), self.shot_target.take()].into_iter().flatten() {
                r.destroy_offscreen(t);
            }
            r.destroy();
        }
        self.target = None;
        self.shot_target = None;
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        if self.r.is_some() {
            log::debug!("gv_gfx: Gfx dropped without shutdown(); releasing GPU resources now");
            self.shutdown();
        }
    }
}

/// Make sure a RenderFrame exists (headless tools may render before the first `app.update`).
fn ensure_frame(app: &mut App) {
    let need = app.world.runtime::<RenderFrame>().is_some_and(|f| f.frame == 0) && app.world.has_runtime::<gv_render::MaterialTable>();
    if need {
        let mut f = gv_render::extract::extract(app);
        f.frame = 1;
        app.world.insert_runtime(f);
    }
}

/// How many of the queued screenshot requests (in order) render now: the first always, more
/// while their pixels stay within [`MAX_SHOT_PIXELS_PER_FRAME`].
fn shots_this_frame(reqs: &[ScreenshotRequest], status: Option<&RendererStatus>) -> usize {
    let mut pixels = 0u64;
    reqs.iter()
        .take_while(|q| {
            let (w, h) = gv_render::settings::screenshot_size(status, q.width, q.height);
            pixels += w as u64 * h as u64;
            pixels <= MAX_SHOT_PIXELS_PER_FRAME
        })
        .count()
        .max(1)
        .min(reqs.len())
}

/// Whether a PNG of `bytes` may be inlined: Ok(None) = inline it (if include_data), Ok(Some(why))
/// = leave `data` out (written to `path` instead), Err = too big and nowhere else to put it.
/// Replies over [`MAX_INLINE_SCREENSHOT_BYTES`] of PNG (~4/3 of that in base64) would exceed what
/// the control links carry in one message.
fn inline_policy(bytes: usize, req: &ScreenshotRequest, (w, h): (u32, u32)) -> Result<Option<String>, ApiError> {
    if !req.include_data || bytes <= MAX_INLINE_SCREENSHOT_BYTES {
        return Ok(None);
    }
    let (mib, max) = (bytes as f64 / (1 << 20) as f64, MAX_INLINE_SCREENSHOT_BYTES >> 20);
    if req.path.is_some() {
        return Ok(Some(format!("the PNG ({mib:.1} MiB) is over the {max} MiB inline limit: read it from path")));
    }
    Err(ApiError::bad_state(format!(
        "the {w}x{h} PNG is {mib:.1} MiB; at most {max} MiB are returned inline (bigger replies would break the control link)"
    ))
    .with("bytes", serde_json::json!(bytes))
    .hint("pass a path (native) to write the file, with include_data:false, or request a smaller size (2048x2048 usually fits)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(w: u32, h: u32, path: Option<&str>, include_data: bool) -> ScreenshotRequest {
        ScreenshotRequest { token: gv_core::ReplyToken(1), width: Some(w), height: Some(h), path: path.map(str::to_string), include_data }
    }

    /// gap3-7: one frame renders a bounded number of screenshot pixels; the rest wait.
    #[test]
    fn screenshots_per_frame_are_bounded_by_pixels() {
        assert_eq!(shots_this_frame(&[], None), 0);
        let small: Vec<_> = (0..10).map(|_| req(640, 480, None, true)).collect();
        assert_eq!(shots_this_frame(&small, None), 10);
        // the first is always served, even alone over the budget
        let big = [req(8192, 8192, None, false), req(16, 16, None, false)];
        assert_eq!(shots_this_frame(&big, None), 1);
        let mixed = [req(4000, 4000, None, false), req(16, 16, None, false), req(1000, 1000, None, false), req(16, 16, None, false)];
        assert_eq!(shots_this_frame(&mixed, None), 2, "stops at the first that does not fit (keeps the order)");
        // defaults follow the last rendered size
        let status = RendererStatus { width: 4096, height: 4096, ..Default::default() };
        let dflt = ScreenshotRequest { width: None, height: None, ..req(0, 0, None, true) };
        assert_eq!(shots_this_frame(&[dflt.clone(), dflt], Some(&status)), 1);
    }

    /// render-2: PNGs over the inline limit are never base64-inlined.
    #[test]
    fn oversized_pngs_are_not_inlined() {
        let max = MAX_INLINE_SCREENSHOT_BYTES;
        assert_eq!(inline_policy(max, &req(16, 16, None, true), (16, 16)).unwrap(), None);
        assert_eq!(inline_policy(max + 1, &req(16, 16, None, false), (16, 16)).unwrap(), None, "no data asked");
        let why = inline_policy(max + 1, &req(4096, 4096, Some("x.png"), true), (4096, 4096)).unwrap().unwrap();
        assert!(why.contains("path"), "{why}");
        let e = inline_policy(16 << 20, &req(4096, 4096, None, true), (4096, 4096)).unwrap_err();
        assert_eq!(e.code, gv_core::codes::BAD_STATE);
        assert!(e.message.contains("4096x4096") && e.data["hint"].as_str().unwrap().contains("path"), "{e:?}");
        assert_eq!(e.data["bytes"], 16 << 20);
    }
}

/// Is the current WebGL context lost? (Only the browser loses contexts.)
#[cfg(target_os = "emscripten")]
fn platform_context_lost() -> bool {
    unsafe extern "C" {
        fn emscripten_webgl_get_current_context() -> isize;
        fn emscripten_is_webgl_context_lost(ctx: isize) -> bool;
    }
    // SAFETY: plain emscripten HTML5 API queries without pointers.
    unsafe {
        let ctx = emscripten_webgl_get_current_context();
        ctx != 0 && emscripten_is_webgl_context_lost(ctx)
    }
}
#[cfg(not(target_os = "emscripten"))]
fn platform_context_lost() -> bool {
    false
}

fn overlay_lines(app: &App, f: &RenderFrame, r: &Renderer, width: i32, height: i32) -> Vec<String> {
    if !f.debug.stats {
        return Vec::new();
    }
    let st = &f.stats;
    let status = app.world.runtime::<RendererStatus>().map(|s| (*s).clone()).unwrap_or_default();
    let (meshes, bytes) = r.mesh_stats();
    let mut v = vec![
        format!("gravivarg  {}  {width}x{height}  frame {}  tick {}  a {:.2}", r.backend_name(), f.frame, f.tick, f.alpha),
        format!("visuals {}  drawn {}  batches {}  tris {}  sprites {}", st.visuals, st.drawn, st.batches, st.triangles, st.sprites.drawn),
        format!(
            "draws {}  render {:.2} ms  extract {:.2} ms  shot {:.1} ms",
            status.draw_calls, status.render_ms, st.extract_ms, status.screenshot_ms
        ),
        format!("gpu meshes {} ({:.1} MB)  pending {}  missing {}", meshes, bytes as f64 / 1e6, st.pending_meshes, st.missing.len()),
    ];
    if !st.material_errors.is_empty() {
        v.push(format!("bad materials: {}", st.material_errors.join(", ")));
    }
    if app.control.paused {
        v.push("PAUSED".into());
    }
    v
}

pub mod headless {
    //! sokol_gfx without a window: macOS uses a bare Metal device, emscripten a WebGL2
    //! context on `#canvas`. Idempotent: returns Ok if sokol is already set up.
    use sokol::gfx as sg;

    fn desc(environment: sg::Environment) -> sg::Desc {
        sg::Desc {
            environment,
            logger: sg::Logger { func: Some(sokol::log::slog_func), ..Default::default() },
            buffer_pool_size: 4096,
            image_pool_size: 256,
            view_pool_size: 512,
            sampler_pool_size: 32,
            shader_pool_size: 32,
            pipeline_pool_size: 128,
            ..Default::default()
        }
    }

    fn defaults() -> sg::EnvironmentDefaults {
        sg::EnvironmentDefaults { color_format: sg::PixelFormat::Rgba8, depth_format: sg::PixelFormat::Depth, sample_count: 1 }
    }

    #[cfg(target_os = "macos")]
    pub fn setup() -> Result<(), String> {
        if sg::isvalid() {
            return Ok(());
        }
        let device =
            objc2_metal::MTLCreateSystemDefaultDevice().ok_or("no Metal device available (MTLCreateSystemDefaultDevice returned nil)")?;
        let env = sg::Environment {
            defaults: defaults(),
            metal: sg::MetalEnvironment { device: objc2::rc::Retained::as_ptr(&device) as *const std::ffi::c_void },
            ..Default::default()
        };
        crate::readback::with_pool(|| sg::setup(&desc(env)));
        // sokol retains the device itself; keep ours alive for the process lifetime too.
        std::mem::forget(device);
        if !sg::isvalid() {
            return Err("sg::setup failed on the Metal device (see sokol log)".into());
        }
        Ok(())
    }

    #[cfg(target_os = "emscripten")]
    pub fn setup() -> Result<(), String> {
        #[repr(C)]
        struct Attrs {
            alpha: bool,
            depth: bool,
            stencil: bool,
            antialias: bool,
            premultiplied_alpha: bool,
            preserve_drawing_buffer: bool,
            power_preference: i32,
            fail_if_major_performance_caveat: bool,
            major_version: i32,
            minor_version: i32,
            enable_extensions_by_default: bool,
            explicit_swap_control: bool,
            proxy_context_to_main_thread: i32,
            render_via_offscreen_back_buffer: bool,
        }
        unsafe extern "C" {
            fn emscripten_webgl_init_context_attributes(a: *mut Attrs);
            fn emscripten_webgl_create_context(target: *const std::ffi::c_char, a: *const Attrs) -> isize;
            fn emscripten_webgl_make_context_current(ctx: isize) -> i32;
        }
        if sg::isvalid() {
            return Ok(());
        }
        // SAFETY: plain emscripten HTML5 API calls with a zero-initialised attribute struct.
        let ctx = unsafe {
            let mut a: Attrs = std::mem::zeroed();
            emscripten_webgl_init_context_attributes(&mut a);
            a.major_version = 2;
            a.minor_version = 0;
            a.antialias = false;
            a.depth = false;
            a.stencil = false;
            let ctx = emscripten_webgl_create_context(c"#canvas".as_ptr(), &a);
            if ctx <= 0 {
                return Err(format!("no WebGL2 context on #canvas (emscripten error {ctx})"));
            }
            if emscripten_webgl_make_context_current(ctx) != 0 {
                return Err("could not make the WebGL2 context current".into());
            }
            ctx
        };
        let _ = ctx;
        sg::setup(&desc(sg::Environment { defaults: defaults(), ..Default::default() }));
        if !sg::isvalid() {
            return Err("sg::setup failed on WebGL2 (see sokol log)".into());
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "emscripten")))]
    pub fn setup() -> Result<(), String> {
        Err("headless rendering is implemented for macOS (Metal) and emscripten (WebGL2) only".into())
    }

    /// Shut sokol_gfx down (call [`crate::Gfx::shutdown`] first).
    pub fn shutdown() {
        if sg::isvalid() {
            sg::shutdown();
        }
    }
}
