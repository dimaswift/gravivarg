//! Ghost hands: one per player, driven only by `input.Players` (docs/systems/workshop.md).
//!
//! A hand is a ghost that follows its player's cursor on a depth layer. While the player holds
//! `materialize` it is a physical body (mass, inertia, a circle collider on its layer) pulled
//! toward the cursor by a force-limited spring, so it pushes, pulls and throws. It refuses to
//! materialize inside a collider of its layer. A solid hand holding `grab` grips the nearest
//! body it touches (fixed joint), or the host of the nearest anchor pin of its layer (revolute
//! joint at the pin: the adjacent layer, dragged by the pin; the hand goes onto the pin, or as
//! near to it as it fits).
//!
//! Controls (held): `materialize`, `grab`. Actions (one tick): `hop` ±1 (change layer, taking
//! the gripped group along), `scroll` ±n (wheel movement: one gesture is one hop), `snap` ±1 (send the gripped group to the adjacent layer and let
//! go), `turn` ±n (rotate the grip by n × 15°), `use` (apply the gripped tool, or switch the
//! motor pin under the hand), `spawn` (text = catalog kind, at the hand), `delete` (the gripped
//! part, or the connector under the hand).
//!
//! All of it arrives through the deterministic input path (`input.player`, the device binder,
//! or a network peer): record + replay reproduces the same state hash. The `hand.*` API methods
//! only queue player input.
use crate::build::{self, BOUNDS, LAYER_SPACING, MAX_LAYER, MIN_LAYER, PIN_REACH, dist, to_local};
use gv_core::{
    ApiError, App, Component, Deserialize, Entity, JsonSchema, Plugin, Serialize, Stage, Time, Transform2D, Value, World, json, spec,
};
use gv_engine::players::{PlayerChange, declare_player_controls, set_player_binder};
use gv_engine::view::{active_camera_view, sane_aspect};
use gv_engine::{InputState, PlayerAction, PlayerInput, Players};
use gv_physics::{BodyKind, Collider, DepthLayer, Joint, JointKind, MassMode, MassProps, RigidBody, Shape, Velocity};
use gv_render::Visual;
use std::collections::BTreeMap;

/// A wheel gesture is over when the wheel has rested for more than this many ticks (0.13 s).
pub const SCROLL_IDLE: u64 = 8;
/// Radius of a hand's collider (m).
pub const HAND_RADIUS: f32 = 0.006;
/// Mass (kg) and inertia (kg·m²) of a solid hand. A few times a part's mass and no more: the
/// solver settles a heavy body on a stack of light ones slowly, so a heavy hand hammers the
/// parts under it into each other (0.3 kg pushed stacked rods 5 mm into each other).
pub const HAND_MASS: f32 = 0.1;
pub const HAND_INERTIA: f32 = 3e-5;
/// A solid hand grips bodies whose surface is within this distance of its own (m).
pub const GRAB_REACH: f32 = 0.004;
/// Stiffness of the pull toward the cursor, as a natural frequency (rad/s): 490 N/m on the bare
/// hand, so a carried gear hangs it a millimetre or two below the cursor.
pub const FOLLOW_RATE: f32 = 70.0;
/// Stiffness of the wrist (the twist toward the grip angle), as a natural frequency (rad/s).
pub const WRIST_RATE: f32 = 150.0;
/// Strongest pull toward the cursor (N) and strongest twist toward the grip angle (N·m). 5 N
/// lifts half a kilogram and moves the bare hand at up to 50 m/s²; what it presses on is
/// squeezed with at most that (parts weigh 0.1 to 0.5 N).
pub const MAX_FORCE: f32 = 5.0;
pub const MAX_TORQUE: f32 = 0.08;
/// One `turn` step (rad): 15°.
pub const TURN_STEP: f32 = std::f32::consts::PI / 12.0;
/// Most steps one `turn` action takes: a quarter turn, which the wrist can always honour.
pub const MAX_TURN_STEPS: i32 = 6;
/// The wrist gives way when the grip is twisted further than this from its target (rad, 143°):
/// a held part that something else turns (a gear on its axle) takes the grip angle along, and
/// turns asked faster than a blocked part can follow are lost beyond it.
pub const WRIST_SLIP: f32 = 2.5;
/// Most actions a hand takes in one tick; further ones are dropped (its note says so). A player
/// sends one or two: the limit bounds what a tick can cost, whatever a peer sends.
pub const MAX_ACTIONS_PER_TICK: usize = 4;
/// Player colours (material tints), by player id.
const COLOURS: [&str; 6] = ["#3d8bfd", "#f2a33a", "#3fbf7f", "#d95bd0", "#e8d44d", "#52c8e0"];

/// What a hand holds.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Grip {
    /// The gripped body.
    pub target: Entity,
    /// The `physics.Joint` entity between the hand and the body.
    pub joint: Entity,
    /// Set when the body is held by this anchor pin from the adjacent layer.
    #[serde(default)]
    pub pin: Option<Entity>,
    /// Mass of the body (kg): the pull toward the cursor is scaled to carry it.
    pub mass: f32,
    /// Inertia of the body about the hand (kg·m²): the wrist is scaled to turn it. Held by a pin
    /// the body swings freely about the pin, so this is only its mass at the hand's distance
    /// from the pin (0 with the hand on the pin).
    pub inertia: f32,
}

/// `hand.Hand`: a player's hand. Created when the player first sends input, removed when the
/// player leaves. Written only by the `hand.update` system.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Hand {
    /// Player id (`input.Players`).
    pub player: u32,
    /// Depth layer the hand is on.
    pub layer: i32,
    /// Materialized: a physical body. False = ghost.
    pub solid: bool,
    /// `materialize` is held but the hand is inside a collider of its layer.
    pub blocked: bool,
    /// Angle the solid hand holds its grip at, radians.
    pub angle: f32,
    /// What it holds.
    #[serde(default)]
    pub grip: Option<Grip>,
    /// Outcome of the last action, for players and agents ("snap: blocked by 12v0").
    #[serde(default)]
    pub note: String,
}
impl Component for Hand {
    const NAME: &'static str = "hand.Hand";
}

// ------------------------------------------------------------------------------------ the system

fn hand_visual(h: &Hand) -> Visual {
    // Player 1 (the local player of a solo game) gets the first colour.
    let colour = COLOURS[h.player.wrapping_sub(1) as usize % COLOURS.len()];
    let tint = match (h.solid, h.blocked) {
        (true, _) => [1.0, 1.0, 1.0, 1.0],
        (false, true) => [1.0, 0.25, 0.2, 0.6],
        (false, false) => [1.0, 1.0, 1.0, 0.3],
    };
    Visual {
        mesh: format!("builtin:/prim/sphere?r={HAND_RADIUS}&seg=24"),
        material: format!("pm/plastic?tint={colour}"),
        z: build::layer_z(h.layer) + 0.5 * LAYER_SPACING,
        tint,
        ..Default::default()
    }
}

fn spawn_hand(app: &mut App, player: u32, cursor: [f32; 2]) -> Entity {
    let e = app.world.spawn_named(&format!("hand_{player}"));
    let h = Hand { player, ..Default::default() };
    // Inside the workshop, like every cursor (`step_hand`); a number that is none is the origin.
    let pos = cursor.map(|x| if x.is_finite() { x.clamp(-BOUNDS, BOUNDS) } else { 0.0 });
    app.world.insert(e, Transform2D { pos, rot: 0.0 });
    app.world.insert(e, hand_visual(&h));
    app.world.insert(e, h);
    e
}

fn release(app: &mut App, h: &mut Hand) {
    if let Some(g) = h.grip.take() {
        app.world.despawn(g.joint);
    }
}

/// Why a grip no longer holds, if so: its body or joint is gone, or the part (or the pin it is
/// held by) is no longer on the hand's layer: someone else sent it to another layer, or removed
/// the pin.
fn grip_lost(world: &World, h: &Hand, g: &Grip) -> Option<&'static str> {
    if !world.is_alive(g.target) || !world.has::<Joint>(g.joint) {
        return Some("the part is gone");
    }
    match g.pin {
        None => build::layer_of(world, g.target).is_some_and(|l| l != h.layer).then_some("the part left this layer"),
        Some(pe) => match world.get::<build::Anchor>(pe) {
            Some(a) if a.host == Some(g.target) => (a.layer != h.layer).then_some("the pin left this layer"),
            _ => Some("the pin is gone"),
        },
    }
}

/// End a grip that no longer holds ([`grip_lost`]). Returns whether it did.
fn drop_lost_grip(app: &mut App, h: &mut Hand) -> bool {
    let Some(why) = h.grip.and_then(|g| grip_lost(&app.world, h, &g)) else { return false };
    release(app, h);
    h.note = format!("grab: released ({why})");
    true
}

fn dematerialize(app: &mut App, e: Entity, h: &mut Hand) {
    release(app, h);
    app.world.remove::<RigidBody>(e);
    app.world.remove::<Collider>(e);
    app.world.remove::<MassProps>(e);
    app.world.remove::<DepthLayer>(e);
    app.world.remove::<Velocity>(e);
    h.solid = false;
}

fn materialize(app: &mut App, e: Entity, h: &mut Hand, at: [f32; 2]) {
    app.world.insert(e, Transform2D { pos: at, rot: 0.0 });
    // Soft CCD like every part (it also holds while the hand carries something: it knows about
    // the grip joint, which the bullet sweep below does not).
    let rb = RigidBody { gravity_scale: 0.0, can_sleep: false, ccd: true, soft_ccd: crate::build::SOFT_CCD, ..RigidBody::default() };
    app.world.insert(e, rb);
    let mut c = Collider::new(Shape::Circle { radius: HAND_RADIUS });
    c.friction = 0.6;
    app.world.insert(e, c);
    app.world.insert(e, MassProps { mass: HAND_MASS, center: Some([0.0, 0.0]), inertia: Some(HAND_INERTIA), mode: MassMode::Replace });
    app.world.insert(e, DepthLayer { index: h.layer });
    app.world.insert(e, Velocity::default());
    h.solid = true;
    h.blocked = false;
    h.angle = 0.0;
}

fn pos_of(world: &World, e: Entity) -> [f32; 2] {
    world.get::<Transform2D>(e).map(|t| t.pos).unwrap_or_default()
}

fn is_dynamic(world: &World, e: Entity) -> bool {
    world.get::<RigidBody>(e).is_some_and(|rb| rb.kind == BodyKind::Dynamic)
}

/// Mass (kg), inertia about the centre of mass (kg·m²) and that centre (body-local) of a body,
/// from its `physics.MassProps` (zeros when it has none).
fn load_of(world: &World, t: Entity) -> (f32, f32, [f32; 2]) {
    world.get::<MassProps>(t).map_or((0.0, 0.0, [0.0; 2]), |m| (m.mass, m.inertia.unwrap_or(0.0), m.center.unwrap_or([0.0; 2])))
}

/// Where a hand at `from` goes to hold the pin at `pin`: onto the pin, or the spot nearest to it
/// on the straight way from `from` where the hand fits (half-millimetre steps). A pin beside
/// the bench or another part leaves no room on the pin itself: a rod lying flat has its holes
/// 5 mm above the bench, a hand is 6 mm in radius. `from` itself always does: the hand is there.
fn pin_spot(app: &mut App, e: Entity, layer: i32, from: [f32; 2], pin: [f32; 2]) -> [f32; 2] {
    let steps = (dist(from, pin) / 0.0005).ceil().max(1.0) as usize;
    for i in 0..steps {
        let f = i as f32 / steps as f32;
        let spot = [pin[0] + (from[0] - pin[0]) * f, pin[1] + (from[1] - pin[1]) * f];
        if build::near(app, spot, HAND_RADIUS, layer, false, &[e]).is_empty() {
            return spot;
        }
    }
    from
}

/// Grip the nearest dynamic body the hand touches on its layer; else the host of the nearest
/// free anchor pin of its layer within reach (the hand jumps onto the pin, or as near to it as
/// it fits: [`pin_spot`]).
fn try_grab(app: &mut App, e: Entity, h: &mut Hand) {
    let pos = pos_of(&app.world, e);
    let touching = build::near(app, pos, HAND_RADIUS + GRAB_REACH, h.layer, false, &[e]);
    let target = touching.into_iter().map(|(t, _)| t).find(|t| is_dynamic(&app.world, *t) && !app.world.has::<Hand>(*t));
    if let Some(t) = target {
        let (Some(tt), Some(th)) = (app.world.get::<Transform2D>(t).map(|x| *x), app.world.get::<Transform2D>(e).map(|x| *x)) else {
            return;
        };
        // A tool is held by its grip (put there now, when there is room); anything else where
        // the hand touches it.
        let (at, angle) = crate::tool::snap(app, t, e, th).unwrap_or((to_local(&tt, pos), tt.rot - th.rot));
        let (mass, own, centre) = load_of(&app.world, t);
        // About the hand: the body's own inertia plus its mass at the grip's distance.
        let inertia = own + mass * dist(at, centre) * dist(at, centre);
        let j = app.world.spawn_named("grip");
        let kind = JointKind::Fixed { anchor_a: [0.0, 0.0], anchor_b: at, angle };
        app.world.insert(j, Joint { a: e, b: t, kind, contacts_enabled: false });
        h.grip = Some(Grip { target: t, joint: j, pin: None, mass, inertia });
        h.angle = th.rot;
        h.note = format!("grab: {t}");
        return;
    }
    // Pins of this layer on a dynamic host, nearest first: (distance, pin, its position).
    let mut pins: Vec<(f32, Entity, [f32; 2])> = Vec::new();
    for (pe, a) in app.world.store::<build::Anchor>().iter() {
        let Some(host) = a.host else { continue };
        if a.layer != h.layer || a.lock.is_some() || !is_dynamic(&app.world, host) {
            continue;
        }
        let Some(pp) = build::pin_pos(&app.world, a) else { continue };
        let d = dist(pp, pos);
        if d <= PIN_REACH {
            pins.push((d, pe, pp));
        }
    }
    pins.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, pe, pp) in pins {
        let Some((host, local)) = app.world.get::<build::Anchor>(pe).and_then(|a| a.host.map(|h| (h, a.local))) else { continue };
        let spot = pin_spot(app, e, h.layer, pos, pp);
        let (mass, _, _) = load_of(&app.world, host);
        let rot = app.world.get::<Transform2D>(e).map(|t| t.rot).unwrap_or(0.0);
        app.world.insert(e, Transform2D { pos: spot, rot });
        app.world.insert(e, Velocity::default());
        // The pin as the hand sees it: zero with the hand on the pin.
        let reach = build::rotate([pp[0] - spot[0], pp[1] - spot[1]], -rot);
        let j = app.world.spawn_named("grip");
        let kind = JointKind::Revolute { anchor_a: reach, anchor_b: local, limits: None, motor: None };
        app.world.insert(j, Joint { a: e, b: host, kind, contacts_enabled: false });
        h.grip = Some(Grip { target: host, joint: j, pin: Some(pe), mass, inertia: mass * dist(spot, pp) * dist(spot, pp) });
        h.angle = rot;
        h.note = format!("grab: {host} by pin {pe}");
        return;
    }
    h.note = "grab: nothing within reach".into();
}

/// `hand.Scroll`: a wheel gesture in progress on a hand (the `scroll` action). On the hand only
/// while the gesture lasts.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Scroll {
    /// Tick of the gesture's last wheel movement.
    pub tick: u64,
}
impl Component for Scroll {
    const NAME: &'static str = "hand.Scroll";
}

/// The wheel moved by `amount`. Movements at most [`SCROLL_IDLE`] ticks apart are one gesture,
/// and a gesture hops one layer, at its first movement, the way that movement goes.
///
/// Only the sign and the timing count. What a device calls one notch differs a hundredfold
/// between platforms (a slow notch of a wheel is 0.1 on macOS, 4 on Windows, 0.04 in a browser
/// on macOS; a trackpad or touch mouse sends tens of small movements for one swipe and goes on
/// sending while it coasts), so no amount can tell a notch from a part of a swipe.
fn scroll(app: &mut App, e: Entity, h: &mut Hand, amount: f32) {
    if !amount.is_finite() || amount == 0.0 {
        return;
    }
    let tick = app.world.tick;
    let going = app.world.get::<Scroll>(e).is_some_and(|s| tick.saturating_sub(s.tick) <= SCROLL_IDLE);
    app.world.insert(e, Scroll { tick });
    if !going {
        hop(app, e, h, if amount < 0.0 { -1 } else { 1 });
    }
}

fn hop(app: &mut App, e: Entity, h: &mut Hand, delta: i32) {
    let to = h.layer.saturating_add(delta);
    if !(MIN_LAYER..=MAX_LAYER).contains(&to) {
        h.note = format!("hop: there is no layer {to} (layers are {MIN_LAYER}..={MAX_LAYER})");
        return;
    }
    if !h.solid {
        h.layer = to;
        h.note = format!("hop: layer {to}");
        return;
    }
    // `build::shift` reads the hands' grips from the world: this hand's may be a tick old there.
    app.world.insert(e, h.clone());
    let moved = match h.grip {
        // What the held part carries; the whole machine when the hand holds its pivot body (the
        // part a machine is placed and turned by: docs/systems/machine.md, "In the editor and the
        // hand").
        Some(g) => {
            let rule = if crate::machine::is_pivot_body(&app.world, g.target) { build::Rule::Bound } else { build::Rule::Carried };
            build::shift_by(app, g.target, delta, Some(e), rule).map(|s| s.moved.len())
        }
        None => {
            let blocked = build::near(app, pos_of(&app.world, e), HAND_RADIUS, to, true, &[e]);
            if blocked.is_empty() {
                app.world.insert(e, DepthLayer { index: to });
                Ok(0)
            } else {
                let list: Vec<Entity> = blocked.into_iter().map(|(b, _)| b).collect();
                Err(build::Refused {
                    reason: format!("blocked by {}", list.iter().map(|b| b.to_string()).collect::<Vec<_>>().join(", ")),
                    blocked_by: list,
                })
            }
        }
    };
    match moved {
        Ok(n) => {
            h.layer = to;
            h.note = if n > 0 { format!("hop: layer {to} with {n} held") } else { format!("hop: layer {to}") };
        }
        Err(r) => h.note = format!("hop: {}", r.reason),
    }
}

fn snap(app: &mut App, e: Entity, h: &mut Hand, delta: i32) {
    let Some(g) = h.grip else {
        h.note = "snap: the hand holds nothing".into();
        return;
    };
    // The hand stays: what it holds by a pin cannot land on it. `build::shift` sees to that from
    // the hands' grips in the world, where this hand's may be a tick old.
    app.world.insert(e, h.clone());
    match build::shift(app, g.target, delta, None) {
        Ok(s) => {
            release(app, h);
            let gear = app.world.get::<build::Part>(g.target).is_some_and(|p| p.kind.starts_with("gear_"));
            let nudged = match (s.nudged.is_empty(), gear) {
                (true, _) => "",
                (false, true) => ", the pin moved to let the gears mesh",
                (false, false) => ", a pin moved onto its hole",
            };
            h.note = format!("snap: moved {}, locked {}, released {}{nudged}", s.moved.len(), s.locked.len(), s.released.len());
        }
        Err(r) => h.note = format!("snap: {}", r.reason),
    }
}

fn use_tool(app: &mut App, e: Entity, h: &mut Hand) {
    // A hand holding a tool works it while `work` is held: it ignores `use`.
    if h.grip.is_some_and(|g| crate::tool::is_tool(&app.world, g.target)) {
        return;
    }
    let held_tool = h.grip.filter(|g| build::is_tool(&app.world, g.target));
    match held_tool {
        Some(g) => match build::use_item(app, g.target) {
            Ok(u) => {
                if u.consumed {
                    release(app, h);
                }
                h.note = format!("use: {} {}", u.made, u.entity);
            }
            Err(why) => h.note = format!("use: {why}"),
        },
        None => {
            // A switch first (a rocker: no watch sets it), then the motor pin, electric or not.
            let at = pos_of(&app.world, e);
            if let Some(note) = crate::power::use_near(app, at, h.layer) {
                h.note = note;
                return;
            }
            match build::cycle_motor_near(app, at, h.layer) {
                Some((pe, m)) => {
                    h.note = format!("use: motor {pe} {}", if m.on { format!("on at {} rad/s", m.speed) } else { "off".into() })
                }
                None => h.note = "use: hold a tool item, or point at a switch or a motor pin on this layer".into(),
            }
        }
    }
}

/// Spawn `kind` at a ghost hand, or right beside a solid one (below, above, right or left of
/// it, whichever is free first): close enough to grab.
fn spawn_at_hand(app: &mut App, e: Entity, h: &mut Hand, kind: &str) {
    let at = pos_of(&app.world, e);
    let k = match build::catalog(app, "spawn") {
        Ok(cat) => cat.get(kind).cloned(),
        Err(_) => {
            h.note = "spawn: the part catalog is still loading".into();
            return;
        }
    };
    let Some(k) = k else {
        h.note = format!("spawn: unknown kind '{kind}'");
        return;
    };
    if crate::body::ready(app, "spawn").is_err() {
        h.note = "spawn: the materials table is still loading".into();
        return;
    }
    let spots: Vec<[f32; 2]> = if h.solid {
        let gap = HAND_RADIUS + 0.002;
        // Extent of the part from its origin: left, right, and up / down.
        let (left, right, half) = k.reach();
        vec![[at[0], at[1] - half - gap], [at[0], at[1] + half + gap], [at[0] + left + gap, at[1]], [at[0] - right - gap, at[1]]]
    } else {
        vec![at]
    };
    let mut last = String::new();
    for spot in spots {
        match build::spawn(app, kind, spot, 0.0, h.layer, None, build::Room::Clear) {
            Ok(es) => {
                h.note = format!("spawn: {kind} {}", es[0]);
                return;
            }
            Err(err) => last = err.message.trim_start_matches("build.spawn: ").to_string(),
        }
    }
    h.note = format!("spawn: {last}");
}

fn act(app: &mut App, e: Entity, h: &mut Hand, a: &PlayerAction) {
    // ±1 from any non-zero value (a wheel notch, a key, an agent's number).
    let sign = if a.value < 0.0 { -1 } else { 1 };
    match a.name.as_str() {
        "hop" => hop(app, e, h, sign),
        "scroll" => scroll(app, e, h, a.value),
        "snap" => snap(app, e, h, sign),
        "turn" => {
            let most = MAX_TURN_STEPS as f32;
            let steps = if a.value.is_finite() { a.value.clamp(-most, most) as i32 } else { 0 };
            let steps = if steps == 0 { sign } else { steps };
            // Within one turn: the wrist only looks at the difference to the hand's rotation.
            h.angle = wrap_angle(h.angle + steps as f32 * TURN_STEP);
            h.note = format!("turn: {} degrees", steps * 15);
        }
        "use" => use_tool(app, e, h),
        "spawn" => spawn_at_hand(app, e, h, &a.text),
        "delete" => match h.grip {
            Some(g) => {
                release(app, h);
                let gone = build::delete(app, g.target);
                h.note = format!("delete: {} entities", gone.len());
            }
            None => match build::connector_near(app, pos_of(&app.world, e), h.layer) {
                Some(c) => {
                    build::delete(app, c);
                    h.note = format!("delete: connector {c}");
                }
                None => h.note = "delete: hold a part, or point at a pin, screw or weld".into(),
            },
        },
        _ => {}
    }
}

/// `x` wrapped into [-pi, pi].
fn wrap_angle(x: f32) -> f32 {
    x - std::f32::consts::TAU * libm::roundf(x / std::f32::consts::TAU)
}

/// Pull the solid hand toward the cursor and its grip angle: an implicit (always stable)
/// critically damped spring, limited to [`MAX_FORCE`] / [`MAX_TORQUE`], applied as a velocity
/// change. The gain counts the gripped body's mass so a load is carried, not dangled.
fn drive(app: &mut App, e: Entity, h: &mut Hand, cursor: [f32; 2], dt: f32) {
    let (Some(t), Some(v)) = (app.world.get::<Transform2D>(e).map(|t| *t), app.world.get::<Velocity>(e).map(|v| *v)) else { return };
    let (load_m, load_i) = h.grip.map_or((0.0, 0.0), |g| (g.mass, g.inertia));
    let j = pull(HAND_MASS + load_m, cursor, t.pos, v.linvel, dt);
    // The wrist: past WRIST_SLIP the target angle is dragged along instead of fighting.
    let mut err = wrap_angle(h.angle - t.rot);
    if err.abs() > WRIST_SLIP {
        err = WRIST_SLIP.copysign(err);
        h.angle = wrap_angle(t.rot + err);
    }
    let inertia = HAND_INERTIA + load_i;
    let wk = (1.0 + WRIST_RATE * dt) * (1.0 + WRIST_RATE * dt);
    let tj = (inertia * (dt * WRIST_RATE * WRIST_RATE * err - v.angvel * (wk - 1.0)) / wk).clamp(-MAX_TORQUE * dt, MAX_TORQUE * dt);
    let next = Velocity { linvel: [v.linvel[0] + j[0] / HAND_MASS, v.linvel[1] + j[1] / HAND_MASS], angvel: v.angvel + tj / HAND_INERTIA };
    if next.linvel.iter().all(|x| x.is_finite()) && next.angvel.is_finite() {
        app.world.insert(e, next);
    }
}

/// The impulse [`drive`] gives a hand that carries `m` kg (its own and what it grips) at `pos`,
/// moving at `vel`, toward `cursor` in a tick of `dt` s, N·s: the critically damped spring,
/// at most [`MAX_FORCE`] × `dt`.
fn pull(m: f32, cursor: [f32; 2], pos: [f32; 2], vel: [f32; 2], dt: f32) -> [f32; 2] {
    let k = 1.0 + FOLLOW_RATE * dt;
    let (kk, gain) = (k * k, dt * FOLLOW_RATE * FOLLOW_RATE);
    let mut j = [0.0f32; 2];
    for i in 0..2 {
        j[i] = m * (gain * (cursor[i] - pos[i]) - vel[i] * (kk - 1.0)) / kk;
    }
    let (len, cap) = ((j[0] * j[0] + j[1] * j[1]).sqrt(), MAX_FORCE * dt);
    if len > cap {
        j = [j[0] * cap / len, j[1] * cap / len];
    }
    j
}

/// The push of a solid hand toward its player's cursor, N: the force [`drive`] pulls it with
/// in the next tick, where it is and as it moves now (at most [`MAX_FORCE`]), bare or through
/// what it grips. It is what the hand presses on what it touches with, and keeps pressing with
/// as that gives way (a weld bending under it: joint.md, "How it moves"). None: a ghost hand,
/// a hand of no player, or no push.
pub(crate) fn push(world: &World, e: Entity) -> Option<[f32; 2]> {
    let h = world.get::<Hand>(e).filter(|h| h.solid)?;
    let input = world.try_resource::<Players>()?.get(h.player)?.cursor;
    let cursor = input.iter().all(|x| x.is_finite()).then(|| input.map(|x| x.clamp(-BOUNDS, BOUNDS)))?;
    let (t, v) = (world.get::<Transform2D>(e)?, world.get::<Velocity>(e)?);
    let dt = world.try_resource::<Time>().map(|t| t.dt).filter(|dt| dt.is_finite() && *dt > 0.0)?;
    let j = pull(HAND_MASS + h.grip.map_or(0.0, |g| g.mass), cursor, t.pos, v.linvel, dt);
    let f = [j[0] / dt, j[1] / dt];
    (f.iter().all(|x| x.is_finite()) && (f[0] != 0.0 || f[1] != 0.0)).then_some(f)
}

fn step_hand(app: &mut App, e: Entity, input: &PlayerInput, dt: f32) {
    let Some(mut h) = app.world.get_cloned::<Hand>(e) else { return };
    // The cursor is a peer's number: kept inside the workshop.
    let cursor =
        if input.cursor.iter().all(|x| x.is_finite()) { input.cursor.map(|x| x.clamp(-BOUNDS, BOUNDS)) } else { pos_of(&app.world, e) };
    // The component is data anyone can write (an agent, a save): keep the hand on the board, a
    // solid hand's body on the hand's layer, and "solid" true only while there is a body.
    h.layer = h.layer.clamp(MIN_LAYER, MAX_LAYER);
    if h.solid && !app.world.has::<RigidBody>(e) {
        h.solid = false;
    }
    if h.solid && build::layer_of(&app.world, e) != Some(h.layer) {
        app.world.insert(e, DepthLayer { index: h.layer });
    }
    // What happened since this hand's last step (an API call, another player) may have ended its
    // grip: it must not act on it.
    drop_lost_grip(app, &mut h);
    // A wheel gesture ends when the wheel rests.
    if app.world.get::<Scroll>(e).is_some_and(|s| app.world.tick.saturating_sub(s.tick) > SCROLL_IDLE) {
        app.world.remove::<Scroll>(e);
    }
    let want = input.is_held("materialize");
    if !want {
        h.blocked = false;
        if h.solid {
            dematerialize(app, e, &mut h);
        }
    }
    if !h.solid {
        app.world.insert(e, Transform2D { pos: cursor, rot: 0.0 });
    }
    let mut appeared = false;
    if want && !h.solid {
        if build::near(app, cursor, HAND_RADIUS, h.layer, false, &[e]).is_empty() {
            materialize(app, e, &mut h, cursor);
            appeared = true;
        } else {
            h.blocked = true;
        }
    }
    let grab = input.is_held("grab");
    if h.grip.is_some() && !grab {
        release(app, &mut h);
        h.note = "grab: released".into();
    }
    if h.solid && h.grip.is_none() && grab && (input.just_pressed("grab") || appeared) {
        try_grab(app, e, &mut h);
    }
    for a in input.actions.iter().take(MAX_ACTIONS_PER_TICK) {
        act(app, e, &mut h, a);
    }
    if let Some(more) = input.actions.len().checked_sub(MAX_ACTIONS_PER_TICK).filter(|n| *n > 0) {
        h.note = format!("{}; dropped {more} more actions ({MAX_ACTIONS_PER_TICK} a tick at most)", h.note);
    }
    // The tool it holds works while `work` is held (a press starts it again; letting go loses
    // the progress). A hand without a tool ignores `work`.
    if let Some(g) = h.grip
        && crate::tool::is_tool(&app.world, g.target)
    {
        crate::tool::from_hand(app, g.target, input.just_pressed("work"), input.is_held("work"));
    }
    if h.solid {
        // A bare hand is a bullet (full CCD: it knocks thin parts instead of jumping through
        // them). A hand that holds something moves like what it holds: rapier's CCD sweep takes
        // other bodies at their end-of-step pose and ignores "contacts disabled" joints, so a
        // bullet would be stopped by the very part it carries. Fixed walls stop it either way.
        let bullet = h.grip.is_none();
        if let Some(mut rb) = app.world.get_cloned::<RigidBody>(e).filter(|rb| rb.ccd != bullet) {
            rb.ccd = bullet;
            app.world.insert(e, rb);
        }
        drive(app, e, &mut h, cursor, dt);
    }
    app.world.insert(e, hand_visual(&h));
    app.world.insert(e, h);
}

/// Tick 200: one hand per player in `input.Players`, each stepped from that player's input, in
/// player id order.
fn update(app: &mut App) {
    let players = app.world.resource::<Players>().clone();
    let dt = app.world.resource::<Time>().dt;
    let mut hands: BTreeMap<u32, Entity> = BTreeMap::new();
    let mut stray = Vec::new();
    for (e, h) in app.world.store::<Hand>().iter() {
        if players.players.contains_key(&h.player) && !hands.contains_key(&h.player) {
            hands.insert(h.player, e);
        } else {
            stray.push(e);
        }
    }
    for e in stray {
        if let Some(mut h) = app.world.get_cloned::<Hand>(e) {
            release(app, &mut h);
        }
        app.world.despawn(e);
    }
    for (id, input) in &players.players {
        let e = match hands.get(id) {
            Some(e) => *e,
            None => spawn_hand(app, *id, input.cursor),
        };
        step_hand(app, e, input, dt);
    }
    // What a later player did this tick (sent a part to another layer, removed a pin) ends the
    // grips of the players stepped before it too: no physics step runs with a grip that reaches
    // across layers.
    drop_lost_grips(app);
}

/// Every hand lets go of what it no longer holds ([`grip_lost`]: the part is gone, or it or its
/// pin left the hand's layer).
pub(crate) fn drop_lost_grips(app: &mut App) {
    let hands: Vec<Entity> = app.world.store::<Hand>().iter().map(|(e, _)| e).collect();
    for e in hands {
        let Some(mut h) = app.world.get_cloned::<Hand>(e) else { continue };
        if drop_lost_grip(app, &mut h) {
            app.world.insert(e, hand_visual(&h));
            app.world.insert(e, h);
        }
    }
}

// ------------------------------------------------------------------------------------ devices

/// The key of the held control `work` (also `use` when pressed).
pub const WORK_KEY: &str = "f";

/// The keys of the hand's own controls (and Space, which pauses): a kind file's spawn key
/// (`meta.kind.key`) is none of them. The other letters and the digits spawn the kinds that
/// state them (`build.catalog` lists each kind's `key`).
pub const RESERVED_KEYS: [&str; 10] = ["e", "q", "x", "z", "f", "t", "r", "delete", "backspace", "space"];

/// Is `key` one of the hand's own ([`RESERVED_KEYS`])?
pub fn reserved_key(key: &str) -> bool {
    RESERVED_KEYS.contains(&key)
}

/// Keys that send an action with a value.
const ACTION_KEYS: [(&str, &str, f32); 9] = [
    ("e", "hop", 1.0),
    ("q", "hop", -1.0),
    ("x", "snap", 1.0),
    ("z", "snap", -1.0),
    ("f", "use", 0.0),
    ("t", "turn", 1.0),
    ("r", "turn", -1.0),
    ("delete", "delete", 0.0),
    ("backspace", "delete", 0.0),
];

fn action(name: &str, value: f32, text: &str) -> PlayerChange {
    PlayerChange::Action(PlayerAction { name: name.into(), value, text: text.into() })
}

/// The local player's hand layer (0 before the hand exists).
fn local_layer(world: &World, player: u32) -> i32 {
    world.store::<Hand>().iter().find(|(_, h)| h.player == player).map_or(0, |(_, h)| h.layer)
}

/// Mouse and keyboard → the local player: the cursor is the point under the mouse on the plane
/// of the hand's layer; right button = materialize, left = grab, wheel = scroll (one hop a
/// gesture), Q E = hop, Z X = snap,
/// F = use (pressed) and work (held), R T = turn, Delete = delete, and the key a kind file
/// states (`meta.kind.key`: 1..0, B, M, N, S...) spawns that kind. Emits only on device
/// activity, so an idle device leaves the player to `input.player`.
///
/// A function of the world and the devices and nothing else (the binder's contract): it keeps
/// no memory of its own, so a restored snapshot behaves like the run it was taken from.
fn device_binder() -> impl Fn(&World, &InputState, u32) -> Vec<PlayerChange> {
    move |world, device, player| {
        let prev = world.resource::<InputState>().mouse.clone();
        let m = &device.mouse;
        let mut out = Vec::new();
        if m.inside {
            let layer = local_layer(world, player);
            let aspect = sane_aspect(device.viewport[0] / device.viewport[1]);
            let view = active_camera_view(world);
            // Where the mouse ray meets the plane of a layer.
            let on = |layer: i32| match &view {
                Some((_, view)) => view.screen_to_plane_z(m.screen, aspect, build::layer_z(layer)),
                None => m.pos,
            };
            let at = on(layer);
            let moved = m.screen != prev.screen || !prev.inside;
            // The mouse is still, but the player's cursor is where this ray meets the plane of
            // another layer: the hand has changed layer since, and the ray meets its new layer
            // at another point. (A cursor set through `input.player` is on no such point and is
            // left alone.)
            let relayer = !moved
                && world
                    .resource::<Players>()
                    .get(player)
                    .is_some_and(|p| p.cursor != at && (MIN_LAYER..=MAX_LAYER).any(|l| l != layer && p.cursor == on(l)));
            if (moved || relayer) && at.iter().all(|x| x.is_finite()) {
                out.push(PlayerChange::Cursor(at));
            }
        }
        for (button, control) in [("right", "materialize"), ("left", "grab")] {
            if m.pressed.iter().any(|b| b == button) {
                out.push(PlayerChange::Down(control.into()));
            }
            if m.released.iter().any(|b| b == button) {
                out.push(PlayerChange::Up(control.into()));
            }
        }
        // As it comes: the hand makes one hop of a gesture (`hand.Scroll`), nothing is kept here.
        if m.wheel[1] != 0.0 && m.wheel[1].is_finite() {
            out.push(action("scroll", m.wheel[1], ""));
        }
        for (key, name, value) in ACTION_KEYS {
            if device.just_pressed(key) {
                out.push(action(name, value, ""));
            }
        }
        // F is `use` when pressed and `work` while held.
        if device.just_pressed(WORK_KEY) {
            out.push(PlayerChange::Down("work".into()));
        }
        if device.released.iter().any(|k| k == WORK_KEY) {
            out.push(PlayerChange::Up("work".into()));
        }
        // The catalog as it was last built (the packages' kind files: the same for a restored
        // snapshot as for the run it was taken from).
        if !device.pressed.is_empty() {
            for k in crate::catalog::known(world).kinds() {
                if let Some(key) = k.key.as_deref()
                    && device.just_pressed(key)
                {
                    out.push(action("spawn", 0.0, &k.name));
                }
            }
        }
        out
    }
}

// ------------------------------------------------------------------------------------ API

fn default_player() -> u32 {
    1
}
fn yes() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveParams {
    /// Player id (default 1, the local player).
    #[serde(default = "default_player")]
    player: u32,
    /// Where the cursor goes: [x, y] in metres on the plane of the hand's layer.
    to: [f32; 2],
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HoldParams {
    /// Player id (default 1).
    #[serde(default = "default_player")]
    player: u32,
    /// true = press and hold (default), false = release.
    #[serde(default = "yes")]
    on: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeltaParams {
    /// Player id (default 1).
    #[serde(default = "default_player")]
    player: u32,
    /// +1 = one layer toward the camera, -1 = one layer toward the board.
    delta: i32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TurnParams {
    /// Player id (default 1).
    #[serde(default = "default_player")]
    player: u32,
    /// Steps of 15° (CCW positive), -6..=6 (a quarter turn), not 0.
    steps: i32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlayerOnly {
    /// Player id (default 1).
    #[serde(default = "default_player")]
    player: u32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpawnParams {
    /// Player id (default 1).
    #[serde(default = "default_player")]
    player: u32,
    /// Catalog kind (`build.catalog`), e.g. "gear_20".
    kind: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StateParams {
    /// Only this player's hand (default: every hand).
    #[serde(default)]
    player: Option<u32>,
}

/// Queue player input through `input.player` (the deterministic input path).
fn send(app: &mut App, player: u32, mut body: Value) -> Result<Value, ApiError> {
    body["player"] = json!(player);
    app.call("input.player", body)
}

fn send_action(app: &mut App, player: u32, name: &str, value: f32, text: &str) -> Result<Value, ApiError> {
    send(app, player, json!({"actions": [{"name": name, "value": value, "text": text}]}))
}

fn unit(method: &str, delta: i32) -> Result<f32, ApiError> {
    if delta == 1 || delta == -1 {
        Ok(delta as f32)
    } else {
        Err(ApiError::invalid(format!("{method}: delta must be 1 or -1, got {delta}"))
            .hint("layers are adjacent planes: call it once per layer"))
    }
}

fn state(app: &mut App, p: StateParams) -> Result<Value, ApiError> {
    let players = app.world.resource::<Players>().clone();
    let hands: Vec<Value> = app
        .world
        .store::<Hand>()
        .iter()
        .filter(|(_, h)| p.player.is_none_or(|id| id == h.player))
        .map(|(e, h)| {
            let input = players.get(h.player);
            json!({
                "entity": e,
                "player": h.player,
                "layer": h.layer,
                "pos": pos_of(&app.world, e),
                "solid": h.solid,
                "blocked": h.blocked,
                "grip": h.grip,
                "angle": h.angle,
                "note": h.note,
                "cursor": input.map(|i| i.cursor),
                "held": input.map(|i| i.held.clone()),
            })
        })
        .collect();
    if let (Some(id), true) = (p.player, hands.is_empty()) {
        return Err(ApiError::bad_state(format!("hand.state: player {id} has no hand yet"))
            .hint("a hand appears on the tick after the player's first input: hand.move {\"to\": [0, 0.1]}, then sim.step")
            .with("players", json!(players.players.keys().collect::<Vec<_>>())));
    }
    Ok(json!({"hands": hands, "tick": app.world.tick}))
}

fn register_api(app: &mut App) {
    let api = &mut app.api;
    let input = |summary: &'static str| spec("hand", summary).host().mutates().no_rollback();
    api.add(
        "hand.move",
        input("Move a player's cursor (the ghost hand follows it; a solid hand is pulled toward it)").example(json!({"to": [0.05, 0.1]})),
        |app, p: MoveParams| send(app, p.player, json!({"cursor": p.to})),
    );
    api.add(
        "hand.materialize",
        input("Hold (on: true) or release the right button: the hand becomes a physical body unless it is inside a collider")
            .example(json!({"on": true})),
        |app, p: HoldParams| {
            send(app, p.player, if p.on { json!({"press": ["materialize"]}) } else { json!({"release": ["materialize"]}) })
        },
    );
    api.add(
        "hand.grab",
        input("Hold (on: true) or release the grip: a solid hand takes the body it touches, else the nearest anchor pin of its layer")
            .example(json!({"on": true})),
        |app, p: HoldParams| send(app, p.player, if p.on { json!({"press": ["grab"]}) } else { json!({"release": ["grab"]}) }),
    );
    api.add("hand.hop", input("Move the hand one depth layer, with what it holds").example(json!({"delta": 1})), |app, p: DeltaParams| {
        let v = unit("hand.hop", p.delta)?;
        send_action(app, p.player, "hop", v, "")
    });
    api.add(
        "hand.snap",
        input("Send what the hand holds to the adjacent layer and let go; sockets landing on a pin lock onto it")
            .example(json!({"delta": -1})),
        |app, p: DeltaParams| {
            let v = unit("hand.snap", p.delta)?;
            send_action(app, p.player, "snap", v, "")
        },
    );
    api.add("hand.turn", input("Rotate the grip in steps of 15 degrees").example(json!({"steps": 2})), |app, p: TurnParams| {
        if p.steps == 0 || !(-MAX_TURN_STEPS..=MAX_TURN_STEPS).contains(&p.steps) {
            return Err(ApiError::invalid(format!(
                "hand.turn: steps must be -{MAX_TURN_STEPS}..={MAX_TURN_STEPS} and not 0, got {}",
                p.steps
            ))
            .hint("one step is 15 degrees, CCW positive; a call turns a quarter turn at most: turn further once the part has followed"));
        }
        send_action(app, p.player, "turn", p.steps as f32, "")
    });
    api.add(
        "hand.use",
        input("Apply the tool item the hand holds (an anchor or a motor: it leaves a pin), else flip the switch or switch the motor pin under the hand; a hand holding a tool ignores it (hand.work)")
            .example(json!({})),
        |app, p: PlayerOnly| send_action(app, p.player, "use", 0.0, ""),
    );
    api.add(
        "hand.work",
        input("Hold (on: true) or release work (F held): the tool the hand holds works at its tip; letting go loses its progress")
            .example(json!({"on": true})),
        |app, p: HoldParams| send(app, p.player, if p.on { json!({"press": ["work"]}) } else { json!({"release": ["work"]}) }),
    );
    api.add(
        "hand.spawn",
        input("Spawn a catalog part or tool item at the hand, on its layer").example(json!({"kind": "gear_20"})),
        |app, p: SpawnParams| {
            build::kind(app, "hand.spawn", &p.kind)?;
            send_action(app, p.player, "spawn", 0.0, &p.kind)
        },
    );
    api.add(
        "hand.delete",
        input("Remove the part the hand holds, or the pin / screw / weld under the hand").example(json!({})),
        |app, p: PlayerOnly| send_action(app, p.player, "delete", 0.0, ""),
    );
    api.add("hand.leave", input("Remove a player and its hand").example(json!({"player": 2})), |app, p: PlayerOnly| {
        send(app, p.player, json!({"leave": true}))
    });
    api.add(
        "hand.state",
        spec("hand", "Every hand: player, layer, position, solid / blocked, grip, last action note").example(json!({})),
        state,
    );
}

/// Ghost hands. Add after [`build::BuildPlugin`].
pub struct HandPlugin;

impl Plugin for HandPlugin {
    fn name(&self) -> &'static str {
        "hand"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Hand>(
                "A player's hand: {player, layer, solid, blocked, angle, grip, note}. Driven only by input.Players (hand.* API, devices, peers).",
            )
            .register::<Scroll>("A wheel gesture in progress on a hand: {tick of its last movement}. One gesture hops one layer.");
        declare_player_controls(
            app,
            &[
                ("materialize", "held: the hand is a physical body (refused inside a collider of its layer)"),
                ("grab", "held: a solid hand grips the body it touches, else the nearest anchor pin of its layer"),
                ("work", "held: the tool the hand holds works at its tip (a press starts it again; a hand without a tool ignores it)"),
            ],
            &[
                ("hop", "value ±1: move the hand (and what it holds) one depth layer"),
                (
                    "scroll",
                    "value = wheel movement (only its sign counts): movements at most 8 ticks apart are one gesture, which hops one layer",
                ),
                ("snap", "value ±1: send what the hand holds to the adjacent layer and let go"),
                ("turn", "value n (-6..=6): rotate the grip by n × 15 degrees"),
                (
                    "use",
                    "apply the held tool item, else flip the switch or switch the motor pin under the hand (a hand holding a tool ignores it)",
                ),
                ("spawn", "text = catalog kind: spawn it at the hand"),
                ("delete", "remove the held part, or the connector under the hand"),
            ],
        );
        set_player_binder(app, Box::new(device_binder()));
        app.add_system(Stage::Tick, "hand.update", 200, update);
        register_api(app);
    }
}
