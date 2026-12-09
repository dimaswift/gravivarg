//! Unlit sprites: small camera-facing (or axis-aligned) quads whose shape is computed in the
//! fragment shader. They are presentation only: nothing here is a component or a resource of
//! the world, and no state hash depends on them.
//!
//! - [`Sprite`] is what a feeder gives: a place, two half sizes, an optional axis, a shape, a
//!   colour, a blend and a render layer.
//! - [`Sprites`] is the runtime resource that holds the sprites of the coming frame. Feeders
//!   only add to it (`feed`, `push`); the frame boundary is the only thing that empties it.
//! - `render.draw` keeps its sprites with its lines and texts in
//!   [`DebugDraw`](crate::settings::DebugDraw), with their lifetime rule.
//! - The extraction puts both into [`RenderFrame::sprites`](crate::RenderFrame) as
//!   [`SpriteInstance`]s (the GPU layout, [`SPRITE_FLOATS`] floats each), sorted back to front.
//!
//! docs/systems/render.md ("Sprites") has the whole contract.
use crate::{frame::CameraFrame, settings::DebugDraw};
use gv_core::{App, JsonSchema};
use serde::{Deserialize, Serialize};

/// Sprites in one frame at most; what is fed beyond is dropped and counted.
pub const MAX_SPRITES: usize = 16_384;
/// Live `render.draw` sprites at most (they take their room in the frame first).
pub const MAX_DEBUG_SPRITES: usize = MAX_SPRITES;
/// Floats per sprite in the GPU instance buffer (3 x vec4, see [`SpriteInstance`]).
pub const SPRITE_FLOATS: usize = 12;
/// Largest half length or half width in metres.
pub const MAX_SPRITE_HALF: f32 = 1000.0;
/// Largest distance of a sprite's centre from the origin along any axis, in metres.
pub const MAX_SPRITE_COORD: f32 = 1.0e6;
/// Largest colour component (linear; above 1 is brighter than white).
pub const MAX_SPRITE_RGB: f32 = 16.0;
/// Render layers are 0..=31, as for `render.Visual`.
pub const MAX_SPRITE_LAYER: u8 = 31;

/// What a sprite looks like inside its quad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpriteShape {
    /// A disc (a capsule when the half sizes differ) with a soft edge of about a pixel.
    #[default]
    Dot,
    /// Round, falling off smoothly to nothing at the rim.
    Puff,
    /// A streak with round ends: brightest at its head (the +axis end), fading towards its
    /// tail and its sides.
    Spark,
}

impl SpriteShape {
    /// The shape id in the GPU layout.
    pub fn id(self) -> f32 {
        match self {
            SpriteShape::Dot => 0.0,
            SpriteShape::Puff => 1.0,
            SpriteShape::Spark => 2.0,
        }
    }
}

/// How a sprite is combined with what is behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpriteBlend {
    /// Covers what is behind it by its alpha (smoke, dust, chips).
    #[default]
    Alpha,
    /// Adds its light, rgb x alpha (sparks, glows).
    Add,
}

/// One sprite as a feeder gives it. Valid when [`Sprite::check`] says so; anything else is
/// dropped and counted, never drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprite {
    /// Centre in the world, metres (each coordinate within ±[`MAX_SPRITE_COORD`]).
    pub pos: [f32; 3],
    /// Half length in metres (0..=[`MAX_SPRITE_HALF`]): along `axis`, or along the camera's
    /// right without one. A sprite without area (a half size of 0) is valid and draws nothing.
    pub half_length: f32,
    /// Half width in metres (0..=[`MAX_SPRITE_HALF`]).
    pub half_width: f32,
    /// Direction in the world's XY plane that the length runs along (streaks, beams); any
    /// length but zero. Without it the sprite faces the camera with no roll.
    pub axis: Option<[f32; 2]>,
    pub shape: SpriteShape,
    /// Linear RGBA: rgb 0..=[`MAX_SPRITE_RGB`] (above 1 is brighter than white and saturates
    /// through the tone map), a 0..=1.
    pub color: [f32; 4],
    pub blend: SpriteBlend,
    /// Render layer 0..=31: a camera draws the layers of its mask, as for `render.Visual`.
    pub layer: u8,
}

impl Default for Sprite {
    /// A white round dot of 5 mm radius at the origin.
    fn default() -> Self {
        Sprite {
            pos: [0.0; 3],
            half_length: 0.005,
            half_width: 0.005,
            axis: None,
            shape: SpriteShape::Dot,
            color: [1.0; 4],
            blend: SpriteBlend::Alpha,
            layer: 0,
        }
    }
}

/// Why a sprite is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpriteFault {
    Pos,
    HalfLength,
    HalfWidth,
    Axis,
    Color,
    Layer,
}

impl SpriteFault {
    /// The field at fault, as `render.draw` names it.
    pub fn field(self) -> &'static str {
        match self {
            SpriteFault::Pos => "pos",
            SpriteFault::HalfLength => "half_length",
            SpriteFault::HalfWidth => "half_width",
            SpriteFault::Axis => "axis",
            SpriteFault::Color => "color",
            SpriteFault::Layer => "layer",
        }
    }
    /// What the field has to be.
    pub fn rule(self) -> &'static str {
        match self {
            SpriteFault::Pos => "must be finite, each coordinate within ±1e6 m",
            SpriteFault::HalfLength | SpriteFault::HalfWidth => "must be 0..1000 m",
            SpriteFault::Axis => "must be a finite direction [x, y] that is not zero",
            SpriteFault::Color => "must be linear RGBA with rgb 0..16 and a 0..1",
            SpriteFault::Layer => "must be 0..31",
        }
    }
    /// What to pass instead.
    pub fn hint(self) -> &'static str {
        match self {
            SpriteFault::Pos => "pass [x, y, z] in world metres",
            SpriteFault::HalfLength | SpriteFault::HalfWidth => "half sizes are metres: 0.002 is a 4 mm sprite",
            SpriteFault::Axis => "e.g. [1, 0]; leave the axis out for a sprite that faces the camera",
            SpriteFault::Color => "e.g. [1, 0.5, 0.1, 1]; rgb above 1 (up to 16) is brighter than white, alpha stays within 0..1",
            SpriteFault::Layer => "layers are the bits of render.Camera.layers: 0..31",
        }
    }
}

fn in_range(v: f32, lo: f32, hi: f32) -> bool {
    // false for NaN
    v >= lo && v <= hi
}

impl Sprite {
    /// Is every field finite and in range?
    pub fn check(&self) -> Result<(), SpriteFault> {
        if !self.pos.iter().all(|v| in_range(*v, -MAX_SPRITE_COORD, MAX_SPRITE_COORD)) {
            return Err(SpriteFault::Pos);
        }
        if !in_range(self.half_length, 0.0, MAX_SPRITE_HALF) {
            return Err(SpriteFault::HalfLength);
        }
        if !in_range(self.half_width, 0.0, MAX_SPRITE_HALF) {
            return Err(SpriteFault::HalfWidth);
        }
        if let Some(a) = self.axis
            && unit_axis(a).is_none()
        {
            return Err(SpriteFault::Axis);
        }
        if !self.color[..3].iter().all(|v| in_range(*v, 0.0, MAX_SPRITE_RGB)) || !in_range(self.color[3], 0.0, 1.0) {
            return Err(SpriteFault::Color);
        }
        if self.layer > MAX_SPRITE_LAYER {
            return Err(SpriteFault::Layer);
        }
        Ok(())
    }

    /// The GPU form of a valid sprite.
    pub fn instance(&self) -> SpriteInstance {
        let [r, g, b, a] = self.color;
        // the shader tells the blends apart by the alpha: 0 = additive, with the strength
        // already in the colour; an alpha sprite with no alpha adds black, which is nothing
        let color = match self.blend {
            SpriteBlend::Add => [r * a, g * a, b * a, 0.0],
            SpriteBlend::Alpha if a > 0.0 => [r, g, b, a],
            SpriteBlend::Alpha => [0.0; 4],
        };
        SpriteInstance {
            pos: self.pos,
            half_length: self.half_length,
            axis: self.axis.and_then(unit_axis).unwrap_or([0.0, 0.0]),
            half_width: self.half_width,
            shape: self.shape.id(),
            color,
        }
    }
}

/// `a` as a unit vector; None when it is not finite or has no length.
fn unit_axis(a: [f32; 2]) -> Option<[f32; 2]> {
    // f64: the square of any finite f32 neither overflows nor underflows
    let (x, y) = (a[0] as f64, a[1] as f64);
    let len = (x * x + y * y).sqrt();
    if !(len.is_finite() && len > 0.0) {
        return None;
    }
    Some([(x / len) as f32, (y / len) as f32])
}

/// One sprite as the GPU gets it: [`SPRITE_FLOATS`] floats, three `vec4` instance attributes.
/// gv_gfx uploads a slice of these as it is.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpriteInstance {
    /// Centre in the world (metres).
    pub pos: [f32; 3],
    /// Half length (metres).
    pub half_length: f32,
    /// Unit direction of the length in the world's XY plane; [0, 0] = face the camera.
    pub axis: [f32; 2],
    /// Half width (metres).
    pub half_width: f32,
    /// 0 dot, 1 puff, 2 spark.
    pub shape: f32,
    /// Additive: [r·a, g·a, b·a, 0]. Alpha blended: [r, g, b, a] with a > 0.
    pub color: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<SpriteInstance>() == SPRITE_FLOATS * 4);

impl SpriteInstance {
    pub fn additive(&self) -> bool {
        self.color[3] <= 0.0
    }
}

/// What one feeder gave for the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SpriteFeeder {
    pub name: &'static str,
    /// Sprites taken.
    pub fed: usize,
    /// Sprites refused because the frame was full ([`MAX_SPRITES`]).
    pub dropped: usize,
    /// Sprites refused because something in them was non-finite or out of range.
    pub invalid: usize,
}

/// The sprites of the coming frame (runtime; never simulation state).
///
/// **Feeding.** A feeder (the game's particles, a marker system, ...) adds its sprites in every
/// frame, in a `Frame` system that runs before `render.extract` (order < 0), under its own name:
/// `sprites.feed("effect").push(sprite)`. Feeding only appends, so feeders never wipe each
/// other's sprites.
///
/// **The frame boundary.** The `render.extract` system draws what was fed and marks the list
/// as drawn. The first sprite fed after that starts a new list, and a frame that begins with
/// a list that is still marked (nobody fed since) empties it first. So a sprite is drawn in one
/// frame, the sprites of a feeder that stopped feeding are gone from the next frame on, and
/// between two frames the list is what the last frame drew (`render.stats` reports it).
///
/// At most [`MAX_SPRITES`] are kept; more, and sprites that fail [`Sprite::check`], are dropped
/// and counted per feeder and in the totals.
#[derive(Debug, Default)]
pub struct Sprites {
    list: Vec<Sprite>,
    feeders: Vec<SpriteFeeder>,
    /// A frame has drawn `list`: the next feed starts over.
    drawn: bool,
    /// Sprites dropped since startup because a frame was full.
    pub dropped_total: u64,
    /// Sprites refused since startup because they were non-finite or out of range.
    pub invalid_total: u64,
}

impl Sprites {
    fn start_over(&mut self) {
        self.list.clear();
        self.feeders.clear();
        self.drawn = false;
    }

    /// Add sprites under the name `feeder`.
    pub fn feed(&mut self, feeder: &'static str) -> SpriteFeed<'_> {
        if self.drawn {
            self.start_over();
        }
        let slot = match self.feeders.iter().position(|f| f.name == feeder) {
            Some(i) => i,
            None => {
                self.feeders.push(SpriteFeeder { name: feeder, ..SpriteFeeder::default() });
                self.feeders.len() - 1
            }
        };
        SpriteFeed { sprites: self, slot }
    }

    /// Add one sprite under the name `feeder`. False when it was dropped (invalid, or the frame
    /// is full).
    pub fn push(&mut self, feeder: &'static str, sprite: Sprite) -> bool {
        self.feed(feeder).push(sprite)
    }

    /// The sprites of the coming frame (or of the last one, while nobody has fed since), in
    /// feeding order.
    pub fn sprites(&self) -> &[Sprite] {
        &self.list
    }
    pub fn len(&self) -> usize {
        self.list.len()
    }
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
    /// Who fed what, in the order of their first sprite.
    pub fn feeders(&self) -> &[SpriteFeeder] {
        &self.feeders
    }

    /// Start of a frame's extraction (the `render.extract` system calls it): a list that the
    /// last frame drew and nobody fed since is stale.
    pub fn begin_frame(&mut self) {
        if self.drawn {
            self.start_over();
        }
    }

    /// End of a frame's extraction: the list was drawn. `dropped_in_frame` is what the frame
    /// had to leave out beyond what was refused when feeding.
    pub fn end_frame(&mut self, dropped_in_frame: usize) {
        self.drawn = true;
        self.dropped_total += dropped_in_frame as u64;
    }
}

/// Adds sprites for one feeder (from [`Sprites::feed`]).
pub struct SpriteFeed<'a> {
    sprites: &'a mut Sprites,
    slot: usize,
}

impl SpriteFeed<'_> {
    /// Add a sprite. False when it was dropped: invalid, or the frame is full.
    pub fn push(&mut self, sprite: Sprite) -> bool {
        let s = &mut *self.sprites;
        let f = &mut s.feeders[self.slot];
        if sprite.check().is_err() {
            f.invalid += 1;
            s.invalid_total += 1;
            return false;
        }
        if s.list.len() >= MAX_SPRITES {
            f.dropped += 1;
            s.dropped_total += 1;
            return false;
        }
        f.fed += 1;
        s.list.push(sprite);
        true
    }

    /// Add several; returns how many were taken.
    pub fn extend(&mut self, sprites: impl IntoIterator<Item = Sprite>) -> usize {
        sprites.into_iter().filter(|s| self.push(*s)).count()
    }
}

/// The name `render.draw`'s sprites are counted under.
pub const DRAW_FEEDER: &str = "render.draw";

/// The sprite counts of a frame (`render.stats` → `stats.sprites`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SpriteStats {
    /// Sprites in the frame: what the GPU side draws.
    pub drawn: usize,
    /// Sprites on a layer the frame's camera does not show.
    pub hidden: usize,
    /// Sprites left out because the frame was full.
    pub dropped: usize,
    /// Sprites refused because something in them was non-finite or out of range.
    pub invalid: usize,
    /// The most a frame holds.
    pub max: usize,
    /// Who fed the frame, in feeding order; `render.draw`'s live sprites come last.
    pub feeders: Vec<SpriteFeeder>,
}

/// The sprites of a frame seen through `camera`: those on its layers, at most [`MAX_SPRITES`]
/// (the live `render.draw` sprites take their room first, what the feeders gave fills the
/// rest in feeding order), sorted back to front by their depth along the view direction.
/// Sprites at the same depth keep their order (feeders in feeding order, then `render.draw`'s
/// in the order they were submitted), so the same input gives the same list. Reads the runtime
/// resources and changes nothing.
pub fn extract(app: &App, camera: &CameraFrame) -> (Vec<SpriteInstance>, SpriteStats) {
    let fed = app.world.runtime::<Sprites>();
    let draw = app.world.runtime::<DebugDraw>();
    let fed_list: &[Sprite] = fed.as_deref().map_or(&[], |s| s.sprites());
    // (what a tick drew for one frame is in the picture of the world as that tick left it)
    let tick = app.world.tick;
    let draw_list: Vec<&Sprite> =
        draw.as_deref().map_or_else(Vec::new, |d| d.sprites.iter().filter(|(_, u)| DebugDraw::shows(*u, tick)).map(|(s, _)| s).collect());
    let mut stats = SpriteStats { max: MAX_SPRITES, ..SpriteStats::default() };
    if let Some(s) = fed.as_deref() {
        stats.feeders.extend_from_slice(s.feeders());
        stats.dropped = s.feeders().iter().map(|f| f.dropped).sum();
        stats.invalid = s.feeders().iter().map(|f| f.invalid).sum();
    }
    if !draw_list.is_empty() {
        stats.feeders.push(SpriteFeeder { name: DRAW_FEEDER, fed: draw_list.len(), dropped: 0, invalid: 0 });
    }
    if fed_list.is_empty() && draw_list.is_empty() {
        return (Vec::new(), stats);
    }
    let shown = |s: &Sprite| camera.layers & (1u32 << s.layer.min(MAX_SPRITE_LAYER)) != 0;
    let draw_shown = draw_list.iter().filter(|s| shown(s)).count().min(MAX_SPRITES);
    let room = MAX_SPRITES - draw_shown;
    // depth along the view direction: the third row of the view matrix, negated
    let view = camera.view();
    let row = view.row(2);
    let depth = |s: &Sprite| -(row.x * s.pos[0] + row.y * s.pos[1] + row.z * s.pos[2] + row.w);
    let mut picked: Vec<&Sprite> = Vec::with_capacity((fed_list.len() + draw_list.len()).min(MAX_SPRITES));
    for s in fed_list {
        if !shown(s) {
            stats.hidden += 1;
        } else if picked.len() >= room {
            stats.dropped += 1;
        } else {
            picked.push(s);
        }
    }
    for s in draw_list {
        if !shown(s) {
            stats.hidden += 1;
        } else if picked.len() >= MAX_SPRITES {
            stats.dropped += 1;
        } else {
            picked.push(s);
        }
    }
    // (depth, place in the input): far first, equal depths in input order. The place makes the
    // order total, so an unstable sort gives the stable result.
    let mut keys: Vec<(f32, u32)> = picked.iter().enumerate().map(|(i, s)| (depth(s), i as u32)).collect();
    keys.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let out: Vec<SpriteInstance> = keys.iter().map(|k| picked[k.1 as usize].instance()).collect();
    stats.drawn = out.len();
    (out, stats)
}

/// One sprite of `render.draw`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DrawSprite {
    /// Centre [x, y, z] in world metres (each coordinate within ±1e6).
    pub pos: [f32; 3],
    /// Half length in metres, 0..1000: along `axis`, or along the camera's right without one.
    pub half_length: f32,
    /// Half width in metres, 0..1000 (default: the half length, a round sprite).
    #[serde(default)]
    pub half_width: Option<f32>,
    /// Direction [x, y] in the world's XY plane that the length runs along (streaks, beams);
    /// any length but zero. Without it the sprite faces the camera with no roll.
    #[serde(default)]
    pub axis: Option<[f32; 2]>,
    /// "dot" (a disc, or a capsule when the half sizes differ, with a soft edge of about a
    /// pixel; the default), "puff" (round, falling off smoothly to nothing at the rim) or
    /// "spark" (a streak with round ends: brightest at its head, the +axis end, fading towards
    /// its tail and its sides).
    #[serde(default)]
    pub shape: SpriteShape,
    /// Linear RGBA (default white): rgb 0..16 (above 1 is brighter than white and saturates
    /// through the tone map), a 0..1.
    #[serde(default = "white")]
    pub color: [f32; 4],
    /// "alpha" (covers what is behind it by its alpha; the default) or "add" (adds its light,
    /// rgb x a).
    #[serde(default)]
    pub blend: SpriteBlend,
    /// Render layer 0..31 (default 0): a camera draws the layers of its mask, as for
    /// render.Visual.
    #[serde(default)]
    pub layer: u8,
}

fn white() -> [f32; 4] {
    [1.0; 4]
}

impl DrawSprite {
    pub fn sprite(&self) -> Sprite {
        Sprite {
            pos: self.pos,
            half_length: self.half_length,
            half_width: self.half_width.unwrap_or(self.half_length),
            axis: self.axis,
            shape: self.shape,
            color: self.color,
            blend: self.blend,
            layer: self.layer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gpu_form_tells_the_blends_apart_by_alpha() {
        let s = Sprite { color: [8.0, 4.0, 1.0, 0.5], blend: SpriteBlend::Add, ..Sprite::default() };
        assert_eq!(s.instance().color, [4.0, 2.0, 0.5, 0.0]);
        assert!(s.instance().additive());
        let s = Sprite { color: [0.2, 0.3, 0.4, 0.5], ..Sprite::default() };
        assert_eq!(s.instance().color, [0.2, 0.3, 0.4, 0.5]);
        assert!(!s.instance().additive());
        // an alpha sprite without alpha must not turn into an additive one of its colour
        let s = Sprite { color: [1.0, 1.0, 1.0, 0.0], ..Sprite::default() };
        assert_eq!(s.instance().color, [0.0; 4]);
    }

    #[test]
    fn the_axis_is_normalised_whatever_its_length() {
        for a in [[3.0, 4.0], [3.0e-20, 4.0e-20], [3.0e30, 4.0e30]] {
            let s = Sprite { axis: Some(a), ..Sprite::default() };
            assert_eq!(s.check(), Ok(()), "{a:?}");
            let u = s.instance().axis;
            assert!((u[0] - 0.6).abs() < 1e-6 && (u[1] - 0.8).abs() < 1e-6, "{a:?} -> {u:?}");
        }
        assert_eq!(Sprite::default().instance().axis, [0.0, 0.0]);
        for a in [[0.0, 0.0], [f32::NAN, 1.0], [f32::INFINITY, 0.0], [0.0, -0.0]] {
            assert_eq!(Sprite { axis: Some(a), ..Sprite::default() }.check(), Err(SpriteFault::Axis), "{a:?}");
        }
    }

    #[test]
    fn checks_name_the_field() {
        let ok = Sprite::default();
        assert_eq!(ok.check(), Ok(()));
        let cases = [
            (Sprite { pos: [0.0, f32::NAN, 0.0], ..ok }, SpriteFault::Pos),
            (Sprite { pos: [2.0e6, 0.0, 0.0], ..ok }, SpriteFault::Pos),
            (Sprite { half_length: -0.001, ..ok }, SpriteFault::HalfLength),
            (Sprite { half_length: f32::INFINITY, ..ok }, SpriteFault::HalfLength),
            (Sprite { half_width: 1000.5, ..ok }, SpriteFault::HalfWidth),
            (Sprite { half_width: f32::NAN, ..ok }, SpriteFault::HalfWidth),
            (Sprite { color: [16.5, 0.0, 0.0, 1.0], ..ok }, SpriteFault::Color),
            (Sprite { color: [1.0, -0.1, 0.0, 1.0], ..ok }, SpriteFault::Color),
            (Sprite { color: [1.0, 1.0, 1.0, 1.5], ..ok }, SpriteFault::Color),
            (Sprite { color: [1.0, 1.0, f32::NAN, 1.0], ..ok }, SpriteFault::Color),
            (Sprite { layer: 32, ..ok }, SpriteFault::Layer),
        ];
        for (s, fault) in cases {
            assert_eq!(s.check(), Err(fault), "{s:?}");
            assert!(!fault.rule().is_empty() && !fault.hint().is_empty() && !fault.field().is_empty());
        }
        // the edges of the ranges are in
        let edge =
            Sprite { pos: [1.0e6, -1.0e6, 0.0], half_length: 0.0, half_width: 1000.0, color: [16.0, 0.0, 16.0, 1.0], layer: 31, ..ok };
        assert_eq!(edge.check(), Ok(()));
    }
}
