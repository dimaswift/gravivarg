//! `joint.Stress`: a connector carries a load and breaks (docs/systems/joint.md, "Stress";
//! ADR 0009 §3).
//!
//! The component sits on the **connector** (a fastener's joint entity, a hinge's pin), so a
//! hinge keeps it while its lock joint comes and goes. It states the limits and holds what
//! the system reads and counts: the load of the last solved tick, the peak, how long it has
//! been over a limit, how many ticks it still waits. All of it is simulation state: the same
//! natively and in wasm, with and without frames or sound, and after a restore at any tick.
//!
//! `joint.stress` (Tick 530, after the physics write-back and `build.follow`) copies the load
//! `gv_physics` measured, counts, and breaks what has been over a limit for `hold` ticks: a
//! fastener is removed, a hinge frees its part and keeps its pin, `joint_broke` goes to both
//! bodies and an effect plays. A connector without a Stress never breaks.
//!
//! The bending fields (`yield_torque`, `bend_rate`, `max_bend`, `bent`) are in the layout and
//! checked, and nothing reads them yet: the next part of stage 4 makes a weld sag.
use super::{Seen, finite2, seen};
use crate::build::{self, Anchor, BoardPoint, Fastener, FastenerKind};
use crate::connect::refused;
use crate::effect::{self, Emit, Source};
use gv_core::{ApiError, App, Component, Deserialize, Entity, JsonSchema, Serialize, Signal, Value, World, json};
use gv_physics::{Joint, PhysicsState, sync_world};

/// `hold` when nothing states it: the ticks in a row a load must be over a limit.
pub const DEFAULT_HOLD: u16 = 2;
/// The longest `hold`, and the longest `quiet`, ticks.
pub const MAX_HOLD: u16 = 600;
pub const MAX_QUIET: u16 = 600;
/// The ticks a Stress that is new, and a hinge whose part was just put on, read the load
/// without counting it (the measured table of docs/systems/joint.md, "No false breaks").
pub const QUIET_TICKS: u16 = 4;
/// A limit is within this: N for a force, N·m for a torque.
pub const MIN_LIMIT: f32 = 1.0e-9;
pub const MAX_LIMIT: f32 = 1.0e6;
/// `strength` is within this, N.
pub const MIN_STRENGTH: f32 = 1.0e-6;
/// What a load can read at most (a blow of a kilogram at the top speed, in one tick, is 480 N).
pub const MAX_LOAD: f32 = 1.0e12;
/// The arm of a kind, m: `strength` (N) gives `break_force` = strength and `break_torque` =
/// strength × arm. A weld is a bead across the seam of two strips 11 mm wide, and holds a
/// moment as its whole strength at half the bead's length. A screw and a bolt hold one by
/// the friction under their head, at the head's radius (as they are drawn: 2.8 and 3.4 mm).
/// A slide's carriage is taken as long as the rail runs past its travel either way (6 mm), its
/// strength at the carriage's ends.
pub const WELD_ARM: f32 = 0.0055;
pub const SCREW_ARM: f32 = 0.0028;
pub const BOLT_ARM: f32 = 0.0034;
pub const SLIDE_ARM: f32 = build::RAIL_PAST;
/// The strength of a break's effect when the load is at the limit (and of a break that was
/// asked for): it rises to 1 at twice the limit.
pub const BREAK_STRENGTH: f32 = 0.7;

fn default_hold() -> u16 {
    DEFAULT_HOLD
}

fn quiet_when_new() -> u16 {
    QUIET_TICKS
}

/// Every field of a Stress is checked whenever one is read (`entity.spawn`, `entity.set`, a
/// scene, a kind, a snapshot), as `effect.Stream` checks its own: a limit that is no number
/// would never be reached and one that is zero would break at rest.
mod check {
    use super::*;
    use serde::{Deserializer, de::Error as _};

    pub(super) fn limit(what: &str, v: f32) -> Result<f32, String> {
        if v.is_finite() && (MIN_LIMIT..=MAX_LIMIT).contains(&v) {
            Ok(v)
        } else {
            Err(format!("{what} must be {MIN_LIMIT:e}..={MAX_LIMIT:e} (more than 0), got {v:e}"))
        }
    }
    pub(super) fn ticks(what: &str, v: u16, lo: u16, hi: u16) -> Result<u16, String> {
        if (lo..=hi).contains(&v) { Ok(v) } else { Err(format!("{what} must be {lo}..={hi} ticks, got {v}")) }
    }
    pub(super) fn effect(s: &str) -> Result<(), String> {
        if !s.is_empty() && s.len() <= effect::MAX_NAME {
            Ok(())
        } else {
            Err(format!("the effect's name must be 1..={} bytes long, got {}", effect::MAX_NAME, s.len()))
        }
    }
    fn within(what: &str, v: f32, lo: f32, hi: f32) -> Result<f32, String> {
        if v.is_finite() && (lo..=hi).contains(&v) { Ok(v) } else { Err(format!("{what} must be {lo:e}..={hi:e}, got {v:e}")) }
    }
    fn opt_limit<'de, D: Deserializer<'de>>(d: D, what: &str) -> Result<Option<f32>, D::Error> {
        let v = Option::<f32>::deserialize(d)?;
        v.map(|x| limit(what, x)).transpose().map_err(D::Error::custom)
    }
    pub fn de_break_force<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        opt_limit(d, "break_force (N)")
    }
    pub fn de_break_torque<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        opt_limit(d, "break_torque (N·m)")
    }
    pub fn de_yield_torque<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        opt_limit(d, "yield_torque (N·m)")
    }
    pub fn de_max_bend<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        let v = Option::<f32>::deserialize(d)?;
        v.map(|x| within("max_bend (rad)", x, 1.0e-6, std::f32::consts::TAU)).transpose().map_err(D::Error::custom)
    }
    pub fn de_bend_rate<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        within("bend_rate (rad/s)", f32::deserialize(d)?, 0.0, 100.0).map_err(D::Error::custom)
    }
    pub fn de_bent<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        within("bent (rad)", f32::deserialize(d)?, -std::f32::consts::TAU, std::f32::consts::TAU).map_err(D::Error::custom)
    }
    pub fn de_hold<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        ticks("hold", u16::deserialize(d)?, 1, MAX_HOLD).map_err(D::Error::custom)
    }
    pub fn de_over<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        ticks("over", u16::deserialize(d)?, 0, MAX_HOLD).map_err(D::Error::custom)
    }
    pub fn de_quiet<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        ticks("quiet", u16::deserialize(d)?, 0, MAX_QUIET).map_err(D::Error::custom)
    }
    pub fn de_opt_effect<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        s.as_deref().map_or(Ok(()), effect).map_err(D::Error::custom)?;
        Ok(s)
    }
    pub fn de_force<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        within("a load's force (N)", f32::deserialize(d)?, 0.0, MAX_LOAD).map_err(D::Error::custom)
    }
    pub fn de_torque<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        within("a load's torque (N·m)", f32::deserialize(d)?, 0.0, MAX_LOAD).map_err(D::Error::custom)
    }
}

/// What a connector carried in a tick: sizes, never directions.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Carried {
    /// The size of the force, N, 0..=1e12.
    #[serde(default, deserialize_with = "check::de_force")]
    pub force: f32,
    /// The size of the torque about the connector's point, N·m, 0..=1e12.
    #[serde(default, deserialize_with = "check::de_torque")]
    pub torque: f32,
}

/// `joint.Stress`: the limits of a connector, and what the stress system keeps of its load.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Stress {
    /// The force it breaks at, N (1e-9..=1e6). None: no force breaks it.
    #[serde(default, deserialize_with = "check::de_break_force")]
    pub break_force: Option<f32>,
    /// The torque it breaks at, N·m (1e-9..=1e6). None: no torque breaks it. Not counted for a
    /// hinge (a parked motor holds whatever torque it is given) or a spring (it carries none).
    #[serde(default, deserialize_with = "check::de_break_torque")]
    pub break_torque: Option<f32>,
    /// Reserved for bending (nothing reads it yet): the torque a weld starts to bend at, N·m.
    #[serde(default, deserialize_with = "check::de_yield_torque")]
    pub yield_torque: Option<f32>,
    /// Reserved for bending (nothing reads it yet): the fastest it bends, rad/s, 0..=100.
    #[serde(default, deserialize_with = "check::de_bend_rate")]
    pub bend_rate: f32,
    /// Reserved for bending (nothing reads it yet): the bend it breaks at, rad, up to a turn.
    #[serde(default, deserialize_with = "check::de_max_bend")]
    pub max_bend: Option<f32>,
    /// The ticks in a row the load must be over a limit before it breaks, 1..=600 (default 2).
    /// A tick at k times the limit counts as k, so a blow at `hold` times the limit breaks it
    /// in its tick.
    #[serde(default = "default_hold", deserialize_with = "check::de_hold")]
    pub hold: u16,
    /// The effect a break plays, instead of `break_<kind>` of the effects table.
    #[serde(default, deserialize_with = "check::de_opt_effect")]
    pub effect: Option<String>,
    /// State: what it carried in the last tick the solver worked on it.
    #[serde(default)]
    pub load: Carried,
    /// State: the largest of each since it was made (or `joint.set {reset_peak}`).
    #[serde(default)]
    pub peak: Carried,
    /// State: ticks in a row over a limit, counted as `hold` says, 0..=600. At `hold` the next
    /// `joint.stress` breaks it (`joint.break` writes that).
    #[serde(default, deserialize_with = "check::de_over")]
    pub over: u16,
    /// Reserved for bending (nothing writes it yet): how far it has bent, rad.
    #[serde(default, deserialize_with = "check::de_bent")]
    pub bent: f32,
    /// State of the rule against false breaks: solved ticks left in which the load is read and
    /// not counted, 0..=600. 4 for a Stress that is new and for a hinge whose part was just
    /// put on; a scene states more for a structure that settles for longer.
    #[serde(default = "quiet_when_new", deserialize_with = "check::de_quiet")]
    pub quiet: u16,
    /// State of the same rule, for a hinge: the lock joint the count is of. Another joint on
    /// the pin (the part was taken off and put on) starts the count and the quiet ticks anew.
    #[serde(default)]
    pub joint: Option<Entity>,
}

impl Component for Stress {
    const NAME: &'static str = "joint.Stress";
}

impl Default for Stress {
    /// No limits, new: a gauge that waits its quiet ticks.
    fn default() -> Self {
        Stress {
            break_force: None,
            break_torque: None,
            yield_torque: None,
            bend_rate: 0.0,
            max_bend: None,
            hold: DEFAULT_HOLD,
            effect: None,
            load: Carried::default(),
            peak: Carried::default(),
            over: 0,
            bent: 0.0,
            quiet: QUIET_TICKS,
            joint: None,
        }
    }
}

/// What of its load a kind of connector is judged by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Counts {
    /// Force and torque: weld, screw, bolt, slide, dock.
    Both,
    /// Force only: a hinge, a spring.
    Force,
    /// Nothing: a rope (and its links) does not break; a grip and a raw joint are no
    /// connectors.
    Nothing,
}

pub(super) fn counts(kind: &str) -> Counts {
    match kind {
        "weld" | "screw" | "bolt" | "slide" | "dock" => Counts::Both,
        "hinge" | "spring" => Counts::Force,
        _ => Counts::Nothing,
    }
}

/// The arm `strength` gives a kind its `break_torque` by, m. None: the kind counts no torque.
pub fn arm(kind: &str) -> Option<f32> {
    match kind {
        "weld" => Some(WELD_ARM),
        "screw" => Some(SCREW_ARM),
        "bolt" => Some(BOLT_ARM),
        "slide" | "dock" => Some(SLIDE_ARM),
        _ => None,
    }
}

/// The limits of a connector, as `joint.make` and `joint.set` take them: every one stated.
#[derive(Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// The force it breaks at, N, 1e-9..=1e6. Left out: no force breaks it.
    #[serde(default)]
    pub break_force: Option<f32>,
    /// The torque it breaks at, N·m, 1e-9..=1e6. Left out: no torque breaks it. Refused for a
    /// hinge and a spring, which are judged by force only.
    #[serde(default)]
    pub break_torque: Option<f32>,
    /// The ticks in a row the load must be over a limit, 1..=600 (default 2). A tick at k
    /// times the limit counts as k.
    #[serde(default)]
    pub hold: Option<u16>,
    /// The effect a break plays, instead of `break_<kind>` (effect.list), 1 to 64 bytes.
    #[serde(default)]
    pub effect: Option<String>,
    /// Solved ticks in which the load is read and not counted, 0..=600 (default: 4 for a
    /// connector that had no Stress, else what is left). A long chain made in one go under
    /// gravity swings for a while: state how long.
    #[serde(default)]
    pub quiet: Option<u16>,
}

/// What a method asks of a connector's limits.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Asked {
    Strength(f32),
    Limits(Limits),
}

/// `strength` and `stress` of method `m` for a connector of `kind`, checked: at most one of
/// them, every number in its range, and nothing the kind does not count.
pub(super) fn asked(m: &str, kind: &str, strength: Option<f32>, stress: Option<&Limits>) -> Result<Option<Asked>, ApiError> {
    if strength.is_none() && stress.is_none() {
        return Ok(None);
    }
    if strength.is_some() && stress.is_some() {
        return Err(ApiError::invalid(format!("{m}: `strength` and `stress` both state the limits")).hint(
            "pass one of them: strength (N) is the short form, stress {break_force, break_torque, hold, effect, quiet} states each",
        ));
    }
    let c = counts(kind);
    if c == Counts::Nothing {
        let why = match kind {
            "rope" | "link" => "a rope does not break: it takes no limits".to_string(),
            _ => format!("a {kind} joint is not a connector: it takes no limits"),
        };
        return Err(refused(
            m,
            why,
            "joint.info reads a rope's tension (load.magnitude); hang the load from a weld, a screw, a hinge or a spring with a strength to let it go at a force",
        ));
    }
    let bad = |e: String, hint: &str| ApiError::invalid(format!("{m}: {e}")).hint(hint.to_string());
    if let Some(s) = strength {
        if !(s.is_finite() && (MIN_STRENGTH..=MAX_LIMIT).contains(&s)) {
            return Err(bad(
                format!("strength must be {MIN_STRENGTH:e}..={MAX_LIMIT:e} N, got {s:e}"),
                "the force it breaks at, N: a 22 g rod weighs 0.021 N in the workshop; a weld holding it by its end needs ten times that (its torque limit is strength x 5.5 mm)",
            ));
        }
        return Ok(Some(Asked::Strength(s)));
    }
    let l = stress.cloned().unwrap_or_default();
    if l.break_torque.is_some() && c == Counts::Force {
        let why = if kind == "hinge" {
            "a hinge is judged by force only: a parked motor holds whatever torque it is given, and a free hinge carries none"
        } else {
            "a spring pulls along its line: it carries a force and no torque"
        };
        return Err(bad(format!("break_torque is refused for a {kind}: {why}"), "state break_force (or strength) for it"));
    }
    let hint =
        "e.g. {\"break_force\": 0.5, \"break_torque\": 0.003}: N and N·m, each 1e-9..=1e6; hold 1..=600 ticks (default 2), quiet 0..=600";
    for (what, v) in [("break_force (N)", l.break_force), ("break_torque (N·m)", l.break_torque)] {
        if let Some(v) = v {
            check::limit(what, v).map_err(|e| bad(e, hint))?;
        }
    }
    if let Some(h) = l.hold {
        check::ticks("hold", h, 1, MAX_HOLD).map_err(|e| bad(e, hint))?;
    }
    if let Some(q) = l.quiet {
        check::ticks("quiet", q, 0, MAX_QUIET).map_err(|e| bad(e, hint))?;
    }
    if let Some(e) = &l.effect {
        check::effect(e).map_err(|e| bad(e, "effect.list lists the effects; leave it out for break_<kind>"))?;
    }
    Ok(Some(Asked::Limits(l)))
}

/// The Stress of a connector of `kind` once `asked` is given to it: the limits are what was
/// asked, the count starts anew, and what it has read so far stays. A connector that had none
/// waits its quiet ticks first.
pub(super) fn given(old: Option<&Stress>, kind: &str, asked: &Asked) -> Stress {
    let mut s = old.cloned().unwrap_or_default();
    match asked {
        Asked::Strength(x) => {
            s.break_force = Some(*x);
            s.break_torque = arm(kind).map(|a| (x * a).clamp(MIN_LIMIT, MAX_LIMIT));
        }
        Asked::Limits(l) => {
            s.break_force = l.break_force;
            s.break_torque = l.break_torque;
            s.hold = l.hold.unwrap_or(DEFAULT_HOLD);
            s.effect = l.effect.clone();
            if let Some(q) = l.quiet {
                s.quiet = q;
            }
        }
    }
    s.over = 0;
    s
}

/// Give connector `e` of `kind` what was asked (`joint.make`).
pub(super) fn give(app: &mut App, e: Entity, kind: &str, asked: &Asked) {
    let old = app.world.get_cloned::<Stress>(e);
    app.world.insert(e, given(old.as_ref(), kind, asked));
}

/// A tool item with a Stress (its kind file states one) hands its limits down to the
/// connector it makes: what the item's Stress has read or counted stays behind, and the
/// connector waits the quiet ticks the item states (4 when its file says nothing).
pub(crate) fn hand_down(app: &mut App, item: Entity, connector: Entity) {
    let Some(of_item) = app.world.get_cloned::<Stress>(item) else { return };
    let fresh = Stress { load: Carried::default(), peak: Carried::default(), over: 0, bent: 0.0, joint: None, ..of_item };
    app.world.insert(connector, fresh);
}

// ------------------------------------------------------------------------------------ the system

/// The connector a Stress is on, as the system needs it.
struct Watched {
    kind: &'static str,
    /// The joint that carries its load now (a hinge without a part: none).
    joint: Option<Entity>,
    hinge: bool,
    torque_counts: bool,
}

fn watched(
    e: Entity,
    fasteners: &gv_core::Store<Fastener>,
    anchors: &gv_core::Store<Anchor>,
    joints: &gv_core::Store<Joint>,
) -> Option<Watched> {
    if let Some(f) = fasteners.get(e) {
        // A rope's own links do not break.
        if f.kind == FastenerKind::Link {
            return None;
        }
        let kind = f.kind.name();
        return Some(Watched { kind, joint: joints.contains(e).then_some(e), hinge: false, torque_counts: counts(kind) == Counts::Both });
    }
    let a = anchors.get(e)?;
    Some(Watched { kind: "hinge", joint: a.lock.map(|l| l.joint), hinge: true, torque_counts: false })
}

/// How far over its limits a load is: the larger of force / break_force and, where the torque
/// counts, torque / break_torque. 0 without limits.
fn ratio(s: &Stress, load: Carried, torque_counts: bool) -> f32 {
    let f = s.break_force.map_or(0.0, |limit| load.force / limit);
    let t = if torque_counts { s.break_torque.map_or(0.0, |limit| load.torque / limit) } else { 0.0 };
    let r = f.max(t);
    if r.is_finite() { r } else { 0.0 }
}

/// A connector that breaks in this tick.
struct Due {
    e: Entity,
    kind: &'static str,
    ratio: f32,
    load: Carried,
    effect: Option<String>,
}

fn size(x: f32) -> f32 {
    if x.is_finite() { x.abs().min(MAX_LOAD) } else { 0.0 }
}

/// Tick 530: every connector with a Stress whose joint the solver worked on in this tick gets
/// its load, its peak and its count; what has been over a limit for `hold` ticks breaks now.
/// A joint that sleeps is not read and its Stress is not written: a world at rest writes
/// nothing here. With no Stress in the world it returns at once.
pub(super) fn stress(app: &mut App) {
    if app.world.store::<Stress>().is_empty() {
        return;
    }
    let (mut changed, mut due): (Vec<(Entity, Stress)>, Vec<Due>) = (Vec::new(), Vec::new());
    {
        let w = &app.world;
        let st = w.resource::<PhysicsState>();
        let (fasteners, anchors, joints) = (w.store::<Fastener>(), w.store::<Anchor>(), w.store::<Joint>());
        for (e, s) in w.store::<Stress>().iter() {
            let Some(on) = watched(e, &fasteners, &anchors, &joints) else { continue };
            let relocked = on.hinge && s.joint != on.joint;
            let solved = on.joint.and_then(|j| st.joint_load(j)).filter(|l| l.solved);
            // Asleep (or a pin that holds nothing), and not asked to break: nothing to read,
            // nothing to count, nothing to write.
            if !relocked && solved.is_none() && (on.joint.is_none() || s.over < s.hold) {
                continue;
            }
            let mut n = s.clone();
            // Another lock on the pin: what was counted was of the joint before it.
            if relocked {
                n.joint = on.joint;
                n.over = 0;
                if on.joint.is_some() {
                    n.quiet = n.quiet.max(QUIET_TICKS);
                }
            }
            if on.joint.is_none() {
                if n != *s {
                    changed.push((e, n));
                }
                continue;
            }
            if let Some(l) = solved {
                n.load = Carried { force: size((l.force[0] * l.force[0] + l.force[1] * l.force[1]).sqrt()), torque: size(l.torque) };
                n.peak = Carried { force: n.peak.force.max(n.load.force), torque: n.peak.torque.max(n.load.torque) };
            }
            // Asked for (`joint.break`), or counted before: it goes, asleep or not.
            let forced = n.over >= n.hold;
            let r = ratio(&n, n.load, on.torque_counts);
            if !forced && solved.is_some() {
                if n.quiet > 0 {
                    n.quiet -= 1;
                    n.over = 0;
                } else if r > 1.0 {
                    // A tick at k times the limit counts as k ticks at it.
                    let k = if r >= n.hold as f32 { n.hold } else { r as u16 };
                    n.over = n.over.saturating_add(k.max(1)).min(n.hold);
                } else {
                    n.over = 0;
                }
            }
            if n.over >= n.hold {
                due.push(Due { e, kind: on.kind, ratio: r, load: n.load, effect: n.effect.clone() });
            }
            if n != *s {
                changed.push((e, n));
            }
        }
    }
    for (e, n) in changed {
        if let Some(mut s) = app.world.get_mut::<Stress>(e) {
            *s = n;
        }
    }
    if due.is_empty() {
        return;
    }
    // The most overloaded first (then by entity): the order the signals and the effects of
    // one tick are in.
    due.sort_by(|a, b| b.ratio.total_cmp(&a.ratio).then(a.e.cmp(&b.e)));
    for d in due {
        break_now(app, d);
    }
    // What `build.delete` does after it removed a fastener: the board points nothing holds any
    // more go, and the physics world has no joint of what is gone.
    build::tidy(app);
    sync_world(&mut app.world);
}

/// The name of the effect a break of `kind` plays: the one its Stress states, else
/// `break_<kind>` when the effects table has it, else `break`. The table is not state and
/// nothing but the name of what is played depends on it.
fn break_effect(world: &World, kind: &str, stated: Option<String>) -> String {
    if let Some(e) = stated {
        return e;
    }
    let own = format!("break_{kind}");
    if effect::table(world).effects.contains_key(&own) { own } else { "break".to_string() }
}

/// Break connector `d.e` now: a fastener is removed, a hinge frees its part and keeps its pin;
/// `joint_broke` goes to both bodies and the effect plays at the point.
fn break_now(app: &mut App, d: Due) {
    let w = &app.world;
    let board = |e: Entity| w.has::<BoardPoint>(e);
    // The bodies (none: the board), the point and the layer it is drawn on.
    let (a, b, pos, layer, hinge) = if let Some(anchor) = w.get_cloned::<Anchor>(d.e) {
        let Some(l) = anchor.lock else { return };
        (anchor.host, Some(l.part), build::pin_pos(w, &anchor), anchor.layer, true)
    } else {
        let Some((ja, jb)) = w.get::<Joint>(d.e).map(|j| (j.a, j.b)) else { return };
        let layer = [ja, jb].iter().filter_map(|e| build::layer_of(w, *e)).max().unwrap_or(0);
        (Some(ja).filter(|e| !board(*e)), Some(jb).filter(|e| !board(*e)), build::joint_point(w, d.e), layer, false)
    };
    let pos = pos.filter(|p| finite2(*p));
    let name = break_effect(w, d.kind, d.effect);
    if hinge {
        build::unlock(app, d.e);
        if let Some(mut s) = app.world.get_mut::<Stress>(d.e) {
            s.over = 0;
            s.joint = None;
        }
    } else {
        app.world.despawn(d.e);
    }
    let data = json!({"joint": d.e, "kind": d.kind, "pos": pos, "a": a, "b": b, "force": d.load.force, "torque": d.load.torque});
    let mut told = None;
    for body in [a, b].into_iter().flatten() {
        if app.world.is_alive(body) && told != Some(body) {
            app.send_event(Signal { entity: body, name: "joint_broke".into(), data: data.clone() });
            told = Some(body);
        }
    }
    if let Some(pos) = pos {
        let strength = (BREAK_STRENGTH + (1.0 - BREAK_STRENGTH) * (d.ratio - 1.0).clamp(0.0, 1.0)).clamp(BREAK_STRENGTH, 1.0);
        let source = Source::Game("break", Some(d.e));
        effect::emit(app, Emit { effect: &name, pos, layer, strength, dir: [0.0, 1.0], pitch: 1.0, soft: 0.0, source });
    }
}

// ------------------------------------------------------------------------------------ API

/// A Stress as `joint.info`, `joint.list` and `joint.set` show it.
pub(super) fn shown(world: &World, connector: Entity) -> Value {
    match world.get::<Stress>(connector) {
        None => Value::Null,
        Some(s) => json!({
            "break_force": s.break_force,
            "break_torque": s.break_torque,
            "hold": s.hold,
            "effect": s.effect,
            "load": {"force": s.load.force, "torque": s.load.torque},
            "peak": {"force": s.peak.force, "torque": s.peak.torque},
            "over": s.over,
            "quiet": s.quiet,
        }),
    }
}

fn some<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetParams {
    /// A connector: a fastener's joint, a pin (a pin's lock joint answers as its hinge).
    joint: Entity,
    /// The short form, N, 1e-6..=1e6: `break_force` = strength and `break_torque` = strength ×
    /// the arm of the kind (weld 5.5 mm, screw 2.8 mm, bolt 3.4 mm, slide 6 mm; a hinge and a
    /// spring are judged by force only). `hold` and `effect` stay as they are.
    #[serde(default)]
    strength: Option<f32>,
    /// Every limit stated: what is left out is not a limit ({}: none, the load is only read).
    /// null takes the Stress away: the connector never breaks and its load is not kept.
    #[serde(default, deserialize_with = "some")]
    #[schemars(with = "Option<Limits>")]
    stress: Option<Option<Limits>>,
    /// Start the peak anew (default false).
    #[serde(default)]
    reset_peak: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BreakParams {
    /// A connector that can break: a weld, screw, bolt, slide or spring, or a hinge with a
    /// part on it (a pin's lock joint answers as its hinge).
    joint: Entity,
}

/// `e` as a connector a Stress can be on, for method `m`.
fn connector(app: &App, m: &str, e: Entity) -> Result<Seen, ApiError> {
    let w = &app.world;
    if !w.is_alive(e) {
        return Err(ApiError::not_found("entity", e).hint(format!("{m}: joint.list lists the connectors")));
    }
    let Some(s) = seen(w, e) else {
        return Err(ApiError::bad_state(format!("{m}: {e} is not a connector"))
            .hint("pass a fastener's joint or a pin: joint.list lists the connectors (with `entity`: those on one body)"));
    };
    if matches!(s.kind, "grip" | "raw") {
        return Err(refused(
            m,
            format!("{e} is a {} joint, not a connector: nothing here made it", s.kind),
            "pass a weld, screw, bolt, slide, spring or hinge (joint.list); a hand lets go with hand.grab {on: false}",
        ));
    }
    Ok(s)
}

/// Wake the bodies of a connector: what was just asked of it is judged by the next tick's
/// load, and a joint that sleeps is not read.
fn wake(app: &App, s: &Seen) {
    let mut st = app.world.resource_mut::<PhysicsState>();
    for e in [s.a, s.b].into_iter().flatten() {
        if let Some(h) = st.body_handle(e) {
            st.world.wake_up(h, true);
        }
    }
}

/// `joint.set`: give a connector limits, change them or take them away; start its peak anew.
pub(super) fn set(app: &mut App, p: SetParams) -> Result<Value, ApiError> {
    const M: &str = "joint.set";
    let s = connector(app, M, p.joint)?;
    let old = app.world.get_cloned::<Stress>(s.connector);
    let limits = p.stress.as_ref().and_then(|l| l.as_ref());
    let want = asked(M, s.kind, p.strength, limits)?;
    let takes_away = matches!(p.stress, Some(None));
    if takes_away && p.strength.is_some() {
        return Err(ApiError::invalid(format!("{M}: `strength` gives limits and `stress: null` takes them away")).hint("pass one of them"));
    }
    if takes_away && counts(s.kind) == Counts::Nothing {
        return Err(refused(M, format!("a {} has no limits to take away: it does not break", s.kind), "joint.info reads its tension"));
    }
    let new = match (&want, takes_away) {
        (Some(a), _) => Some(given(old.as_ref(), s.kind, a)),
        (None, true) => None,
        (None, false) => {
            if !p.reset_peak {
                return Err(ApiError::invalid(format!("{M}: nothing to set"))
                    .hint("pass strength (N), stress {break_force, break_torque, hold, effect, quiet} (null: no limits any more), or reset_peak: true"));
            }
            let Some(old) = old.clone() else {
                return Err(refused(
                    M,
                    format!("{} has no Stress: there is no peak to start anew", s.connector),
                    "give it limits first (strength, or stress {}: its load and peak are then kept and nothing breaks it)",
                ));
            };
            Some(old)
        }
    };
    let new = new.map(|mut n| {
        if p.reset_peak {
            n.peak = Carried::default();
        }
        n
    });
    match &new {
        Some(n) if old.as_ref() != Some(n) => {
            app.world.insert(s.connector, n.clone());
        }
        None if old.is_some() => {
            app.world.remove::<Stress>(s.connector);
        }
        _ => {}
    }
    if want.is_some() {
        wake(app, &s);
    }
    Ok(json!({"connector": s.connector, "kind": s.kind, "stress": shown(&app.world, s.connector)}))
}

/// `joint.break`: the connector is over its limit as of now; the next `joint.stress` breaks
/// it (inside a tick, as everything that happens: ADR 0009, principle 5).
pub(super) fn break_(app: &mut App, p: BreakParams) -> Result<Value, ApiError> {
    const M: &str = "joint.break";
    let s = connector(app, M, p.joint)?;
    if counts(s.kind) == Counts::Nothing {
        return Err(refused(
            M,
            format!("a {} does not break", s.kind),
            "build.delete removes a rope; a weld, screw, bolt, slide, spring or a hinge with a part on it breaks",
        ));
    }
    if s.joint.is_none() {
        return Err(refused(
            M,
            format!("{} {} holds nothing: there is nothing to break", s.kind, s.connector),
            "joint.list shows what is on a pin (b); build.delete removes the pin itself",
        ));
    }
    // A connector without limits gets a Stress that is already over.
    let mut n = app.world.get_cloned::<Stress>(s.connector).unwrap_or(Stress { quiet: 0, ..Stress::default() });
    n.over = n.hold;
    if s.kind == "hinge" {
        n.joint = s.joint;
    }
    let (over, hold) = (n.over, n.hold);
    app.world.insert(s.connector, n);
    Ok(json!({"connector": s.connector, "kind": s.kind, "over": over, "hold": hold}))
}
