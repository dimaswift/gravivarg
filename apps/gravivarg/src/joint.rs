//! Connectors by one vocabulary and one maker (docs/systems/joint.md, ADR 0009 §3).
//!
//! A connector is the entity a player addresses. Its kind is one of:
//! - `weld`, `screw`, `bolt`: a fixed joint; the joint entity with `build.Fastener {kind}`;
//! - `hinge`: a part on a pin; the pin (`build.Anchor`), whose lock joint comes and goes;
//! - `slide`: a prismatic joint with a travel, sprung when it has a position motor; the joint
//!   entity with `build.Fastener {kind: slide}`;
//! - `spring`: a spring joint between a point on each body; `build.Fastener {kind: spring}`;
//! - `rope`: a `build.Cable`;
//! - `dock` (reserved: sockets make docks) and `link` (a rope's own joints): never made by hand.
//!
//! `joint.make` makes every kind but the last two; `build.fix`, `build.axle` and `build.rope`
//! are its short forms and go the same way ([`connect::fasten`], [`connect::axle_as`],
//! [`connect::rope_as`]). `joint.info` reads a connector and its load, `joint.list` lists them,
//! `joint.connected` answers "what is joined to this" by one of the four rules of
//! [`build::connected_set`].
//!
//! Everything a connector is lives in components (`physics.Joint`, `build.Fastener`,
//! `build.Anchor`, `build.Cable`, `build.BoardPoint`): made between ticks or inside one, it is
//! the same natively and in wasm and after a restore.
//!
//! A connector with a `joint.Stress` carries a load and breaks ([`stress`]): `joint.make
//! {strength | stress}` and `joint.set` give the limits, `joint.break` breaks one, `joint.info`
//! and `joint.list` show limits, load, peak and count. Without one it never breaks. A weld, a
//! screw or a bolt with a `yield_torque` bends before it breaks: a weld sags, then snaps.
use crate::build::{self, Anchor, Fastener, FastenerKind, MAX_CONNECTORS, MAX_SET, MIN_LAYER, PIN_RADIUS, Rule, WELD_REACH};
use crate::connect::{self, Cable, RopePoint, refused};
use crate::hand::Hand;
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Plugin, Serialize, Stage, Value, World, json, spec};
use gv_physics::{Collider, Joint, JointKind, Motor, MotorModel, PhysicsState, RigidBody};

mod bend;
pub mod hint;
pub mod stress;
pub use stress::{Bending, Carried, Limits, Stress};

/// `joint.stress` runs in Tick at this order: after `physics.writeback` (510) and
/// `build.follow` (520).
pub const STRESS_ORDER: i32 = 530;

/// The longest travel of a slide either way from where it was made, and the longest rest length
/// of a spring (m).
pub const MAX_TRAVEL: f32 = 1.0;
/// The shortest travel of a slide, end to end (m): less is a weld.
pub const MIN_TRAVEL: f32 = 0.0001;
/// The stiffest spring (N/m) and the strongest damper (N·s/m) `joint.make` takes.
pub const MAX_STIFFNESS: f32 = 1.0e6;
pub const MAX_DAMPING: f32 = 1.0e4;
/// The furthest apart the two ends of a new spring can be (m).
pub const MAX_SPRING: f32 = 1.0;

const M: &str = "joint.make";

/// The kinds of the vocabulary.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Two bodies on one layer, fixed where they touch.
    Weld,
    /// Two bodies on adjacent layers, fixed at a point inside both.
    Screw,
    /// As a screw, with a hexagonal head.
    Bolt,
    /// A part turning on a pin: on the body right behind it, or on the board.
    Hinge,
    /// A body sliding along an axis of another (or of the board), within a travel.
    Slide,
    /// A spring between a point on each of two bodies (or a body and the board).
    Spring,
    /// A rope from a point to a point.
    Rope,
    /// Reserved: sockets make docks. `joint.make` refuses it.
    Dock,
    /// A rope's own joints: they come with the rope. `joint.make` refuses it.
    Link,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Weld => "weld",
            Kind::Screw => "screw",
            Kind::Bolt => "bolt",
            Kind::Hinge => "hinge",
            Kind::Slide => "slide",
            Kind::Spring => "spring",
            Kind::Rope => "rope",
            Kind::Dock => "dock",
            Kind::Link => "link",
        }
    }
    /// The parameters the kind takes besides `kind`, `a` and `at`.
    fn takes(self) -> &'static [&'static str] {
        match self {
            Kind::Weld | Kind::Screw | Kind::Bolt => &["b", "strength", "stress"],
            Kind::Hinge => &["b", "motor", "speed", "max_torque", "strength", "stress"],
            Kind::Slide => &["b", "axis", "travel", "spring", "strength", "stress"],
            Kind::Spring => &["b", "at_b", "rest_length", "stiffness", "damping", "strength", "stress"],
            Kind::Rope => &["b", "at_b", "via", "slack"],
            Kind::Dock | Kind::Link => &[],
        }
    }
    /// An example an agent can send.
    fn example(self) -> &'static str {
        match self {
            Kind::Weld => r#"{"kind": "weld", "a": "3v0", "b": "9v0", "at": [0.1, 0.05], "strength": 0.5}"#,
            Kind::Screw => r#"{"kind": "screw", "a": "3v0", "b": "9v0", "at": [0.1, 0.05]}"#,
            Kind::Bolt => r#"{"kind": "bolt", "a": "3v0", "b": "9v0", "at": [0.1, 0.05]}"#,
            Kind::Hinge => r#"{"kind": "hinge", "a": "9v0", "at": [0.1, 0.05], "motor": true, "speed": 2.0}"#,
            Kind::Slide => {
                r#"{"kind": "slide", "a": "3v0", "at": [0.1, 0.05], "axis": [1, 0], "travel": [-0.02, 0.02], "spring": {"stiffness": 40, "damping": 0.5}}"#
            }
            Kind::Spring => r#"{"kind": "spring", "a": "3v0", "at": [0.1, 0.05], "at_b": [0.1, 0.15], "stiffness": 20, "damping": 0.2}"#,
            Kind::Rope => r#"{"kind": "rope", "a": "3v0", "at": [0.1, 0.05], "at_b": [0.1, 0.2], "slack": 0.01}"#,
            Kind::Dock | Kind::Link => "",
        }
    }
}

/// The spring of a sprung slide: a position motor on the slide.
#[derive(Deserialize, JsonSchema, Clone, Copy, Debug)]
#[serde(deny_unknown_fields)]
pub struct SlideSpring {
    /// Spring constant, N/m, within (0, 1e6]: the force per metre away from `rest`.
    pub stiffness: f32,
    /// Damper constant, N·s/m, within 0..=1e4: the force per m/s of sliding.
    pub damping: f32,
    /// Where along the travel the spring is relaxed, m (default 0: where the slide was made).
    /// Within `travel`.
    #[serde(default)]
    pub rest: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MakeParams {
    /// weld | screw | bolt | hinge | slide | spring | rope. (`dock` and `link` are kinds of
    /// the vocabulary that nothing makes by hand: refused, with what makes them.)
    kind: Kind,
    /// The first body. weld: one of the two. screw, bolt: one of the two (the head sits on
    /// the one nearer the camera). hinge: the part that turns. slide: the body that slides.
    /// spring, rope: the body at `at`.
    a: Entity,
    /// The second body. weld, screw, bolt: required. hinge: what it turns on, to check only (a
    /// part turns on what is right behind it at the point, or on the board). slide: what
    /// carries the rail; spring, rope: the body at `at_b`; left out = the board.
    #[serde(default)]
    b: Option<Entity>,
    /// Where, [x, y] m. weld: within 12 mm of both bodies, on their layer. screw, bolt: inside
    /// both bodies. hinge: on the part (it goes through its socket near there). slide: on `a`
    /// (where it rides the rail). spring, rope: its end on `a`.
    at: [f32; 2],
    /// slide: the direction `a` slides in, [x, y] in the world as it is now (any length but 0).
    #[serde(default)]
    axis: Option<[f32; 2]>,
    /// slide: how far `a` may go along `axis` from where it is now, [lo, hi] m, with
    /// lo <= 0 <= hi, at least 0.1 mm and at most 1 m either way.
    #[serde(default)]
    travel: Option<[f32; 2]>,
    /// slide: a spring along it (a sprung slide). Left out: it slides freely.
    #[serde(default)]
    spring: Option<SlideSpring>,
    /// spring, rope: its other end, [x, y] m: on `b`, or a point of the board.
    #[serde(default)]
    at_b: Option<[f32; 2]>,
    /// spring: the distance between its ends at which it is relaxed, m, 0..=1 (default: the
    /// distance now).
    #[serde(default)]
    rest_length: Option<f32>,
    /// spring: spring constant, N/m, 0..=1e6: the force per metre of stretch.
    #[serde(default)]
    stiffness: Option<f32>,
    /// spring: damper constant, N·s/m, 0..=1e4 (default 0): the force per m/s of stretching.
    #[serde(default)]
    damping: Option<f32>,
    /// hinge: drive it (default false: a free axle).
    #[serde(default)]
    motor: Option<bool>,
    /// hinge: motor speed, rad/s, counter-clockwise positive (default 0: parked).
    #[serde(default)]
    speed: Option<f32>,
    /// hinge: motor torque limit while it runs, N·m (default 0.2).
    #[serde(default)]
    max_torque: Option<f32>,
    /// rope: points it runs over on the way, in order.
    #[serde(default)]
    via: Option<Vec<RopePoint>>,
    /// rope: rope beyond taut, m (default 0).
    #[serde(default)]
    slack: Option<f32>,
    /// Every kind but a rope: the force it breaks at, N, 1e-6..=1e6 (left out: it never
    /// breaks). The short form of `stress`: `break_force` = strength, `break_torque` =
    /// strength × the arm of the kind (weld 5.5 mm, screw 2.8 mm, bolt 3.4 mm, slide 6 mm); a
    /// hinge and a spring are judged by force only. A weld also bends before it breaks: over
    /// half its `break_torque`, at up to 1 rad/s, and it snaps when it has bent 0.5 rad.
    #[serde(default)]
    strength: Option<f32>,
    /// Every kind but a rope: the limits, each stated (instead of `strength`).
    #[serde(default)]
    stress: Option<Limits>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfoParams {
    /// A connector (a fastener's joint, a pin, a rope), or any `physics.Joint` entity: a pin's
    /// lock joint answers as its hinge, a hand's grip as kind "grip".
    joint: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// Only the connectors on this body (default: every connector of the world).
    #[serde(default)]
    entity: Option<Entity>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ConnectedParams {
    /// A body, or a connector (the set then starts from what it joins).
    entity: Entity,
    /// fastened | carried | bound | tied: which connectors are followed.
    rule: Rule,
}

// ------------------------------------------------------------------------------------ making

fn finite2(p: [f32; 2]) -> bool {
    p[0].is_finite() && p[1].is_finite()
}

/// `e` as a body `joint.make` can join: alive, a physics body with a pose, not a hand, a tool
/// item, a connector or a point of the board.
fn body(app: &App, which: &str, e: Entity) -> Result<(), ApiError> {
    let w = &app.world;
    if !w.is_alive(e) {
        return Err(
            ApiError::not_found("entity", e).hint(format!("{M}: `{which}` must be a body that exists (build.state lists the parts)"))
        );
    }
    let is_body = (w.has::<RigidBody>(e) || w.has::<Collider>(e)) && build::pose(w, e).is_some();
    let connector = w.has::<Anchor>(e) || w.has::<Fastener>(e) || w.has::<Cable>(e) || build::is_board_point(w, e);
    if !is_body || connector || !build::buildable(w, e) {
        return Err(refused(
            M,
            format!("`{which}` ({e}) is not a body a connector can join"),
            "pass a part or another body with a shape (the bench): not a hand, a tool (tool.Tool: it works with tool.use), a tool item, a pin, a fastener or a rope",
        ));
    }
    Ok(())
}

/// Is world point `p` on body `e` (within a pin's radius of its shape, on its layer)?
fn on_body(app: &mut App, e: Entity, p: [f32; 2]) -> bool {
    let layer = build::layer_of(&app.world, e);
    build::near(app, p, PIN_RADIUS, layer.unwrap_or(MIN_LAYER), layer.is_some(), &[]).iter().any(|(x, _)| *x == e)
}

fn not_on(which: &str, e: Entity, p: [f32; 2]) -> ApiError {
    refused(
        M,
        format!("{p:?} is not on `{which}` ({e})"),
        format!("the point must be on the body (within {:.1} mm of its shape): build.state gives positions", PIN_RADIUS * 1000.0),
    )
}

/// A parameter of another kind is refused, never ignored.
fn only_its_own(kind: Kind, p: &MakeParams) -> Result<(), ApiError> {
    let given: [(&str, bool); 15] = [
        ("b", p.b.is_some()),
        ("axis", p.axis.is_some()),
        ("travel", p.travel.is_some()),
        ("spring", p.spring.is_some()),
        ("at_b", p.at_b.is_some()),
        ("rest_length", p.rest_length.is_some()),
        ("stiffness", p.stiffness.is_some()),
        ("damping", p.damping.is_some()),
        ("motor", p.motor.is_some()),
        ("speed", p.speed.is_some()),
        ("max_torque", p.max_torque.is_some()),
        ("via", p.via.is_some()),
        ("slack", p.slack.is_some()),
        ("strength", p.strength.is_some()),
        ("stress", p.stress.is_some()),
    ];
    let takes = kind.takes();
    for (name, set) in given {
        if set && !takes.contains(&name) {
            // A rope takes every other kind's limits least of all: it does not break.
            if matches!(name, "strength" | "stress") {
                return Err(ApiError::invalid(format!("{M}: a rope does not break: `{name}` is refused"))
                    .hint("joint.info reads a rope's tension (load.magnitude); hang the load from a weld, a screw, a hinge or a spring with a strength to let it go at a force")
                    .with("takes", json!(takes)));
            }
            let of: Vec<&str> = [Kind::Hinge, Kind::Slide, Kind::Spring, Kind::Rope]
                .into_iter()
                .filter(|k| k.takes().contains(&name))
                .map(Kind::name)
                .collect();
            return Err(ApiError::invalid(format!("{M}: `{name}` is a parameter of a {}, not of a {}", of.join(" or a "), kind.name()))
                .hint(format!("a {} takes kind, a, at and {}; e.g. {}", kind.name(), takes.join(", "), kind.example()))
                .with("takes", json!(takes)));
        }
    }
    Ok(())
}

fn missing(kind: Kind, name: &str, what: &str) -> ApiError {
    ApiError::invalid(format!("{M}: a {} needs `{name}` ({what})", kind.name())).hint(format!("e.g. {}", kind.example()))
}

/// The depth layers two bodies of a slide or a spring are on must be the same or adjacent.
fn near_layers(kind: Kind, a: Entity, b: Entity, world: &World) -> Result<(), ApiError> {
    if let (Some(la), Some(lb)) = (build::layer_of(world, a), build::layer_of(world, b))
        && (la as i64 - lb as i64).abs() > 1
    {
        return Err(refused(
            M,
            format!("{a} is on layer {la} and {b} on layer {lb}: a {} joins bodies on the same layer or on adjacent ones", kind.name()),
            "bring one of them to the layer of the other, or the one next to it (build.snap)",
        )
        .with("layers", json!([la, lb])));
    }
    Ok(())
}

fn made(kind: &str, connector: Entity, bodies: &[Entity], pos: [f32; 2], note: String) -> Value {
    json!({"made": kind, "connector": connector, "bodies": bodies, "pos": pos, "note": note})
}

/// `joint.make`: one maker for every kind of connector that is made by hand. With `strength`
/// or `stress` the connector gets a `joint.Stress`: checked before anything is made, given
/// once it is.
fn make(app: &mut App, p: MakeParams) -> Result<Value, ApiError> {
    let want = match p.kind {
        Kind::Dock | Kind::Link | Kind::Rope => None,
        k => {
            only_its_own(k, &p)?;
            stress::asked(M, k.name(), p.strength, p.stress.as_ref())?
        }
    };
    let mut made = make_kind(app, p)?;
    let connector = entity(&made["connector"])?;
    if let Some(want) = want {
        let kind = made["made"].as_str().unwrap_or("").to_string();
        stress::give(app, connector, &kind, &want);
    }
    with_stress(&app.world, connector, &mut made);
    Ok(made)
}

/// Would joint.make take these limits for a connector of `kind`? For data that names them
/// before anything is made (a tool's join in `tables/tools.json`): the same checks, the same
/// words.
pub(crate) fn limits_ok(kind: &str, strength: Option<f32>, stress: Option<&Value>) -> Result<(), String> {
    let limits: Option<Limits> = match stress {
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("stress: {e}"))?),
        None => None,
    };
    stress::asked(M, kind, strength, limits.as_ref()).map(|_| ()).map_err(|e| e.message.trim_start_matches("joint.make: ").to_string())
}

/// Would joint.make take `strength` (N) for a connector of `kind`? For the methods that make
/// connectors their own way and take a strength too (`build.fix`, `editor.mode`): the same
/// check and the same words, said by `m`, before anything is made.
pub(crate) fn strength_ok(m: &str, kind: &str, strength: f32) -> Result<(), ApiError> {
    stress::asked(m, kind, Some(strength), None).map(|_| ())
}

/// Give connector `e` of `kind` the `joint.Stress` joint.make gives it for `strength` (N,
/// checked first with [`strength_ok`]) and put it in `reply` as joint.make's reply has it.
pub(crate) fn give_strength(app: &mut App, e: Entity, kind: &str, strength: f32, reply: &mut Value) {
    if let Ok(Some(want)) = stress::asked(M, kind, Some(strength), None) {
        stress::give(app, e, kind, &want);
    }
    with_stress(&app.world, e, reply);
}

/// `stress` of a reply or a row: there when the connector has a Stress, left out when it has
/// none (a world without one answers as it did before there were any).
fn with_stress(w: &World, connector: Entity, reply: &mut Value) {
    let shown = stress::shown(w, connector);
    if !shown.is_null() {
        reply["stress"] = shown;
    }
}

fn make_kind(app: &mut App, p: MakeParams) -> Result<Value, ApiError> {
    let kind = p.kind;
    match kind {
        Kind::Dock => {
            return Err(refused(
                M,
                "a dock is not made by hand: a plug docks when it comes to a socket",
                "sockets make docks (the dock plugin, a later stage); to hold two bodies together now, use weld, screw, bolt, hinge, slide, spring or rope",
            ));
        }
        Kind::Link => {
            return Err(refused(
                M,
                "a link is a rope's own joint: it comes with the rope",
                "build.spawn {kind: \"rope\"} makes a rope of linked segments; joint.make {kind: \"rope\"} ties a rope between two points",
            ));
        }
        _ => {}
    }
    only_its_own(kind, &p)?;
    connect::finite(M, p.at)?;
    match kind {
        Kind::Weld | Kind::Screw | Kind::Bolt => make_fixed(app, kind, &p),
        Kind::Hinge => {
            let m = connect::motor_from(M, p.motor.unwrap_or(false), p.speed, p.max_torque)?;
            if let Some(b) = p.b
                && !app.world.is_alive(b)
            {
                return Err(
                    ApiError::not_found("entity", b).hint(format!("{M}: `b` must exist; leave it out and the hinge finds what is behind"))
                );
            }
            let r = connect::axle_as(app, M, p.at, Some(p.a), m, p.b)?;
            let (pin, part) = (entity(&r["pin"])?, entity(&r["part"])?);
            let host: Option<Entity> = serde_json::from_value(r["host"].clone()).unwrap_or(None);
            let bodies: Vec<Entity> = [Some(part), host].into_iter().flatten().collect();
            let pos: [f32; 2] = serde_json::from_value(r["pos"].clone()).unwrap_or(p.at);
            let on = host.map_or("the board".to_string(), |h| h.to_string());
            let driven = if m.is_some() { ", driven" } else { "" };
            Ok(made("hinge", pin, &bodies, pos, format!("hinge: {part} turns on {on}{driven}")))
        }
        Kind::Slide => make_slide(app, &p),
        Kind::Spring => make_spring(app, &p),
        Kind::Rope => {
            let Some(at_b) = p.at_b else { return Err(missing(kind, "at_b", "where the rope ends, [x, y] m")) };
            body(app, "a", p.a)?;
            if let Some(b) = p.b {
                body(app, "b", b)?;
            }
            let (from, to) = (RopePoint::On { at: p.at, body: Some(p.a) }, RopePoint::On { at: at_b, body: p.b });
            let r = connect::rope_as(app, M, from, to, p.via.as_deref().unwrap_or(&[]), p.slack.unwrap_or(0.0))?;
            let cable = entity(&r["cable"])?;
            let bodies: Vec<Entity> = [Some(p.a), p.b].into_iter().flatten().collect();
            let note = r["note"].as_str().unwrap_or("rope").to_string();
            Ok(made("rope", cable, &bodies, p.at, note))
        }
        Kind::Dock | Kind::Link => Err(ApiError::internal(format!("{M}: {} was refused above", kind.name()))),
    }
}

fn entity(v: &Value) -> Result<Entity, ApiError> {
    serde_json::from_value(v.clone()).map_err(|e| ApiError::internal(format!("{M}: a maker returned no entity ({e})")))
}

/// A weld, a screw or a bolt between `a` and `b`.
fn make_fixed(app: &mut App, kind: Kind, p: &MakeParams) -> Result<Value, ApiError> {
    let Some(b) = p.b else {
        return Err(missing(kind, "b", "the second body; build.fix finds it by pointing at the part instead"));
    };
    let a = p.a;
    body(app, "a", a)?;
    body(app, "b", b)?;
    if a == b {
        return Err(refused(M, format!("{a} cannot be joined to itself"), "pass two different bodies as a and b"));
    }
    if !build::is_dynamic(&app.world, a) && !build::is_dynamic(&app.world, b) {
        return Err(refused(
            M,
            "neither body can move: a fixing between them holds nothing",
            "one of a and b must be a part that can move",
        ));
    }
    let (la, lb) = (build::layer_of(&app.world, a), build::layer_of(&app.world, b));
    let (fk, first, second) = if kind == Kind::Weld {
        // On one layer (a body on every layer, the bench, is on that one too), touching near
        // the point.
        if let (Some(x), Some(y)) = (la, lb)
            && x != y
        {
            return Err(refused(
                M,
                format!("{a} is on layer {x} and {b} on layer {y}: a weld joins bodies on one layer"),
                "bring them onto one layer (build.snap), or join them through the layers with a screw or a bolt",
            )
            .with("layers", json!([x, y])));
        }
        let layer = la.or(lb).unwrap_or(MIN_LAYER);
        let reach: Vec<Entity> = build::near(app, p.at, WELD_REACH, layer, false, &[]).into_iter().map(|(e, _)| e).collect();
        if let Some(far) = [a, b].into_iter().find(|e| !reach.contains(e)) {
            return Err(refused(
                M,
                format!("{far} is not within {:.0} mm of {:?}", WELD_REACH * 1000.0, p.at),
                "a weld goes where the two bodies touch: point at the seam between them",
            ));
        }
        (FastenerKind::Weld, a, b)
    } else {
        // Stacked on adjacent layers, the point inside both: the one behind is the joint's
        // first body, the head sits on the one in front.
        let (Some(x), Some(y)) = (la, lb) else {
            let loose = if la.is_none() { a } else { b };
            return Err(refused(
                M,
                format!("{loose} is on every layer: a {} joins two bodies on adjacent layers", kind.name()),
                "weld a part to a body that is on every layer (the bench)",
            ));
        };
        if (x as i64 - y as i64).abs() != 1 {
            return Err(refused(
                M,
                format!("{a} is on layer {x} and {b} on layer {y}: a {} joins bodies on adjacent layers", kind.name()),
                "bring one right in front of the other (build.snap); on one layer use a weld; build.fix screws a part to what is behind it through several layers",
            )
            .with("layers", json!([x, y])));
        }
        for (which, e) in [("a", a), ("b", b)] {
            if !on_body(app, e, p.at) {
                return Err(not_on(which, e, p.at));
            }
        }
        let fk = if kind == Kind::Bolt { FastenerKind::Bolt } else { FastenerKind::Screw };
        if x < y { (fk, a, b) } else { (fk, b, a) }
    };
    let j = connect::fasten(app, M, fk, first, second, p.at)?;
    Ok(made(kind.name(), j, &[a, b], p.at, format!("{}: {a} fixed to {b}", kind.name())))
}

/// The second body of a slide or a spring: `b`, or a new point of the board at `at` (made only
/// once nothing can refuse any more: `board` says which).
enum Second {
    Body(Entity),
    Board([f32; 2]),
}

/// The checks a slide and a spring share: the bodies, that one can move, their layers.
fn pair(app: &mut App, kind: Kind, p: &MakeParams, board_at: [f32; 2]) -> Result<Second, ApiError> {
    body(app, "a", p.a)?;
    let Some(b) = p.b else {
        if !build::is_dynamic(&app.world, p.a) {
            return Err(refused(
                M,
                format!("{} cannot move: a {} from it to the board holds nothing", p.a, kind.name()),
                "pass a part that can move as a",
            ));
        }
        return Ok(Second::Board(board_at));
    };
    body(app, "b", b)?;
    if p.a == b {
        return Err(refused(
            M,
            format!("{} cannot be joined to itself", p.a),
            "pass two different bodies as a and b, or leave b out for the board",
        ));
    }
    if !build::is_dynamic(&app.world, p.a) && !build::is_dynamic(&app.world, b) {
        return Err(refused(
            M,
            format!("neither body can move: a {} between them holds nothing", kind.name()),
            "one of a and b must be a part that can move",
        ));
    }
    near_layers(kind, p.a, b, &app.world)?;
    Ok(Second::Body(b))
}

fn make_slide(app: &mut App, p: &MakeParams) -> Result<Value, ApiError> {
    let kind = Kind::Slide;
    let Some(axis) = p.axis else { return Err(missing(kind, "axis", "the direction it slides in, [x, y]")) };
    let Some([lo, hi]) = p.travel else { return Err(missing(kind, "travel", "[lo, hi] m along the axis from where it is now")) };
    let n = (axis[0] * axis[0] + axis[1] * axis[1]).sqrt();
    if !(finite2(axis) && n.is_finite() && n >= 1e-6) {
        return Err(ApiError::invalid(format!("{M}: axis {axis:?} must be a direction: finite and not zero"))
            .hint("e.g. [1, 0] slides along x, [0, 1] along y; its length does not matter"));
    }
    if !(lo.is_finite() && hi.is_finite() && lo <= 0.0 && hi >= 0.0 && hi - lo >= MIN_TRAVEL && lo >= -MAX_TRAVEL && hi <= MAX_TRAVEL) {
        return Err(ApiError::invalid(format!(
            "{M}: travel [{lo}, {hi}] must be [lo, hi] m with lo <= 0 <= hi (0 is where it is now), {MIN_TRAVEL} m or more from end to end, within -{MAX_TRAVEL}..={MAX_TRAVEL}"
        ))
        .hint("e.g. [-0.02, 0.02]: 2 cm either way; [0, 0.05]: 5 cm along the axis only"));
    }
    let motor = match p.spring {
        None => None,
        Some(s) => {
            let rest = s.rest.unwrap_or(0.0);
            let ok = s.stiffness.is_finite()
                && s.stiffness > 0.0
                && s.stiffness <= MAX_STIFFNESS
                && s.damping.is_finite()
                && (0.0..=MAX_DAMPING).contains(&s.damping)
                && rest.is_finite()
                && (lo..=hi).contains(&rest);
            if !ok {
                return Err(ApiError::invalid(format!(
                    "{M}: spring {{stiffness: {}, damping: {}, rest: {rest}}} must have stiffness within (0, {MAX_STIFFNESS}] N/m, damping within 0..={MAX_DAMPING} N·s/m and rest within the travel [{lo}, {hi}]",
                    s.stiffness, s.damping
                ))
                .hint("e.g. {\"stiffness\": 40, \"damping\": 0.5}: 40 N per metre away from where it was made"));
            }
            // A position motor whose gains are forces: N/m and N·s/m, whatever the masses.
            Some(Motor {
                target_vel: 0.0,
                target_pos: rest,
                stiffness: s.stiffness,
                damping: s.damping,
                max_force: None,
                model: MotorModel::Force,
            })
        }
    };
    let second = pair(app, kind, p, p.at)?;
    if !on_body(app, p.a, p.at) {
        return Err(not_on("a", p.a, p.at));
    }
    connect::room_for_connector(M, &app.world)?;
    // Made only now: nothing above changed the world.
    let (base, board) = match second {
        Second::Body(b) => (b, false),
        Second::Board(at) => (build::board_point(app, at), true),
    };
    let poses = (build::pose(&app.world, base), build::pose(&app.world, p.a));
    let (Some(tb), Some(ta)) = poses else { return Err(ApiError::internal(format!("{M}: a body has no pose"))) };
    // The rail is the base's (the joint's first body); `a` is the body that slides along it.
    let dir = build::rotate([axis[0] / n, axis[1] / n], -tb.rot);
    let jk = JointKind::Prismatic {
        axis: dir,
        anchor_a: build::to_local(&tb, p.at),
        anchor_b: build::to_local(&ta, p.at),
        limits: Some([lo, hi]),
        motor,
    };
    let j = build::fastened_between(app, FastenerKind::Slide, Joint { a: base, b: p.a, kind: jk, contacts_enabled: false }, p.at);
    build::follow(app);
    let on = if board { "the board".to_string() } else { base.to_string() };
    let sprung = if p.spring.is_some() { ", sprung" } else { "" };
    let bodies: Vec<Entity> = if board { vec![p.a] } else { vec![p.a, base] };
    Ok(made("slide", j, &bodies, p.at, format!("slide: {} slides on {on}, {:.0} mm{sprung}", p.a, (hi - lo) * 1000.0)))
}

fn make_spring(app: &mut App, p: &MakeParams) -> Result<Value, ApiError> {
    let kind = Kind::Spring;
    let Some(at_b) = p.at_b else { return Err(missing(kind, "at_b", "its other end, [x, y] m: on b, or a point of the board")) };
    let Some(stiffness) = p.stiffness else { return Err(missing(kind, "stiffness", "N/m: the force per metre of stretch")) };
    connect::finite(M, at_b)?;
    let damping = p.damping.unwrap_or(0.0);
    let length = build::dist(p.at, at_b);
    let rest = p.rest_length.unwrap_or(length);
    let gains = stiffness.is_finite()
        && (0.0..=MAX_STIFFNESS).contains(&stiffness)
        && damping.is_finite()
        && (0.0..=MAX_DAMPING).contains(&damping)
        && (stiffness > 0.0 || damping > 0.0);
    if !gains {
        return Err(ApiError::invalid(format!(
            "{M}: stiffness {stiffness} must be within 0..={MAX_STIFFNESS} N/m and damping {damping} within 0..={MAX_DAMPING} N·s/m, and one of them more than 0"
        ))
        .hint("e.g. {\"stiffness\": 20, \"damping\": 0.2}: a weight m hangs m·g / stiffness below the rest length"));
    }
    if !(length.is_finite() && length <= MAX_SPRING) {
        return Err(refused(M, format!("its ends would be {length:.3} m apart, at most {MAX_SPRING} m"), "put the ends nearer"));
    }
    if !(rest.is_finite() && (0.0..=MAX_SPRING).contains(&rest)) {
        return Err(ApiError::invalid(format!("{M}: rest_length {rest} must be within 0..={MAX_SPRING} m"))
            .hint("the distance between its ends at which it pulls and pushes nothing; leave it out for the distance now"));
    }
    let second = pair(app, kind, p, at_b)?;
    if !on_body(app, p.a, p.at) {
        return Err(not_on("a", p.a, p.at));
    }
    if let Second::Body(b) = second
        && !on_body(app, b, at_b)
    {
        return Err(not_on("b", b, at_b));
    }
    connect::room_for_connector(M, &app.world)?;
    // Made only now: nothing above changed the world.
    let (other, board) = match second {
        Second::Body(b) => (b, false),
        Second::Board(at) => (build::board_point(app, at), true),
    };
    let poses = (build::pose(&app.world, p.a), build::pose(&app.world, other));
    let (Some(ta), Some(tb)) = poses else { return Err(ApiError::internal(format!("{M}: a body has no pose"))) };
    let jk = JointKind::Spring {
        anchor_a: build::to_local(&ta, p.at),
        anchor_b: build::to_local(&tb, at_b),
        rest_length: rest,
        stiffness,
        damping,
    };
    // The two still touch each other: a spring holds them apart or together, not through.
    let j = build::fastened_between(app, FastenerKind::Spring, Joint { a: p.a, b: other, kind: jk, contacts_enabled: true }, p.at);
    build::follow(app);
    let to = if board { "the board".to_string() } else { other.to_string() };
    let bodies: Vec<Entity> = if board { vec![p.a] } else { vec![p.a, other] };
    Ok(made("spring", j, &bodies, p.at, format!("spring: {} to {to}, {:.0} mm at rest, {stiffness} N/m", p.a, rest * 1000.0)))
}

// ------------------------------------------------------------------------------------ reading

/// What an entity is as a connector: the connector it stands for, its kind, the physics joint
/// that carries its load, and its two bodies.
struct Seen {
    connector: Entity,
    kind: &'static str,
    joint: Option<Entity>,
    a: Option<Entity>,
    b: Option<Entity>,
    pos: Option<[f32; 2]>,
}

fn hinge(world: &World, pin: Entity, a: &Anchor) -> Seen {
    Seen {
        connector: pin,
        kind: "hinge",
        joint: a.lock.map(|l| l.joint),
        a: a.host,
        b: a.lock.map(|l| l.part),
        pos: build::pin_pos(world, a),
    }
}

/// `e` as a connector, or as the joint it is. None: neither.
fn seen(world: &World, e: Entity) -> Option<Seen> {
    let ends = |j: Entity| world.get::<Joint>(j).map(|x| (x.a, x.b)).unzip();
    if let Some(f) = world.get::<Fastener>(e) {
        let (a, b) = ends(e);
        return Some(Seen { connector: e, kind: f.kind.name(), joint: a.map(|_| e), a, b, pos: build::joint_point(world, e) });
    }
    if let Some(a) = world.get::<Anchor>(e) {
        return Some(hinge(world, e, &a));
    }
    if let Some(c) = connect::cable_of(world, e) {
        let (a, b) = ends(c);
        return Some(Seen { connector: c, kind: "rope", joint: a.map(|_| c), a, b, pos: build::joint_point(world, c) });
    }
    if world.has::<Joint>(e) {
        // A pin's lock joint is its hinge; a hand's grip is a grip; anything else nobody here
        // made.
        if let Some((pin, a)) = world.store::<Anchor>().iter().find(|(_, a)| a.lock.is_some_and(|l| l.joint == e)) {
            return Some(hinge(world, pin, a));
        }
        let grip = world.store::<Hand>().iter().any(|(_, h)| h.grip.is_some_and(|g| g.joint == e));
        let (a, b) = ends(e);
        return Some(Seen {
            connector: e,
            kind: if grip { "grip" } else { "raw" },
            joint: Some(e),
            a,
            b,
            pos: build::joint_point(world, e),
        });
    }
    None
}

fn clean(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

fn info(app: &mut App, p: InfoParams) -> Result<Value, ApiError> {
    const I: &str = "joint.info";
    let w = &app.world;
    if !w.is_alive(p.joint) {
        return Err(ApiError::not_found("entity", p.joint).hint(format!("{I}: joint.list lists the connectors")));
    }
    let Some(s) = seen(w, p.joint) else {
        return Err(ApiError::bad_state(format!("{I}: {} is not a connector or a joint", p.joint))
            .hint("pass a fastener's joint, a pin, a rope or a physics.Joint entity: joint.list lists the connectors (with `entity`: those on one body)"));
    };
    let physics = s.joint.and_then(|j| w.get::<Joint>(j).map(|x| x.kind_name()));
    let load = s.joint.and_then(|j| w.resource::<PhysicsState>().joint_load(j));
    let (force, torque, solved) = match load {
        Some(l) => ([clean(l.force[0]), clean(l.force[1])], clean(l.torque), l.solved),
        None => ([0.0, 0.0], 0.0, false),
    };
    let layer = |e: Option<Entity>| e.filter(|e| w.is_alive(*e)).and_then(|e| build::layer_of(w, e));
    // An end at the board: a point of the board made for it (a rope's, a slide's, a spring's),
    // or no body at a hinge's pin of the board.
    let cable = w.get::<Cable>(s.connector);
    let board_point =
        |e: Entity| build::is_board_point(w, e) || cable.as_ref().is_some_and(|c| c.ties.iter().any(|t| t.body == e && t.board));
    let board = |i: usize, e: Option<Entity>| match e {
        Some(e) => board_point(e),
        None => i == 0 && s.kind == "hinge",
    };
    // What a body is, as a player reads it: its part kind, else its name (the bench).
    let what = |e: Option<Entity>| {
        e.filter(|e| w.is_alive(*e) && !board_point(*e))
            .and_then(|e| w.get::<build::Part>(e).map(|p| p.kind.clone()).or_else(|| w.get::<gv_core::Name>(e).map(|n| n.0.clone())))
    };
    let mut reply = json!({
        "connector": s.connector,
        "kind": s.kind,
        "joint": s.joint,
        "physics": physics,
        "a": s.a,
        "b": s.b,
        "board": [board(0, s.a), board(1, s.b)],
        "kinds": [what(s.a), what(s.b)],
        "pos": s.pos.filter(|p| finite2(*p)),
        "layers": [layer(s.a), layer(s.b)],
        "load": {"force": force, "magnitude": clean((force[0] * force[0] + force[1] * force[1]).sqrt()), "torque": torque, "solved": solved},
    });
    with_stress(w, s.connector, &mut reply);
    Ok(reply)
}

fn row(w: &World, s: &Seen) -> Value {
    let mut row = json!({"connector": s.connector, "kind": s.kind, "a": s.a, "b": s.b, "pos": s.pos.filter(|p| finite2(*p))});
    with_stress(w, s.connector, &mut row);
    row
}

fn list(app: &mut App, p: ListParams) -> Result<Value, ApiError> {
    let w = &app.world;
    if let Some(e) = p.entity
        && !w.is_alive(e)
    {
        return Err(
            ApiError::not_found("entity", e).hint("joint.list: build.state lists the parts; leave `entity` out for every connector")
        );
    }
    let on = |ends: &[Option<Entity>]| p.entity.is_none_or(|e| ends.contains(&Some(e)));
    // Hinges, then fasteners, then ropes, each by entity: the order of a store changes when
    // something else is deleted, the order of this list does not.
    let mut rows = Vec::new();
    let mut pins = build::anchors(w);
    pins.sort_unstable_by_key(|(pin, _)| *pin);
    for (pin, a) in pins {
        if on(&[a.host, a.lock.map(|l| l.part), Some(pin)]) {
            rows.push(row(w, &hinge(w, pin, &a)));
        }
    }
    let mut fasteners = build::fasteners(w);
    fasteners.sort_unstable_by_key(|(j, ..)| *j);
    for (j, kind, a, b) in fasteners {
        if kind != FastenerKind::Link && on(&[Some(a), Some(b), Some(j)]) {
            let s = Seen { connector: j, kind: kind.name(), joint: Some(j), a: Some(a), b: Some(b), pos: build::joint_point(w, j) };
            rows.push(row(w, &s));
        }
    }
    let mut cables = connect::cables(w);
    cables.sort_unstable_by_key(|(c, _)| *c);
    for (c, cable) in cables {
        let ties: Vec<Option<Entity>> = cable.ties.iter().map(|t| Some(t.body)).chain([Some(c)]).collect();
        if on(&ties) {
            // A rope runs from its first tie to its last; a point of the board is no body.
            let end = |t: Option<&connect::Tie>| t.filter(|t| !t.board).map(|t| t.body);
            let s = Seen {
                connector: c,
                kind: "rope",
                joint: Some(c),
                a: end(cable.ties.first()),
                b: end(cable.ties.last()),
                pos: connect::drawn_points(w, &cable).first().copied(),
            };
            rows.push(row(w, &s));
        }
    }
    Ok(json!({"connectors": rows, "count": build::connectors(w), "max": MAX_CONNECTORS}))
}

fn connected(app: &mut App, p: ConnectedParams) -> Result<Value, ApiError> {
    if !app.world.is_alive(p.entity) {
        return Err(ApiError::not_found("entity", p.entity).hint("joint.connected: build.state lists the parts, joint.list the connectors"));
    }
    let set = build::connected_set(&app.world, p.entity, p.rule);
    Ok(json!({"rule": p.rule, "bodies": set.bodies, "connectors": set.connectors, "cut": set.cut, "max": MAX_SET}))
}

// ------------------------------------------------------------------------------------ plugin

fn register_api(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "joint.make",
        spec(
            "joint",
            "Make a connector: weld (one layer), screw | bolt (adjacent layers, a point inside both), hinge (a part on what is behind it, or the board), slide (axis, travel, spring?), spring (at_b, stiffness), rope; b left out = the board (slide, spring, rope); strength (N) or stress {..}: it breaks over that load (a weld bends first)",
        )
        .mutates()
        .returns::<crate::results::Made>()
        .example(json!({"kind": "spring", "a": "3v0", "at": [0.1, 0.05], "at_b": [0.1, 0.15], "stiffness": 20.0, "damping": 0.2})),
        connect::settled(make),
    );
    api.add(
        "joint.info",
        spec(
            "joint",
            "Read a connector (or any joint): kind, bodies, point, layers, the load it carried in the last tick (a rope: its tension) and its stress (limits, load, peak, count, how far it has bent)",
        )
        .returns::<crate::results::JointInfo>()
        .example(json!({"joint": "5v0"})),
        info,
    );
    api.add(
        "joint.list",
        spec("joint", "List the connectors of the world, or of one body: hinges (pins), welds, screws, bolts, slides, springs, ropes, each with its stress")
            .returns::<crate::results::ConnectorList>()
            .example(json!({"entity": "3v0"})),
        list,
    );
    api.add(
        "joint.connected",
        spec(
            "joint",
            "What is joined to an entity, by a rule: fastened | carried (changes layer with it) | bound (its machine) | tied (moves with it in stasis)",
        )
        .returns::<crate::results::ConnectedSet>()
        .example(json!({"entity": "3v0", "rule": "tied"})),
        connected,
    );
    api.add(
        "joint.set",
        spec(
            "joint",
            "Give a connector limits, change them or take them away: strength (N) or stress {break_force, break_torque, hold, effect, quiet, yield_torque, bend_rate, max_bend} (null: none any more); reset_peak starts its peak anew; bent (rad) puts a bent weld, screw or bolt where it says (0 straightens it)",
        )
        .mutates()
        .returns::<crate::results::StressSet>()
        .example(json!({"joint": "12v0", "strength": 0.5})),
        stress::set,
    );
    api.add(
        "joint.break",
        spec("joint", "Break a connector: the next tick removes a fastener or frees a hinge's part, sends joint_broke to both bodies and plays the effect")
            .mutates()
            .returns::<crate::results::Breaking>()
            .example(json!({"joint": "12v0"})),
        stress::break_,
    );
}

/// The `joint` plugin: the connector vocabulary's API (the connectors themselves are the build
/// plugin's components), `joint.Stress` and the system that bends and breaks what is overloaded.
pub struct JointPlugin;

impl Plugin for JointPlugin {
    fn name(&self) -> &'static str {
        "joint"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Stress>(
            "On a connector (a fastener's joint, a pin): the load it breaks at {break_force, break_torque, hold, effect}, the torque a weld, screw or bolt bends over {yield_torque, bend_rate, max_bend} and what joint.stress keeps of it {load, peak, over, quiet, joint, bent}. Without it a connector never breaks or bends.",
        );
        app.world.register::<Bending>(
            "On a connector that bends: {still} solved ticks since its last step (0 while it bends); gone half a second after the bend ended. Written by joint.stress only.",
        );
        app.add_system(Stage::Tick, "joint.stress", STRESS_ORDER, stress::stress);
        app.add_system(Stage::Frame, "joint.strain", hint::ORDER_HINT, hint::feed_system);
        register_api(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_names_its_own_parameters_only() {
        // A parameter belongs to the kinds that take it; `b` to all that are made.
        for k in [Kind::Weld, Kind::Screw, Kind::Bolt, Kind::Hinge, Kind::Slide, Kind::Spring, Kind::Rope] {
            assert!(k.takes().contains(&"b"), "{}", k.name());
            let example: Value = serde_json::from_str(k.example()).unwrap_or_else(|e| panic!("{}: {e}", k.name()));
            assert_eq!(example["kind"], json!(k.name()));
            for key in example.as_object().unwrap().keys() {
                assert!(["kind", "a", "at"].contains(&key.as_str()) || k.takes().contains(&key.as_str()), "{}: {key}", k.name());
            }
        }
        assert!(Kind::Dock.takes().is_empty() && Kind::Link.takes().is_empty());
    }
}
