//! The hint on a strained connector (docs/systems/joint.md, "How near it is to breaking"): a
//! connector whose load is past [`HINT_FROM`] of a limit, or that is bending, glows at its point,
//! amber at half a limit and red at the limit, so a player sees what is about to give before
//! anything is selected. A hint, not a meter: the inspector's gauge says how much
//! (`joint.info`'s `stress.strain`, the same number).
//!
//! Presentation only: the Frame system `joint.strain` feeds sprites (gv_render) and writes
//! nothing to the world, so no state hash depends on it. Without a renderer (nogpu) nothing is
//! computed; with one it looks at each connector that has a `joint.Stress` (a world without
//! one costs a look at an empty store) and draws only those in the camera's view. A frame in
//! which nothing they are made from was written (stasis, nobody editing, the camera still)
//! draws the last frame's hints again without looking ([`HintCache`]).
use super::stress::{Bending, Stress, kind_of, strain};
use crate::build::{self, Anchor, layer_z};
use gv_core::{App, Entity, World};
use gv_engine::view::{PlaneView, active_camera_view};
use gv_render::{RendererStatus, Sprite, SpriteBlend, SpriteShape, Sprites};

/// A connector is hinted from this share of a limit on (`strain`), and bending at any share.
pub const HINT_FROM: f32 = 0.5;
/// Frame order of `joint.strain`: before `render.extract` (0).
pub const ORDER_HINT: i32 = -12;
/// The sprites are counted under this feeder (`render.stats`).
pub const FEEDER: &str = "joint.strain";
/// How far in front of its layer's plane a hint is drawn, m: in front of a weld's bead, a
/// screw's head and a pin (the marks sit 3 and 4 mm in front).
pub const HINT_DEPTH: f32 = 0.0045;
/// How far in front of its layer's plane the halo is drawn, m: behind a weld's bead (3 mm), so
/// the bead shows on it.
pub const HALO_DEPTH: f32 = 0.0025;
/// Its radius, m, at [`HINT_FROM`] and at the limit.
pub const HINT_RADIUS: [f32; 2] = [0.003, 0.0045];
/// A point is in view when its normalized screen position is within this much of the screen.
const VIEW_MARGIN: f32 = 0.05;

/// One connector shown as strained.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hint {
    pub connector: Entity,
    /// Where it is drawn: world [x, y, z] m.
    pub pos: [f32; 3],
    /// Its `strain` (`joint.info` `stress.strain`).
    pub strain: f32,
    /// It bent in its last solved tick.
    pub bending: bool,
}

/// The connectors drawn as strained now, by entity: those with a `joint.Stress` at
/// [`HINT_FROM`] of a limit or more, or bending, whose point is in the active camera's view
/// (`aspect`: the view's width / height). None without a camera.
pub fn hints(world: &World, aspect: f32) -> Vec<Hint> {
    let strained: Vec<(Entity, f32, bool)> = {
        let stresses = world.store::<Stress>();
        if stresses.is_empty() {
            return Vec::new();
        }
        stresses
            .iter()
            .filter_map(|(c, s)| {
                let x = strain(s, kind_of(world, c));
                let bending = world.get::<Bending>(c).is_some_and(|b| b.still == 0);
                (x >= HINT_FROM || bending).then_some((c, x, bending))
            })
            .collect()
    };
    if strained.is_empty() {
        return Vec::new();
    }
    let Some((_, view)) = active_camera_view(world) else { return Vec::new() };
    let mut out = Vec::new();
    for (c, x, bending) in strained {
        let Some((p, layer)) = point(world, c) else { continue };
        let z = layer_z(layer) + HINT_DEPTH;
        let seen = view.plane_to_screen_z(p, aspect, z).is_some_and(|s| s.iter().all(|v| (-VIEW_MARGIN..=1.0 + VIEW_MARGIN).contains(v)));
        if seen {
            out.push(Hint { connector: c, pos: [p[0], p[1], z], strain: x, bending });
        }
    }
    out
}

/// Where connector `c` holds and the layer it is drawn on: a pin's point on its layer; a
/// fastener's point on its first body, on the front one of its two bodies' layers.
fn point(world: &World, c: Entity) -> Option<([f32; 2], i32)> {
    if let Some(a) = world.get::<Anchor>(c) {
        return build::pin_pos(world, &a).map(|p| (p, a.layer));
    }
    let p = build::joint_point(world, c)?;
    let j = world.get::<gv_physics::Joint>(c)?;
    let layer = [j.a, j.b].iter().filter_map(|e| world.get::<gv_physics::DepthLayer>(*e).map(|l| l.index)).max().unwrap_or(0);
    (p[0].is_finite() && p[1].is_finite()).then_some((p, layer))
}

/// What a hint looks like: a halo that covers what is behind it (it reads on the bright board
/// as on a dark part), amber at [`HINT_FROM`] turning red at the limit, and an additive glow on
/// the connector's point, both larger towards the limit (a bending connector at least half way).
pub fn sprites(h: &Hint) -> [Sprite; 2] {
    let mut t = ((h.strain - HINT_FROM) / (1.0 - HINT_FROM)).clamp(0.0, 1.0);
    if h.bending {
        t = t.max(0.5);
    }
    let lerp = |a: f32, b: f32| a + (b - a) * t;
    let r = lerp(HINT_RADIUS[0], HINT_RADIUS[1]);
    // Linear RGB: amber (1, 0.35, 0.02) to red (0.85, 0.02, 0.01).
    let halo = Sprite {
        pos: [h.pos[0], h.pos[1], h.pos[2] - HINT_DEPTH + HALO_DEPTH],
        half_length: r * 1.6,
        half_width: r * 1.6,
        axis: None,
        shape: SpriteShape::Puff,
        color: [lerp(1.0, 0.85), lerp(0.35, 0.02), lerp(0.02, 0.01), lerp(0.6, 0.9)],
        blend: SpriteBlend::Alpha,
        layer: 0,
    };
    let glow = lerp(1.2, 2.4);
    let core = Sprite {
        pos: h.pos,
        half_length: r * 0.8,
        half_width: r * 0.8,
        axis: None,
        shape: SpriteShape::Puff,
        color: [glow, lerp(0.5, 0.08) * glow, lerp(0.08, 0.03) * glow, lerp(0.5, 0.8)],
        blend: SpriteBlend::Add,
        layer: 0,
    };
    [halo, core]
}

/// The hints of the last frame and what they were made from (host state: never saved or
/// hashed).
#[derive(Default, Debug)]
pub struct HintCache {
    key: Option<Made>,
    hints: Vec<Hint>,
    /// How many times the hints were looked for anew (the test that a frame at rest does not
    /// look again reads it).
    pub made: u64,
}

/// What a frame's hints are made from: the write versions (`World::store_version`) of every
/// column [`hints`] reads, the camera's view and the aspect.
#[derive(PartialEq, Debug)]
struct Made {
    versions: [u64; 7],
    view: Option<PlaneView>,
    aspect: f32,
}

impl Made {
    fn of(world: &World, aspect: f32) -> Made {
        use gv_physics::{DepthLayer, Joint};
        Made {
            versions: [
                world.store_version::<Stress>(),
                world.store_version::<Bending>(),
                world.store_version::<build::Fastener>(),
                world.store_version::<Anchor>(),
                world.store_version::<Joint>(),
                world.store_version::<gv_core::Transform2D>(),
                world.store_version::<DepthLayer>(),
            ],
            view: active_camera_view(world).map(|(_, view)| view),
            aspect,
        }
    }
}

/// The hints now ([`hints`] at the editor's aspect), or the last frame's when nothing they are
/// made from has been written since.
pub fn current(app: &mut App) -> Vec<Hint> {
    if app.world.store::<Stress>().is_empty() {
        return Vec::new();
    }
    let aspect = crate::editor::aspect(app);
    let made = Made::of(&app.world, aspect);
    if let Some(c) = app.world.runtime::<HintCache>()
        && c.key.as_ref() == Some(&made)
    {
        return c.hints.clone();
    }
    let found = hints(&app.world, aspect);
    let mut c = app.world.runtime_or_default::<HintCache>();
    c.key = Some(made);
    c.hints = found.clone();
    c.made += 1;
    found
}

/// Frame [`ORDER_HINT`]: the hints of this frame become sprites. Without a renderer nothing is
/// computed.
pub(super) fn feed_system(app: &mut App) {
    if !app.world.runtime::<RendererStatus>().is_some_and(|s| s.active) {
        return;
    }
    let found = current(app);
    if found.is_empty() {
        return;
    }
    let mut frame = app.world.runtime_or_default::<Sprites>();
    frame.feed(FEEDER).extend(found.iter().flat_map(sprites));
}
