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
use gv_render::{RenderFrame, RendererStatus, ScreenshotRequest, api::ScreenshotReply};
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

pub struct Gfx {
    desc: GfxDesc,
    r: Option<Renderer>,
    error: Option<String>,
    target: Option<Offscreen>,
    frames: u64,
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
        Gfx { desc: desc.clone(), r, error, target: None, frames: 0 }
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
            readback::with_pool(|| r.draw(f, Target::Swapchain(swapchain), &overlay))
        };
        self.after_frame(app, &stats, gv_core::perf::now() - t0, true);
        self.fulfil_screenshots(app);
    }

    /// Render the current frame offscreen at `width` x `height` (MSAA per
    /// `RenderSettings.msaa`) and read it back as RGBA8 (top-left origin).
    pub fn render_offscreen(&mut self, app: &mut App, width: u32, height: u32) -> Result<Image, String> {
        let img = self.render_image(app, width, height, true)?;
        self.fulfil_screenshots(app);
        Ok(img)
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
        if self.target.as_ref().is_none_or(|t| (t.width, t.height, t.samples) != (w, h, samples)) {
            if let Some(t) = self.target.take() {
                r.destroy_offscreen(t);
            }
            self.target = Some(r.make_offscreen(w, h, samples)?);
        }
        let target = self.target.as_ref().unwrap();
        let t0 = gv_core::perf::now();
        let (stats, img) = {
            let frame = app.world.runtime::<RenderFrame>();
            let empty = RenderFrame::default();
            let f = frame.as_deref().unwrap_or(&empty);
            let overlay = overlay_lines(app, f, r, w, h);
            readback::with_pool(|| {
                let stats = r.draw(f, Target::Offscreen(target), &overlay);
                (stats, readback::read_rgba8(target.output()))
            })
        };
        self.after_frame(app, &stats, gv_core::perf::now() - t0, main);
        img
    }

    fn after_frame(&mut self, app: &mut App, st: &DrawStats, secs: f64, main: bool) {
        let Some(r) = &self.r else { return };
        let (meshes, bytes) = r.mesh_stats();
        let mut s = app.world.runtime_or_default::<RendererStatus>();
        s.active = true;
        s.backend = r.backend_name().to_string();
        s.gpu_meshes = meshes;
        s.gpu_mesh_bytes = bytes;
        if main {
            self.frames += 1;
            s.frames = self.frames;
            s.width = st.width as u32;
            s.height = st.height as u32;
            s.draw_calls = st.draw_calls;
            s.triangles = st.triangles;
            s.render_ms = secs * 1000.0;
            drop(s);
            app.perf.record_span("render.draw", secs);
        } else {
            s.screenshot_ms = secs * 1000.0;
        }
    }

    /// Complete every queued `render.screenshot` request (renders each at its size).
    pub fn fulfil_screenshots(&mut self, app: &mut App) {
        let reqs = gv_render::take_screenshot_requests(app);
        for req in reqs {
            let t0 = gv_core::perf::now();
            let res = self.screenshot(app, &req);
            if let Some(mut s) = app.world.runtime_mut::<RendererStatus>() {
                s.screenshot_ms = (gv_core::perf::now() - t0) * 1000.0;
            }
            app.api.complete(req.token, res);
        }
    }

    fn screenshot(&mut self, app: &mut App, req: &ScreenshotRequest) -> Result<serde_json::Value, ApiError> {
        let (w, h) = shot_size(app, req.width, req.height);
        let img = self.render_image(app, w, h, false).map_err(|e| {
            ApiError::internal(format!("screenshot failed: {e}"))
                .hint("check render.stats; a smaller width/height may help if GPU memory is short")
        })?;
        let png = img.to_png().map_err(|e| ApiError::internal(format!("PNG encode failed: {e}")))?;
        let mut reply = ScreenshotReply {
            width: img.width,
            height: img.height,
            mime: "image/png".into(),
            data: None,
            data_omitted: None,
            path: None,
            bytes: png.len(),
            tick: app.world.tick,
            backend: self.backend().to_string(),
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
        if req.include_data {
            use base64::Engine;
            reply.data = Some(base64::engine::general_purpose::STANDARD.encode(&png));
        }
        serde_json::to_value(reply).map_err(|e| ApiError::internal(e.to_string()))
    }

    pub fn shutdown(&mut self) {
        if let Some(mut r) = self.r.take()
            && sg::isvalid()
        {
            if let Some(t) = self.target.take() {
                r.destroy_offscreen(t);
            }
            r.destroy();
        }
        self.target = None;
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

fn shot_size(app: &App, w: Option<u32>, h: Option<u32>) -> (u32, u32) {
    let (sw, sh) = app.world.runtime::<RendererStatus>().map_or((0, 0), |s| (s.width, s.height));
    let (dw, dh) = if sw > 0 && sh > 0 { (sw, sh) } else { DEFAULT_SHOT_SIZE };
    let aspect = dw as f64 / dh as f64;
    let clamp = |v: f64| (v.round() as u32).clamp(16, MAX_TARGET_SIZE);
    match (w, h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, clamp(w as f64 / aspect)),
        (None, Some(h)) => (clamp(h as f64 * aspect), h),
        (None, None) => (dw, dh),
    }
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
        format!("visuals {}  drawn {}  batches {}  tris {}", st.visuals, st.drawn, st.batches, st.triangles),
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
