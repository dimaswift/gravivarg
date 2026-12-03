//! Runtime (non-simulation) render state: settings, debug toggles, renderer status, the
//! screenshot request queue and immediate-mode debug drawing. None of this is serialized or
//! hashed; changing it never changes the simulation.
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
    /// Meshes resident on the GPU.
    pub gpu_meshes: usize,
    pub gpu_mesh_bytes: usize,
    /// CPU time of the last render call (ms), excluding readback.
    pub render_ms: f64,
    /// Last readback + PNG encode (ms).
    pub screenshot_ms: f64,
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

/// Persistent debug items with an expiry (seconds of real time; not simulation).
#[derive(Default, Debug)]
pub struct DebugDraw {
    pub lines: Vec<(DebugLine, f64)>,
    pub texts: Vec<(DebugText, f64)>,
}

impl DebugDraw {
    /// Add a line that lives for `seconds` (0 = one extracted frame).
    pub fn line(&mut self, l: DebugLine, seconds: f64) {
        self.lines.push((l, gv_core::perf::now() + seconds.max(0.0)));
    }
    pub fn text(&mut self, t: DebugText, seconds: f64) {
        self.texts.push((t, gv_core::perf::now() + seconds.max(0.0)));
    }
    pub fn clear(&mut self) {
        self.lines.clear();
        self.texts.clear();
    }
    /// Drop expired items (called after each extraction).
    pub fn expire(&mut self, now: f64) {
        self.lines.retain(|(_, t)| *t > now);
        self.texts.retain(|(_, t)| *t > now);
    }
}
