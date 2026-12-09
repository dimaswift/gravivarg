//! Runtime (non-simulation) render state: settings, debug toggles, renderer status, the
//! screenshot request queue and immediate-mode debug drawing. None of this is serialized or
//! hashed; changing it never changes the simulation.
use crate::sprite::{MAX_DEBUG_SPRITES, Sprite};
use gv_core::{JsonSchema, ReplyToken};
use serde::{Deserialize, Serialize};

/// Look of the frame. Colours are sRGB 0..1. Changed through `render.settings`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderSettings {
    /// Clear colour (visible only where the backdrop does not cover).
    pub clear_color: [f32; 3],
    /// Draw the backdrop wall behind the game plane (receives shadows, makes parts read).
    pub backdrop: bool,
    /// Backdrop colour.
    pub backdrop_color: [f32; 3],
    /// World Z of the backdrop plane (metres, negative = behind the game plane).
    pub backdrop_z: f32,
    /// Grid lines on the backdrop.
    pub grid: bool,
    /// Minor grid spacing in metres (major lines every 10).
    pub grid_spacing: f32,
    /// Upper-hemisphere ambient colour.
    pub sky_color: [f32; 3],
    /// Lower-hemisphere ambient colour.
    pub ground_color: [f32; 3],
    /// Ambient (and environment reflection) intensity.
    pub ambient: f32,
    /// Exposure multiplier before tone mapping.
    pub exposure: f32,
    /// Directional shadow map on/off.
    pub shadows: bool,
    /// Shadow map resolution (texels per side; 512..4096).
    pub shadow_map_size: u32,
    /// Shadow edge softness (PCF radius in texels, 0..4).
    pub shadow_softness: f32,
    /// Use the built-in studio light rig when the scene has no render.Light entities.
    pub default_lights: bool,
    /// Screen-edge darkening 0..1.
    pub vignette: f32,
    /// MSAA samples for offscreen renders and screenshots (1, 2, 4 or 8).
    pub msaa: u32,
}

impl Default for RenderSettings {
    fn default() -> Self {
        RenderSettings {
            clear_color: [0.10, 0.11, 0.13],
            backdrop: true,
            backdrop_color: [0.36, 0.39, 0.43],
            backdrop_z: -0.6,
            grid: true,
            grid_spacing: 0.1,
            sky_color: [0.62, 0.68, 0.78],
            ground_color: [0.30, 0.27, 0.24],
            ambient: 0.55,
            exposure: 1.0,
            shadows: true,
            shadow_map_size: 2048,
            shadow_softness: 1.5,
            default_lights: true,
            vignette: 0.35,
            msaa: 4,
        }
    }
}

/// Debug overlays (`render.debug`).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct DebugToggles {
    /// Text overlay with fps, instances, draw calls, triangles.
    pub stats: bool,
    /// World-space bounding box of every drawn instance.
    pub aabbs: bool,
    /// core.Name label at every visual's position.
    pub names: bool,
    /// Local axes (X red, Y green) at every visual's origin.
    pub origins: bool,
    /// Light gizmos (direction arrows, point light ranges).
    pub lights: bool,
    /// The camera's look-at target and the shadow-map bounds.
    pub camera: bool,
    /// Physics collider outlines and joints (`physics.debug_shapes`), redrawn every frame from
    /// the current physics state. gv_render does not know physics: the engine (gv_engine) fills
    /// [`OverlayLines`] while this is on.
    #[serde(default)]
    pub physics: bool,
}

/// Debug lines another plugin supplies for the next extraction only (replaced, not added to,
/// each frame): gv_engine puts the `physics.debug_shapes` outlines here while
/// [`DebugToggles::physics`] is on. At most [`MAX_DEBUG_LINES`] are drawn.
#[derive(Default, Debug)]
pub struct OverlayLines {
    pub lines: Vec<DebugLine>,
}

/// What the GPU side reports back (written by gv_gfx; read by `render.stats`/`render.screenshot`).
#[derive(Serialize, Clone, Debug, Default)]
pub struct RendererStatus {
    /// A GPU renderer is attached (windowed or headless). False in nogpu mode.
    pub active: bool,
    /// "metal", "webgl2", ... (empty when inactive).
    pub backend: String,
    /// Size of the last rendered target in pixels.
    pub width: u32,
    pub height: u32,
    pub frames: u64,
    pub draw_calls: u32,
    pub triangles: u64,
    /// Sprites the last render call drew (one instanced draw; 0 when the frame had none).
    pub sprites: usize,
    /// Meshes resident on the GPU.
    pub gpu_meshes: usize,
    pub gpu_mesh_bytes: usize,
    /// Meshes whose GPU upload failed; the `gpu_failed_transient` ones (buffer pool or GPU memory
    /// exhausted) are retried after 60 frames or as soon as unused meshes are evicted.
    pub gpu_failed_meshes: usize,
    pub gpu_failed_transient: usize,
    /// Bytes of the per-frame stream buffers (instances, sprites, debug lines; they shrink again
    /// after a burst) and of the offscreen render targets held between frames.
    pub gpu_stream_bytes: usize,
    pub gpu_target_bytes: usize,
    /// CPU time of the last render call (ms), excluding readback.
    pub render_ms: f64,
    /// Last readback + PNG encode (ms).
    pub screenshot_ms: f64,
    /// Why the last per-frame render failed (None once one succeeds). Screenshots are still
    /// rendered on demand at their own size.
    pub error: Option<String>,
    /// The GPU context is lost (WebGL: GPU driver reset, too many contexts, tab backgrounded on
    /// mobile). Nothing is drawn and `render.screenshot` fails until the browser restores the
    /// context; the renderer then recreates its GPU resources by itself.
    pub context_lost: bool,
    /// Context losses seen since startup.
    pub context_losses: u32,
}

/// Largest screenshot edge in pixels. The browser gets 4096: the wasm heap (2 GB at most) never
/// shrinks, and one 8192² capture needs ~0.6 GB of it.
pub const MAX_SCREENSHOT_SIZE: u32 = if cfg!(target_os = "emscripten") { 4096 } else { 8192 };
/// Pixels of `render.screenshot` requests that may wait for a render at once (two max-size
/// shots); more are refused with a hint instead of exhausting memory.
pub const MAX_PENDING_SCREENSHOT_PIXELS: u64 = 2 * (MAX_SCREENSHOT_SIZE as u64) * (MAX_SCREENSHOT_SIZE as u64);
/// `render.screenshot` requests that may wait at once.
pub const MAX_PENDING_SCREENSHOTS: usize = 64;
/// Largest PNG returned inline (base64 in `data`, ~4/3 of this): bigger replies would exceed
/// what JSON-RPC links carry in one message (gv-mcp's WebSocket frame limit is 16 MiB). Larger
/// shots need a `path` (native).
pub const MAX_INLINE_SCREENSHOT_BYTES: usize = 8 << 20;

/// Pixel size a screenshot request renders at: the requested size; one dimension given keeps
/// the aspect of the last rendered target; neither = that target's size (else 1280×720). Never
/// larger than [`MAX_SCREENSHOT_SIZE`].
pub fn screenshot_size(status: Option<&RendererStatus>, w: Option<u32>, h: Option<u32>) -> (u32, u32) {
    let (sw, sh) = status.map_or((0, 0), |s| (s.width, s.height));
    let (dw, dh) = if sw > 0 && sh > 0 { (sw, sh) } else { (1280, 720) };
    let aspect = dw as f64 / dh as f64;
    let clamp = |v: f64| (v.round() as u32).clamp(16, MAX_SCREENSHOT_SIZE);
    match (w, h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, clamp(w as f64 / aspect)),
        (None, Some(h)) => (clamp(h as f64 * aspect), h),
        (None, None) => {
            let s = (MAX_SCREENSHOT_SIZE as f64 / dw.max(dh) as f64).min(1.0);
            (clamp(dw as f64 * s), clamp(dh as f64 * s))
        }
    }
}

/// One queued `render.screenshot` request.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenshotRequest {
    pub token: ReplyToken,
    /// None = renderer's current target size.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Also write the PNG to this file.
    pub path: Option<String>,
    /// Include base64 PNG data in the reply.
    pub include_data: bool,
}

/// Pending screenshot requests. gv_gfx drains it after rendering and completes the tokens.
#[derive(Default, Debug)]
pub struct ScreenshotQueue {
    pub pending: Vec<ScreenshotRequest>,
}

/// Immediate-mode debug geometry submitted by code, Lua or agents (`render.draw`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DebugLine {
    /// Start [x, y, z] in world metres.
    pub a: [f32; 3],
    /// End [x, y, z] in world metres.
    pub b: [f32; 3],
    /// sRGB RGBA 0..1 (default yellow).
    #[serde(default = "yellow")]
    pub color: [f32; 4],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DebugText {
    /// Anchor [x, y, z] in world metres.
    pub pos: [f32; 3],
    pub text: String,
    /// sRGB RGBA 0..1 (default yellow).
    #[serde(default = "yellow")]
    pub color: [f32; 4],
}

pub fn yellow() -> [f32; 4] {
    [1.0, 0.85, 0.2, 1.0]
}

/// Live debug lines at most (each is extracted and uploaded every frame).
pub const MAX_DEBUG_LINES: usize = 262_144;
/// Live debug texts at most.
pub const MAX_DEBUG_TEXTS: usize = 4096;

/// Persistent debug items with an expiry (seconds of real time; not simulation). Bounded by
/// [`MAX_DEBUG_LINES`] / [`MAX_DEBUG_TEXTS`] / [`MAX_DEBUG_SPRITES`]: items beyond are dropped
/// (and counted).
#[derive(Default, Debug)]
pub struct DebugDraw {
    pub lines: Vec<(DebugLine, f64)>,
    pub texts: Vec<(DebugText, f64)>,
    /// Unlit sprites (`render.draw {sprites}`), every one valid ([`Sprite::check`]).
    pub sprites: Vec<(Sprite, f64)>,
    /// Items refused because the limit was reached, and sprites refused as invalid.
    pub dropped: u64,
}

impl DebugDraw {
    /// Add a line that lives for `seconds` (0 = one extracted frame). False (dropped) when
    /// [`MAX_DEBUG_LINES`] are live.
    pub fn line(&mut self, l: DebugLine, seconds: f64) -> bool {
        if self.lines.len() >= MAX_DEBUG_LINES {
            self.dropped += 1;
            return false;
        }
        self.lines.push((l, gv_core::perf::now() + seconds.max(0.0)));
        true
    }
    /// Add a text; false (dropped) when [`MAX_DEBUG_TEXTS`] are live.
    pub fn text(&mut self, t: DebugText, seconds: f64) -> bool {
        if self.texts.len() >= MAX_DEBUG_TEXTS {
            self.dropped += 1;
            return false;
        }
        self.texts.push((t, gv_core::perf::now() + seconds.max(0.0)));
        true
    }
    /// Add a sprite that lives for `seconds` (0 = one extracted frame). False (dropped) when it
    /// is not valid or [`MAX_DEBUG_SPRITES`] are live.
    pub fn sprite(&mut self, s: Sprite, seconds: f64) -> bool {
        if self.sprites.len() >= MAX_DEBUG_SPRITES || s.check().is_err() {
            self.dropped += 1;
            return false;
        }
        self.sprites.push((s, gv_core::perf::now() + seconds.max(0.0)));
        true
    }
    pub fn clear(&mut self) {
        self.lines.clear();
        self.texts.clear();
        self.sprites.clear();
    }
    /// Drop expired items (called after each extraction).
    pub fn expire(&mut self, now: f64) {
        self.lines.retain(|(_, t)| *t > now);
        self.texts.retain(|(_, t)| *t > now);
        self.sprites.retain(|(_, t)| *t > now);
    }
}
