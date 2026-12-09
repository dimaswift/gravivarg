//! `render.*` API methods (agents, Lua, tests). See docs/systems/render.md.
use crate::{
    components::{Camera, Projection, Visual},
    extract::{active_camera, extract, extract_with_camera, fit_view},
    frame::{Aabb, CameraFrame, DirLight, FrameStats, RenderFrame},
    material, prim,
    settings::{
        DebugDraw, DebugLine, DebugText, DebugToggles, MAX_DEBUG_LINES, MAX_DEBUG_TEXTS, MAX_PENDING_SCREENSHOT_PIXELS,
        MAX_PENDING_SCREENSHOTS, MAX_SCREENSHOT_SIZE, RenderSettings, RendererStatus, ScreenshotQueue, ScreenshotRequest, screenshot_size,
    },
    sprite::{DrawSprite, MAX_DEBUG_SPRITES, Sprite, Sprites},
};
use glam::{Mat4, Vec2, Vec3};
use gv_core::{ApiError, App, Entity, JsonSchema, Name, Stage, spec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct CameraParams {
    /// Camera entity to read/modify (default: the active camera). With no camera at all, setting
    /// any field spawns one named "camera", initialised from the automatic view.
    pub entity: Option<Entity>,
    /// {"perspective": {"fov_y": radians}} or {"ortho": {"height": metres}}.
    pub projection: Option<Projection>,
    /// Eye position [x, y, z] (relative to the followed entity when following).
    pub position: Option<[f32; 3]>,
    /// Look-at point [x, y, z] (relative to the followed entity when following).
    pub target: Option<[f32; 3]>,
    /// Track this entity's XY position.
    pub follow: Option<Entity>,
    /// Stop following (keeps the current position/target values).
    #[serde(default)]
    pub unfollow: bool,
    /// Magnification (> 0).
    pub zoom: Option<f32>,
    /// Near clip distance (> 0).
    pub near: Option<f32>,
    /// Far clip distance (> near).
    pub far: Option<f32>,
    pub active: Option<bool>,
    pub priority: Option<i32>,
    /// Bit mask of render.Visual layers to draw.
    pub layers: Option<u32>,
    /// After applying the fields above, move the camera along its view direction so that every
    /// visible part fits the view (ortho: adjusts height).
    #[serde(default)]
    pub fit: bool,
}

#[derive(Serialize)]
struct CameraReply {
    /// None while the automatic camera is in use.
    entity: Option<Entity>,
    auto: bool,
    created: bool,
    camera: Option<Camera>,
    /// Resolved view this frame (follow + zoom applied).
    view: CameraFrame,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct SettingsParams {
    /// Restore defaults first (other fields then apply on top).
    #[serde(default)]
    pub reset: bool,
    /// sRGB clear colour [r, g, b] 0..1.
    pub clear_color: Option<[f32; 3]>,
    pub backdrop: Option<bool>,
    /// sRGB backdrop colour.
    pub backdrop_color: Option<[f32; 3]>,
    /// World Z of the backdrop (negative = behind the game plane).
    pub backdrop_z: Option<f32>,
    pub grid: Option<bool>,
    /// Minor grid spacing in metres (> 0).
    pub grid_spacing: Option<f32>,
    pub sky_color: Option<[f32; 3]>,
    pub ground_color: Option<[f32; 3]>,
    /// Ambient intensity 0..4.
    pub ambient: Option<f32>,
    /// Exposure 0.05..16.
    pub exposure: Option<f32>,
    pub shadows: Option<bool>,
    /// 256..4096.
    pub shadow_map_size: Option<u32>,
    /// PCF radius in texels 0..4.
    pub shadow_softness: Option<f32>,
    pub default_lights: Option<bool>,
    /// 0..1.
    pub vignette: Option<f32>,
    /// MSAA samples for offscreen renders/screenshots: 1, 2, 4 or 8.
    pub msaa: Option<u32>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct DebugParams {
    /// Set every toggle at once (applied before the individual ones).
    pub all: Option<bool>,
    /// fps / instances / draw calls text overlay.
    pub stats: Option<bool>,
    /// Bounding boxes of drawn instances.
    pub aabbs: Option<bool>,
    /// core.Name labels.
    pub names: Option<bool>,
    /// Local X/Y axes at each visual.
    pub origins: Option<bool>,
    /// Light direction gizmos and point-light ranges.
    pub lights: Option<bool>,
    /// Camera target and scene bounds.
    pub camera: Option<bool>,
    /// Physics collider outlines and joints (physics.debug_shapes), every frame. Needs the
    /// engine (gv_engine), which supplies them.
    pub physics: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotParams {
    /// Width in pixels (16..8192; 16..4096 in the browser). Default: the window size (windowed)
    /// or 1280 (headless).
    pub width: Option<u32>,
    /// Height in pixels (16..8192; 16..4096 in the browser). Default: the window size (windowed)
    /// or 720 (headless).
    pub height: Option<u32>,
    /// Also write the PNG to this file path (native only; must end in .png).
    pub path: Option<String>,
    /// Include the base64 PNG in the reply (default true). PNGs over 8 MiB are never inlined:
    /// with a `path` the reply omits `data` (see `data_omitted`), without one the call fails.
    /// Set false with `path` for big shots.
    #[serde(default = "yes")]
    pub include_data: bool,
}
fn yes() -> bool {
    true
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct MaterialsParams {
    /// Parse this key ("pm/<id>?k=v") and return the resolved parameters (or a precise error).
    pub key: Option<String>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct DrawParams {
    /// World-space line segments (at most 100000 items per call and 262144 live lines in all).
    #[serde(default)]
    pub lines: Vec<DebugLine>,
    /// World-anchored text labels (at most 4096 live).
    #[serde(default)]
    pub texts: Vec<DebugText>,
    /// Unlit sprites: dots, puffs and sparks, alpha blended or additive (at most 16384 live;
    /// they are drawn sorted back to front, depth-tested against the scene).
    #[serde(default)]
    pub sprites: Vec<DrawSprite>,
    /// Lifetime in seconds of real time, 0..3600. 0 (the default) = the next rendered frame
    /// only; drawn inside a tick (a script's hook), 0 = every frame until the next tick: the
    /// pictures of the world as this tick left it, however many there are.
    #[serde(default)]
    pub seconds: f64,
    /// Remove all previously submitted debug lines, texts and sprites first.
    #[serde(default)]
    pub clear: bool,
}

/// What `render.draw` answers.
#[derive(Serialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct DrawResult {
    /// Lines of this call.
    pub lines: usize,
    /// Texts of this call.
    pub texts: usize,
    /// Sprites of this call.
    pub sprites: usize,
    /// Lines live now, these included. Not told inside a tick (a script's hook): what is live
    /// depends on the frames that ran, and the simulation never sees those; `render.stats`
    /// has it (`stats.debug_lines`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_lines: Option<usize>,
    /// Texts live now (not told inside a tick).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_texts: Option<usize>,
    /// Sprites live now (not told inside a tick).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_sprites: Option<usize>,
    /// The most lines that are live at once.
    pub max_lines: usize,
    /// The most texts that are live at once.
    pub max_texts: usize,
    /// The most sprites that are live at once.
    pub max_sprites: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PickParams {
    /// Pixel x (0 = left edge).
    pub x: f32,
    /// Pixel y (0 = top edge).
    pub y: f32,
    /// Viewport width the pixel refers to (default: last rendered size, else 1280).
    pub width: Option<u32>,
    /// Viewport height the pixel refers to (default: last rendered size, else 720).
    pub height: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectParams {
    /// World points [x, y, z] to project.
    #[serde(default)]
    pub points: Vec<[f32; 3]>,
    /// Entities whose (interpolated) visual origin to project.
    #[serde(default)]
    pub entities: Vec<Entity>,
    /// Viewport width (default: last rendered size, else 1280).
    pub width: Option<u32>,
    /// Viewport height (default: last rendered size, else 720).
    pub height: Option<u32>,
}

/// Reply of `render.screenshot` (built by gv_gfx when the shot is taken).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ScreenshotReply {
    pub width: u32,
    pub height: u32,
    /// Always "image/png".
    pub mime: String,
    /// Base64 PNG (absent when include_data=false).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub data: Option<String>,
    /// File written, if `path` was given.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub path: Option<String>,
    /// Why `data` is missing although include_data was true (the PNG is too big to inline;
    /// read it from `path`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub data_omitted: Option<String>,
    pub bytes: usize,
    pub tick: u64,
    pub backend: String,
    /// Why the picture may look empty (nothing was drawn) and what to do; see
    /// [`empty_picture_hint`].
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub hint: Option<String>,
}

/// The `hint` of a screenshot of a frame that drew no visual: entities without `render.Visual`
/// (physics-only ones) are invisible, so point at the physics outlines and the stats. None when
/// something was drawn.
pub fn empty_picture_hint(frame: &crate::RenderFrame) -> Option<String> {
    let s = &frame.stats;
    if s.drawn > 0 || s.sprites.drawn > 0 {
        return None;
    }
    let why = if s.visuals == 0 {
        "no entity has a render.Visual".to_string()
    } else {
        format!(
            "none of the {} render.Visual entities was drawn ({} hidden or on layers the camera does not show, {} with a mesh that is missing or still loading: render.stats lists them)",
            s.visuals,
            s.hidden,
            s.visuals - s.hidden
        )
    };
    let physics = if frame.debug.physics {
        "the physics outlines (render.debug physics) are on"
    } else {
        "render.debug {\"physics\": true} draws the physics colliders and joints as outlines (entities without render.Visual are otherwise invisible)"
    };
    Some(format!("nothing was drawn: {why}; {physics}"))
}

fn bad(msg: impl Into<String>, hint: impl Into<String>) -> ApiError {
    ApiError::invalid(msg).hint(hint)
}

/// The error `render.screenshot` gives while the GPU context is lost (gv_gfx completes queued
/// requests with it too).
pub fn context_lost_error() -> ApiError {
    ApiError::bad_state("the GPU context is lost (WebGL context loss): nothing can be rendered right now").hint(
        "the renderer rebuilds itself when the browser restores the context (render.stats renderer.context_lost turns false); \
         if it stays lost, reload the page",
    )
}

fn check_color(name: &str, c: Option<[f32; 3]>) -> Result<(), ApiError> {
    if let Some(c) = c
        && c.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > 1.0)
    {
        return Err(bad(format!("{name} {c:?}: components must be 0..1 (sRGB)"), "e.g. [0.36, 0.39, 0.43]"));
    }
    Ok(())
}

fn check_range(name: &str, v: Option<f32>, lo: f32, hi: f32) -> Result<(), ApiError> {
    if let Some(v) = v
        && (!v.is_finite() || v < lo || v > hi)
    {
        return Err(bad(format!("{name} = {v} is out of range {lo}..{hi}"), format!("pass a value between {lo} and {hi}")));
    }
    Ok(())
}

fn viewport(app: &App, w: Option<u32>, h: Option<u32>) -> (f32, f32) {
    let st = app.world.runtime::<RendererStatus>();
    let (dw, dh) = st.filter(|s| s.width > 0 && s.height > 0).map_or((1280, 720), |s| (s.width, s.height));
    (w.unwrap_or(dw).max(1) as f32, h.unwrap_or(dh).max(1) as f32)
}

/// Fresh extraction of the current state (API calls see their own edits immediately), carrying
/// the frame counter of the last extracted frame.
fn current_frame(app: &mut App) -> RenderFrame {
    let n = app.world.runtime::<RenderFrame>().map_or(0, |f| f.frame);
    RenderFrame { frame: n, ..extract(app) }
}

fn camera_method(app: &mut App, p: CameraParams) -> Result<CameraReply, ApiError> {
    check_range("zoom", p.zoom, 1e-4, 1e4)?;
    check_range("near", p.near, 1e-5, 1e5)?;
    check_range("far", p.far, 1e-4, 1e7)?;
    match p.projection {
        Some(Projection::Perspective { fov_y }) if !(0.01..=3.0).contains(&fov_y) => {
            return Err(bad(format!("fov_y {fov_y} rad out of range 0.01..3.0"), "fov_y is in radians: 0.6 ≈ 34°"));
        }
        Some(Projection::Ortho { height }) if !(height.is_finite() && height > 0.0) => {
            return Err(bad(format!("ortho height {height} must be > 0"), "height = visible world height in metres, e.g. 10"));
        }
        _ => {}
    }
    for (n, v) in [("position", p.position), ("target", p.target)] {
        if v.is_some_and(|v| v.iter().any(|x| !x.is_finite())) {
            return Err(bad(format!("{n} must be finite"), "pass [x, y, z] in metres"));
        }
    }
    if let Some(f) = p.follow
        && !app.world.is_alive(f)
    {
        return Err(ApiError::not_found("entity", f).hint("follow needs a live entity with core.Transform2D (world.query)"));
    }
    let wants_change = p.projection.is_some()
        || p.position.is_some()
        || p.target.is_some()
        || p.follow.is_some()
        || p.unfollow
        || p.zoom.is_some()
        || p.near.is_some()
        || p.far.is_some()
        || p.active.is_some()
        || p.priority.is_some()
        || p.layers.is_some()
        || p.fit;
    let mut created = false;
    let mut entity = match p.entity {
        Some(e) => {
            if !app.world.is_alive(e) || !app.world.has::<Camera>(e) {
                return Err(ApiError::not_found("camera entity", e)
                    .hint("omit 'entity' to use the active camera, or world.query {\"with\":[\"render.Camera\"]}"));
            }
            Some(e)
        }
        None => active_camera(app),
    };
    if wants_change {
        // Build and validate the whole edit first; the world changes (camera spawned or
        // replaced) only once it is valid, so a failed call leaves no trace.
        let mut c = match entity {
            Some(e) => app.world.get_cloned::<Camera>(e).unwrap_or_default(),
            None => {
                // Start from what the automatic camera shows now, so partial edits feel natural.
                let view = current_frame(app).camera;
                Camera { position: view.eye.to_array(), target: view.target.to_array(), projection: view.projection, ..Camera::default() }
            }
        };
        if let Some(v) = p.projection {
            c.projection = v;
        }
        if let Some(v) = p.position {
            c.position = v;
        }
        if let Some(v) = p.target {
            c.target = v;
        }
        if p.unfollow {
            c.follow = None;
        }
        if let Some(v) = p.follow {
            c.follow = Some(v);
        }
        if let Some(v) = p.zoom {
            c.zoom = v;
        }
        if let Some(v) = p.near {
            c.near = v;
        }
        if let Some(v) = p.far {
            c.far = v;
        }
        if c.far <= c.near {
            return Err(bad(format!("far ({}) must be greater than near ({})", c.far, c.near), "e.g. near 0.05, far 500"));
        }
        if let Some(v) = p.active {
            c.active = v;
        }
        if let Some(v) = p.priority {
            c.priority = v;
        }
        if let Some(v) = p.layers {
            c.layers = v;
        }
        if p.fit {
            let frame = extract_with_camera(app, &c, entity);
            let Some(b) = frame.bounds else {
                return Err(ApiError::bad_state("nothing visible to fit")
                    .hint("spawn entities with render.Visual (render.prims lists meshes) first"));
            };
            let (vw, vh) = viewport(app, None, None);
            let shift = Vec3::from(c.position) - frame.camera.eye; // follow offset etc.
            let back = (Vec3::from(c.position) - Vec3::from(c.target)).try_normalize().unwrap_or(Vec3::Z);
            let (eye, target, h) = fit_view(&b, back, Vec3::Y, c.projection, vw / vh, 1.08);
            c.position = (eye + shift).to_array();
            c.target = (target + shift).to_array();
            c.zoom = 1.0;
            if let Projection::Ortho { .. } = c.projection {
                c.projection = Projection::Ortho { height: h };
            }
        }
        let e = match entity {
            Some(e) => e,
            None => {
                created = true;
                app.world.spawn_named("camera")
            }
        };
        app.world.insert(e, c);
        entity = Some(e);
    }
    let frame = current_frame(app);
    Ok(CameraReply {
        entity,
        auto: frame.auto_camera,
        created,
        camera: entity.and_then(|e| app.world.get_cloned::<Camera>(e)),
        view: frame.camera,
    })
}

fn settings_method(app: &mut App, p: SettingsParams) -> Result<RenderSettings, ApiError> {
    for (n, c) in
        [("clear_color", p.clear_color), ("backdrop_color", p.backdrop_color), ("sky_color", p.sky_color), ("ground_color", p.ground_color)]
    {
        check_color(n, c)?;
    }
    check_range("backdrop_z", p.backdrop_z, -1e4, 1e4)?;
    check_range("grid_spacing", p.grid_spacing, 1e-4, 1e4)?;
    check_range("ambient", p.ambient, 0.0, 4.0)?;
    check_range("exposure", p.exposure, 0.05, 16.0)?;
    check_range("shadow_softness", p.shadow_softness, 0.0, 4.0)?;
    check_range("vignette", p.vignette, 0.0, 1.0)?;
    if let Some(s) = p.shadow_map_size
        && !(256..=4096).contains(&s)
    {
        return Err(bad(format!("shadow_map_size {s} out of range 256..4096"), "use 1024, 2048 or 4096"));
    }
    if let Some(m) = p.msaa
        && ![1, 2, 4, 8].contains(&m)
    {
        return Err(bad(format!("msaa {m} is not supported"), "use 1, 2, 4 or 8"));
    }
    let mut s = app.world.runtime_or_default::<RenderSettings>();
    if p.reset {
        *s = RenderSettings::default();
    }
    macro_rules! set {
        ($($f:ident),*) => { $( if let Some(v) = p.$f { s.$f = v; } )* };
    }
    set!(
        clear_color,
        backdrop,
        backdrop_color,
        backdrop_z,
        grid,
        grid_spacing,
        sky_color,
        ground_color,
        ambient,
        exposure,
        shadows,
        shadow_map_size,
        shadow_softness,
        default_lights,
        vignette,
        msaa
    );
    Ok(s.clone())
}

fn debug_method(app: &mut App, p: DebugParams) -> Result<DebugToggles, ApiError> {
    let mut d = app.world.runtime_or_default::<DebugToggles>();
    if let Some(a) = p.all {
        *d = DebugToggles { stats: a, aabbs: a, names: a, origins: a, lights: a, camera: a, physics: a };
    }
    macro_rules! set {
        ($($f:ident),*) => { $( if let Some(v) = p.$f { d.$f = v; } )* };
    }
    set!(stats, aabbs, names, origins, lights, camera, physics);
    Ok(d.clone())
}

/// What `render.stats` answers.
#[derive(Serialize, JsonSchema, Clone, Debug)]
pub struct StatsResult {
    /// Frames extracted since startup.
    pub frame: u64,
    /// The world's tick the picture is of.
    pub tick: u64,
    /// How far between the last two ticks the parts are drawn (1 while paused).
    pub alpha: f32,
    /// No `render.Camera` is active: the view frames all parts by itself.
    pub auto_camera: bool,
    /// The camera of the frame, zoom and follow applied.
    pub camera: CameraFrame,
    /// The world bounds of everything drawn (null when nothing is).
    pub bounds: Option<Aabb>,
    /// What the frame holds: visuals, instances, batches, triangles, missing meshes, the live
    /// `render.draw` items (`debug_lines`, `debug_texts`, `debug_sprites`) and the sprites.
    pub stats: FrameStats,
    /// Sprites that feeders lost since startup (`stats.sprites` has the frame's).
    pub sprites_total: SpritesLost,
    /// `render.draw` items that were dropped since startup because the most that are live at
    /// once were live (only simulation code is answered this way: a call between ticks is
    /// refused instead).
    pub debug_dropped: u64,
    /// The lights of the frame.
    pub lights: LightsSeen,
    /// What the GPU side reports (`active: false` without one).
    pub renderer: RendererStatus,
    /// What to do when no renderer is attached (null with one).
    pub hint: Option<String>,
}

/// Sprites lost since startup.
#[derive(Serialize, JsonSchema, Clone, Copy, Debug)]
pub struct SpritesLost {
    /// Left out because a frame was full.
    pub dropped: u64,
    /// Refused because something in them was non-finite or out of range.
    pub invalid: u64,
}

/// The lights of a frame.
#[derive(Serialize, JsonSchema, Clone, Copy, Debug)]
pub struct LightsSeen {
    /// The shadow-casting (or first) directional light.
    pub key: Option<DirLight>,
    /// The second directional light (no shadows).
    pub fill: Option<DirLight>,
    /// Point lights in use.
    pub points: usize,
    /// The default studio rig is used (no `render.Light` entities).
    pub default_rig: bool,
    /// Lights present but not used (over the limits of a frame).
    pub dropped: usize,
}

fn stats_method(app: &mut App) -> Result<StatsResult, ApiError> {
    let frame = current_frame(app);
    let status = app.world.runtime::<RendererStatus>().map(|s| s.clone()).unwrap_or_default();
    let lights = &frame.lights;
    let (dropped, invalid) = app.world.runtime::<Sprites>().map_or((0, 0), |s| (s.dropped_total, s.invalid_total));
    Ok(StatsResult {
        frame: frame.frame,
        tick: frame.tick,
        alpha: frame.alpha,
        auto_camera: frame.auto_camera,
        camera: frame.camera,
        bounds: frame.bounds,
        sprites_total: SpritesLost { dropped, invalid },
        debug_dropped: app.world.runtime::<DebugDraw>().map_or(0, |d| d.dropped),
        lights: LightsSeen {
            key: lights.key,
            fill: lights.fill,
            points: lights.points.len(),
            default_rig: lights.default_rig,
            dropped: lights.dropped,
        },
        hint: (!status.active).then(|| {
            "no GPU renderer attached (nogpu mode): extraction still runs; run with --mode=headless or --mode=windowed for pixels"
                .to_string()
        }),
        renderer: status,
        stats: frame.stats,
    })
}

fn screenshot_method(app: &mut App, p: ScreenshotParams, tok: gv_core::ReplyToken) -> Result<(), ApiError> {
    for (n, v) in [("width", p.width), ("height", p.height)] {
        if let Some(v) = v
            && !(16..=MAX_SCREENSHOT_SIZE).contains(&v)
        {
            return Err(bad(format!("{n} {v} out of range 16..{MAX_SCREENSHOT_SIZE}"), "e.g. {\"width\": 1280, \"height\": 720}"));
        }
    }
    if let Some(path) = &p.path {
        if !path.to_ascii_lowercase().ends_with(".png") {
            return Err(bad(format!("path '{path}' must end in .png"), "e.g. {\"path\": \"shots/frame.png\"}"));
        }
        if cfg!(target_os = "emscripten") {
            return Err(ApiError::unsupported("saving screenshots to a path is not available in the browser")
                .hint("omit 'path'; the reply carries the PNG as base64 in 'data'"));
        }
    }
    if !p.include_data && p.path.is_none() {
        return Err(bad("include_data=false without a path would return nothing", "pass a path, or keep include_data=true"));
    }
    let status = app.world.runtime::<RendererStatus>().map(|s| s.clone()).unwrap_or_default();
    if !status.active {
        return Err(ApiError::unsupported("no renderer is active (nogpu mode): nothing can be rendered").hint(
            "run the engine with --mode=headless (offscreen, no window) or --mode=windowed; render.stats still reports what would be drawn",
        ));
    }
    if status.context_lost {
        return Err(context_lost_error());
    }
    // bounded memory: every queued shot is rendered, read back and encoded at once
    let pixels = |w: Option<u32>, h: Option<u32>| {
        let (w, h) = screenshot_size(Some(&status), w, h);
        w as u64 * h as u64
    };
    let queue = app.world.runtime_or_default::<ScreenshotQueue>();
    let queued: u64 = queue.pending.iter().map(|r| pixels(r.width, r.height)).sum();
    let (n_queued, this) = (queue.pending.len(), pixels(p.width, p.height));
    drop(queue);
    if n_queued >= MAX_PENDING_SCREENSHOTS || queued + this > MAX_PENDING_SCREENSHOT_PIXELS {
        return Err(ApiError::bad_state(format!(
            "too many screenshots pending: {n_queued} requests, {:.1} MPix queued + {:.1} MPix asked (limit {MAX_PENDING_SCREENSHOTS} requests, {:.0} MPix)",
            queued as f64 / 1e6,
            this as f64 / 1e6,
            MAX_PENDING_SCREENSHOT_PIXELS as f64 / 1e6
        ))
        .hint("wait for the pending render.screenshot replies (one rendered frame), or request smaller sizes"));
    }
    app.world.runtime_or_default::<ScreenshotQueue>().pending.push(ScreenshotRequest {
        token: tok,
        width: p.width,
        height: p.height,
        path: p.path,
        include_data: p.include_data,
    });
    Ok(())
}

fn materials_method(_app: &mut App, p: MaterialsParams) -> Result<Value, ApiError> {
    match p.key {
        None => Ok(json!({
            "usage": "material key = \"pm/<id>?k=v&k=v\", e.g. \"pm/steel_painted?tint=#2f6f4f&wear=0.3\"; set it in render.Visual.material",
            "presets": material::PRESETS,
            "params": material::PARAMS.iter().map(|(k, d)| json!({"name": k, "doc": d})).collect::<Vec<_>>(),
        })),
        Some(key) => match material::parse(&key) {
            Ok(m) => Ok(json!({"key": key, "ok": true, "transparent": m.is_transparent(), "resolved_linear": m})),
            Err(e) => Err(ApiError::invalid(format!("material '{}': {}", e.key, e.message)).hint(e.hint)),
        },
    }
}

fn draw_method(app: &mut App, p: DrawParams) -> Result<DrawResult, ApiError> {
    if !(p.seconds.is_finite() && (0.0..=3600.0).contains(&p.seconds)) {
        return Err(bad(format!("seconds {} out of range 0..3600", p.seconds), "0 = next frame only"));
    }
    if p.lines.len() + p.texts.len() + p.sprites.len() > 100_000 {
        return Err(bad("too many items (max 100000 per call)", "split into several calls"));
    }
    for l in &p.lines {
        if l.a.iter().chain(&l.b).any(|v| !v.is_finite()) {
            return Err(bad("line endpoints must be finite", "pass [x, y, z] in metres"));
        }
    }
    // every sprite is checked before anything is kept: one bad sprite refuses the whole call
    let mut sprites: Vec<Sprite> = Vec::with_capacity(p.sprites.len());
    for (i, d) in p.sprites.iter().enumerate() {
        let s = d.sprite();
        if let Err(fault) = s.check() {
            let field = fault.field();
            let got = serde_json::to_value(d).ok().and_then(|v| v.get(field).cloned()).unwrap_or(Value::Null);
            return Err(bad(format!("sprites[{i}].{field} {}", fault.rule()), fault.hint())
                .with("index", json!(i))
                .with("field", json!(field))
                // a non-finite number has no JSON form: it shows as null here
                .with("got", got));
        }
        sprites.push(s);
    }
    let (nl, nt, ns) = (p.lines.len(), p.texts.len(), sprites.len());
    let drawn = |total: Option<(usize, usize, usize)>| DrawResult {
        lines: nl,
        texts: nt,
        sprites: ns,
        total_lines: total.map(|t| t.0),
        total_texts: total.map(|t| t.1),
        total_sprites: total.map(|t| t.2),
        max_lines: MAX_DEBUG_LINES,
        max_texts: MAX_DEBUG_TEXTS,
        max_sprites: MAX_DEBUG_SPRITES,
    };
    // Simulation code (a script's hook, a game system) draws inside a tick. What is live is
    // presentation: it depends on the frames that ran, which a tick must not see. So there the
    // call answers from itself alone: it is never refused for what is live (what does not fit
    // is dropped and counted in render.stats), and its reply has no totals.
    let in_tick = matches!(app.running_stage(), Some(Stage::PreTick | Stage::Tick | Stage::PostTick));
    let tick = app.world.tick;
    let mut dd = app.world.runtime_or_default::<DebugDraw>();
    if in_tick {
        if nt > MAX_DEBUG_TEXTS || ns > MAX_DEBUG_SPRITES {
            return Err(bad(
                format!(
                    "more items in one call than are ever live: {nt} texts (max {MAX_DEBUG_TEXTS}), {ns} sprites (max {MAX_DEBUG_SPRITES})"
                ),
                "draw fewer items",
            ));
        }
        if p.clear {
            dd.clear();
        }
        let until = dd.tick_draws(tick, p.seconds);
        for l in p.lines {
            dd.line_until(l, until);
        }
        for t in p.texts {
            dd.text_until(t, until);
        }
        for s in sprites {
            dd.sprite_until(s, until);
        }
        return Ok(drawn(None));
    }
    // all or nothing: refuse before clearing or adding anything
    let (live_l, live_t, live_s) = if p.clear { (0, 0, 0) } else { (dd.lines.len(), dd.texts.len(), dd.sprites.len()) };
    if live_l + nl > MAX_DEBUG_LINES || live_t + nt > MAX_DEBUG_TEXTS || live_s + ns > MAX_DEBUG_SPRITES {
        return Err(ApiError::bad_state(format!(
            "too many live debug items: {live_l} lines + {nl} new (max {MAX_DEBUG_LINES}), {live_t} texts + {nt} new (max {MAX_DEBUG_TEXTS}), \
             {live_s} sprites + {ns} new (max {MAX_DEBUG_SPRITES})"
        ))
        .with("total_lines", json!(live_l))
        .with("total_texts", json!(live_t))
        .with("total_sprites", json!(live_s))
        .hint("pass clear:true to replace what is drawn, use shorter 'seconds' (0 = one frame), or draw fewer items"));
    }
    if p.clear {
        dd.clear();
    }
    for l in p.lines {
        dd.line(l, p.seconds);
    }
    for t in p.texts {
        dd.text(t, p.seconds);
    }
    for s in sprites {
        dd.sprite(s, p.seconds);
    }
    Ok(drawn(Some((dd.lines.len(), dd.texts.len(), dd.sprites.len()))))
}

/// Ray against the triangles of every drawn instance (object space); nearest hit wins.
fn pick_method(app: &mut App, p: PickParams) -> Result<Value, ApiError> {
    let (w, h) = viewport(app, p.width, p.height);
    if !(p.x.is_finite() && p.y.is_finite()) || p.x < 0.0 || p.y < 0.0 || p.x > w || p.y > h {
        return Err(bad(
            format!("pixel ({}, {}) is outside the {w}x{h} viewport", p.x, p.y),
            "x in 0..width, y in 0..height (top-left origin)",
        ));
    }
    let frame = current_frame(app);
    let ndc = Vec2::new(p.x / w * 2.0 - 1.0, 1.0 - p.y / h * 2.0);
    let (o, d) = frame.camera.ray(ndc, w / h);
    let mut best: Option<(f32, usize)> = None;
    for (i, inst) in frame.instances.iter().enumerate() {
        let mesh = &frame.meshes[inst.mesh as usize].data;
        let wb = crate::frame::Aabb::transformed(&mesh.aabb, &inst.model);
        let Some(t_box) = wb.ray(o, d) else { continue };
        if best.is_some_and(|(bt, _)| t_box > bt) {
            continue;
        }
        let inv: Mat4 = inst.model.inverse();
        let lo = inv.transform_point3(o);
        let ld = inv.transform_vector3(d);
        let sm = &mesh.lods[0][inst.submesh as usize];
        let idx = &mesh.indices[sm.first_index as usize..(sm.first_index + sm.index_count) as usize];
        for t in idx.chunks_exact(3) {
            let v = |k: u32| Vec3::from(mesh.vertices[k as usize].pos);
            if let Some(tl) = ray_tri(lo, ld, v(t[0]), v(t[1]), v(t[2])) {
                // convert local hit back to world distance
                let wp = inst.model.transform_point3(lo + ld * tl);
                let tw = (wp - o).length();
                if best.is_none_or(|(bt, _)| tw < bt) {
                    best = Some((tw, i));
                }
            }
        }
    }
    let Some((t, i)) = best else {
        return Ok(json!({"hit": false, "ray": {"origin": o, "dir": d}}));
    };
    let inst = frame.instances[i];
    let name = app.world.get_cloned::<Name>(inst.entity).map(|n| n.0);
    let vis = app.world.get_cloned::<Visual>(inst.entity);
    Ok(json!({
        "hit": true, "entity": inst.entity, "name": name, "distance": t, "point": o + d * t,
        "mesh": vis.as_ref().map(|v| v.mesh.clone()), "material": vis.map(|v| v.material),
    }))
}

/// Möller–Trumbore, double-sided. Returns the ray parameter.
fn ray_tri(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let (e1, e2) = (b - a, c - a);
    let pv = d.cross(e2);
    let det = e1.dot(pv);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let tv = o - a;
    let u = tv.dot(pv) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let qv = tv.cross(e1);
    let v = d.dot(qv) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(qv) * inv;
    (t > 0.0).then_some(t)
}

fn project_method(app: &mut App, p: ProjectParams) -> Result<Value, ApiError> {
    let (w, h) = viewport(app, p.width, p.height);
    let frame = current_frame(app);
    let proj = |pt: Vec3| match frame.camera.project(pt, w, h) {
        Some((px, depth)) => {
            json!({"world": pt, "pixel": [px.x, px.y], "depth": depth, "on_screen": px.x >= 0.0 && px.y >= 0.0 && px.x <= w && px.y <= h})
        }
        None => json!({"world": pt, "pixel": Value::Null, "on_screen": false}),
    };
    let mut out: Vec<Value> = p.points.iter().map(|q| proj(Vec3::from(*q))).collect();
    for e in &p.entities {
        let Some(inst) = frame.instances.iter().find(|i| i.entity == *e) else {
            if let Some(m) = frame.stats.missing.iter().find(|m| m.entity == *e && m.hint.is_some()) {
                return Err(ApiError::not_found("drawn entity", e)
                    .with("mesh", json!(m.mesh))
                    .with("error", json!(m.state))
                    .hint(format!("its mesh failed: {}", m.hint.as_deref().unwrap_or_default())));
            }
            return Err(ApiError::not_found("drawn entity", e)
                .hint("only entities with a visible render.Visual whose mesh is loaded can be projected"));
        };
        let mut v = proj(inst.model.w_axis.truncate());
        v["entity"] = json!(e);
        out.push(v);
    }
    Ok(json!({"width": w, "height": h, "points": out}))
}

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "render.camera",
        spec("render", "Get or set the active camera (spawns one if needed); fit=true frames all visible parts")
            .mutates()
            .example(json!({"projection": {"perspective": {"fov_y": 0.6}}, "position": [0, 1, 10], "target": [0, 0, 0], "fit": true})),
        camera_method,
    );
    api.add(
        "render.settings",
        spec("render", "Get or set look settings (backdrop, grid, ambient, exposure, shadows, msaa); not simulation state")
            .mutates()
            .example(json!({"backdrop_color": [0.2, 0.22, 0.25], "shadow_softness": 2.0})),
        settings_method,
    );
    api.add(
        "render.debug",
        spec("render", "Toggle debug overlays: stats text, aabbs, names, origins, lights, camera, physics (collider outlines)")
            .mutates()
            .example(json!({"aabbs": true, "names": true})),
        debug_method,
    );
    api.add(
        "render.stats",
        spec("render", "What is drawn: instances, batches, triangles, sprites, missing meshes, material errors, camera, GPU status")
            .host()
            .returns::<StatsResult>()
            .example(json!({})),
        |app, _: NoParams| stats_method(app),
    );
    api.add_deferred(
        "render.screenshot",
        spec("render", "Render a PNG (base64 in 'data', optionally saved to 'path'); replies after the next rendered frame")
            .example(json!({"width": 1280, "height": 720})),
        screenshot_method,
    );
    api.add(
        "render.materials",
        spec("render", "List procedural material presets + params, or validate one key {key}")
            .example(json!({"key": "pm/steel_painted?tint=#2f6f4f&wear=0.3"})),
        materials_method,
    );
    api.add("render.prims", spec("render", "List built-in primitive meshes (builtin:/prim/<name>?k=v) and their parameters"), |_, _: NoParams| {
        Ok(json!({
            "usage": "render.Visual.mesh = \"builtin:/prim/<name>\" or \"builtin:/prim/<name>?k=v&k=v\" (generated on first use)",
            "prims": prim::PRIMS.iter().map(|(n, p, s)| json!({"name": n, "path": format!("{}{n}", prim::PREFIX), "params": p, "summary": s})).collect::<Vec<_>>(),
        }))
    });
    api.add(
        "render.draw",
        spec("render", "Draw debug lines, text and unlit sprites (dot, puff, spark) in world space for N seconds (0 = one frame)")
            .mutates()
            .returns::<DrawResult>()
            .example(json!({
                "lines": [{"a": [0, 0, 0], "b": [1, 1, 0], "color": [1, 0, 0, 1]}],
                "texts": [{"pos": [0, 1, 0], "text": "pivot"}],
                "sprites": [{"pos": [0, 0, 0.01], "half_length": 0.02, "half_width": 0.004, "axis": [1, 1], "shape": "spark", "color": [8, 4, 1, 1], "blend": "add"}],
                "seconds": 2
            })),
        draw_method,
    );
    api.add(
        "render.pick",
        spec("render", "Which entity is under pixel (x, y)? Exact ray/triangle test against drawn meshes")
            .host()
            .example(json!({"x": 640, "y": 360})),
        pick_method,
    );
    api.add(
        "render.project",
        spec("render", "World points / entity origins → pixel coordinates (top-left origin) for the current camera")
            .host()
            .example(json!({"points": [[0, 0, 0]], "entities": ["3v0"]})),
        project_method,
    );
}
