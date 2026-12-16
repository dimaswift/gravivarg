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
//! A fixed connector (weld, screw, bolt) with a `yield_torque` **bends** before it breaks: in a
//! tick whose torque is over it, the rest angle of its joint moves the way the load pushes, by
//! `bend_rate` × dt × min(1, (|torque| − yield) / yield), and the side that hangs on it turns
//! with it, downhill only, kept out of what it is welded to and of everything else
//! ([`super::bend`]). `bent` is the sum of the steps and stays when the load goes (plastic);
//! past `max_bend`, or where a turn would tear it open, the connector breaks. Welds, screws and
//! bolts that join the same two bodies are judged by their shares of the load they carry
//! together (`bend::shares`). `joint_bent` is sent when a bend starts, and it creaks as it goes
//! ([`Bending`] remembers that it is at it).
use super::{Seen, bend, finite2, seen};
use crate::build::{self, Anchor, Fastener, FastenerKind};
use crate::connect::refused;
use crate::effect::{self, Emit, Source};
use gv_core::{ApiError, App, Component, Deserialize, Entity, JsonSchema, Serialize, Signal, Value, World, json};
use gv_physics::{Joint, JointKind, PhysicsState, sync_world};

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
/// A connector that keeps bending is heard again each time it has bent this much more, rad
/// (2.9 degrees: a weld that sags at 1 rad/s ticks twenty times in a second, which is a creak;
/// one that creeps ticks now and then).
pub const CREAK_EVERY: f32 = 0.05;
/// How far a connector bends at most, rad (a turn): `bent` stays within it either way, and a
/// connector without a `max_bend` that has bent a turn bends no further.
pub const MAX_BENT: f32 = std::f32::consts::TAU;
/// `bend_rate` is within this, rad/s (0: it does not bend): a twelfth of a radian a tick. Up
/// to it a bend moves the side it turns little enough in a tick that the solver's give in the
/// joints of that side follows without springing: with a 40 g weight welded on a bending rod
/// the sum of height, motion and what that give holds rises in a tick by 1.3e-6 of the
/// bodies' energy at most (2.4e-7 J, the defaults), and the rod rests within a degree of the
/// statics; at 7 rad/s 3.1e-6, at 10 1.3e-5 and at 30 rad/s 3.6e-4, 12 degrees past them
/// (joint.md, "How fast it may bend").
pub const MAX_BEND_RATE: f32 = 5.0;
/// What `joint.make` and `joint.set` give a `yield_torque` that states no rate, rad/s.
pub const DEFAULT_BEND_RATE: f32 = 1.0;
/// The least `max_bend`, rad.
pub const MIN_MAX_BEND: f32 = 1.0e-6;
/// The least `bend_rate` `joint.make` and `joint.set` take, rad/s (0, which data may state,
/// is a rate that does not bend).
pub const MIN_BEND_RATE: f32 = 1.0e-6;
/// `strength` gives a weld a `yield_torque` of this part of its `break_torque`, and this
/// `max_bend`, rad (docs/systems/joint.md, "The short form": chosen by looking).
pub const WELD_YIELD_PART: f32 = 0.5;
pub const WELD_MAX_BEND: f32 = 0.5;
/// A bend that paused for fewer solved ticks than this goes on: it does not start anew, says
/// no second `joint_bent` and makes no second first creak (half a second).
pub const BEND_PAUSE: u16 = 30;
/// The strength of a bend's effect when it creeps: it rises to 1 at the full `bend_rate`.
pub const BEND_STRENGTH: f32 = 0.5;

/// The kinds that bend over a `yield_torque`: the fixed ones.
pub(super) fn bends(kind: &str) -> bool {
    matches!(kind, "weld" | "screw" | "bolt")
}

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
    pub(super) fn within(what: &str, v: f32, lo: f32, hi: f32) -> Result<f32, String> {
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
        v.map(|x| within("max_bend (rad)", x, MIN_MAX_BEND, MAX_BENT)).transpose().map_err(D::Error::custom)
    }
    pub fn de_bend_rate<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        within("bend_rate (rad/s)", f32::deserialize(d)?, 0.0, MAX_BEND_RATE).map_err(D::Error::custom)
    }
    pub fn de_bent<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        within("bent (rad)", f32::deserialize(d)?, -MAX_BENT, MAX_BENT).map_err(D::Error::custom)
    }
    pub fn de_still<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        ticks("still", u16::deserialize(d)?, 0, BEND_PAUSE).map_err(D::Error::custom)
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
    /// The torque a weld, a screw or a bolt starts to bend at, N·m (1e-9..=1e6). None: it does
    /// not bend. Not read for any other kind.
    #[serde(default, deserialize_with = "check::de_yield_torque")]
    pub yield_torque: Option<f32>,
    /// The fastest it bends, rad/s, 0..=5: at twice the yield torque or more. Just over the
    /// yield torque it creeps: `bend_rate` × min(1, (torque − yield) / yield). 0 (the default
    /// of a Stress written as data): it does not bend.
    #[serde(default, deserialize_with = "check::de_bend_rate")]
    pub bend_rate: f32,
    /// The bend it breaks at, rad, 1e-6 up to a turn. None: bending never breaks it.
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
    /// State: how far it has bent, rad, within a turn either way: the sum of the steps its
    /// joint's rest angle (of its second body against its first) has made. It stays when the
    /// load goes; `joint.set {bent}` is the only thing that takes a bend out.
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

/// `joint.Bending`: on a connector that bends, from the tick its bend starts until it has
/// made no step for [`BEND_PAUSE`] solved ticks, or falls asleep. It is what tells a bend that
/// goes on from one that starts (`joint_bent`, the first creak), and it is state like the
/// Stress beside it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Bending {
    /// Solved ticks since its last step, 0..=30: 0 while it bends.
    #[serde(default, deserialize_with = "check::de_still")]
    pub still: u16,
}

impl Component for Bending {
    const NAME: &'static str = "joint.Bending";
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
    /// weld, screw, bolt: the torque it starts to bend at, N·m, 1e-9..=1e6. Left out: it
    /// does not bend. Over it the connector gives the way the load pushes, and stays bent.
    #[serde(default)]
    pub yield_torque: Option<f32>,
    /// With `yield_torque`: the fastest it bends, rad/s, 1e-6..=5 (default 1): at twice the
    /// yield torque or more; just over it, it creeps.
    #[serde(default)]
    pub bend_rate: Option<f32>,
    /// With `yield_torque`: the bend it breaks at, rad, 1e-6..=6.2832. Left out: bending
    /// never breaks it (it sags until its torque has fallen to the yield torque).
    #[serde(default)]
    pub max_bend: Option<f32>,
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
            "pass one of them: strength (N) is the short form, stress {break_force, break_torque, hold, effect, quiet, yield_torque, bend_rate, max_bend} states each",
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
                "the force it breaks at, N: a 22 g rod weighs 0.021 N in the workshop; a weld holding it level by its end needs twenty times that (it breaks at a torque of strength x 5.5 mm and starts to bend at half of it)",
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
    if l.yield_torque.is_some() && !bends(kind) {
        return Err(bad(
            format!(
                "yield_torque is refused for a {kind}: only a weld, a screw and a bolt bend (a fixed joint gives; a {kind} moves as it is)"
            ),
            "state break_force (or strength) for it; make the connection a weld to let it sag before it snaps",
        ));
    }
    if l.yield_torque.is_none()
        && let Some(what) =
            [("bend_rate", l.bend_rate.is_some()), ("max_bend", l.max_bend.is_some())].iter().find(|(_, set)| *set).map(|(n, _)| *n)
    {
        return Err(bad(
            format!("{what} without yield_torque: a connector bends over its yield torque, and none is stated"),
            "state yield_torque (N·m) with it, e.g. {\"yield_torque\": 0.0006, \"bend_rate\": 1, \"max_bend\": 0.5}",
        ));
    }
    let hint = "e.g. {\"break_force\": 0.5, \"break_torque\": 0.003, \"yield_torque\": 0.0015}: N and N·m, each 1e-9..=1e6; hold 1..=600 ticks (default 2), quiet 0..=600; bend_rate 1e-6..=5 rad/s (default 1), max_bend 1e-6..=6.2832 rad";
    for (what, v) in [("break_force (N)", l.break_force), ("break_torque (N·m)", l.break_torque), ("yield_torque (N·m)", l.yield_torque)]
    {
        if let Some(v) = v {
            check::limit(what, v).map_err(|e| bad(e, hint))?;
        }
    }
    if let Some(r) = l.bend_rate {
        check::within("bend_rate (rad/s)", r, MIN_BEND_RATE, MAX_BEND_RATE).map_err(|e| bad(e, hint))?;
    }
    if let Some(m) = l.max_bend {
        check::within("max_bend (rad)", m, MIN_MAX_BEND, MAX_BENT).map_err(|e| bad(e, hint))?;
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
/// asked, the count starts anew, and what it has read so far and how far it has bent stay. A
/// connector that had none waits its quiet ticks first.
pub(super) fn given(old: Option<&Stress>, kind: &str, asked: &Asked) -> Stress {
    let mut s = old.cloned().unwrap_or_default();
    match asked {
        Asked::Strength(x) => {
            s.break_force = Some(*x);
            s.break_torque = arm(kind).map(|a| (x * a).clamp(MIN_LIMIT, MAX_LIMIT));
            // A weld is a bead of metal: it gives before it tears. A screw and a bolt hold by
            // the friction under their head, which holds or lets go: `strength` gives them no
            // yield (`stress {yield_torque}` does).
            (s.yield_torque, s.bend_rate, s.max_bend) = match (kind, s.break_torque) {
                ("weld", Some(t)) => (Some((t * WELD_YIELD_PART).clamp(MIN_LIMIT, MAX_LIMIT)), DEFAULT_BEND_RATE, Some(WELD_MAX_BEND)),
                _ => (None, 0.0, None),
            };
        }
        Asked::Limits(l) => {
            s.break_force = l.break_force;
            s.break_torque = l.break_torque;
            s.hold = l.hold.unwrap_or(DEFAULT_HOLD);
            s.effect = l.effect.clone();
            if let Some(q) = l.quiet {
                s.quiet = q;
            }
            s.yield_torque = l.yield_torque;
            s.bend_rate = if l.yield_torque.is_some() { l.bend_rate.unwrap_or(DEFAULT_BEND_RATE) } else { 0.0 };
            s.max_bend = l.max_bend;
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
    /// A fixed kind (weld, screw, bolt): it bends over its `yield_torque`.
    bends: bool,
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
        return Some(Watched {
            kind,
            joint: joints.contains(e).then_some(e),
            hinge: false,
            torque_counts: counts(kind) == Counts::Both,
            bends: bends(kind),
        });
    }
    let a = anchors.get(e)?;
    Some(Watched { kind: "hinge", joint: a.lock.map(|l| l.joint), hinge: true, torque_counts: false, bends: false })
}

/// How far over its limits a load is: the larger of force / break_force and, where the torque
/// counts, torque / break_torque. 0 without limits.
fn ratio(s: &Stress, load: Carried, torque_counts: bool) -> f32 {
    let f = s.break_force.map_or(0.0, |limit| load.force / limit);
    let t = if torque_counts { s.break_torque.map_or(0.0, |limit| load.torque / limit) } else { 0.0 };
    let r = f.max(t);
    if r.is_finite() { r } else { 0.0 }
}

/// How near a connector of `kind` is to breaking, as a share of the limit it is nearest: the
/// largest of load.force / break_force, load.torque / break_torque (where the torque counts for
/// the kind) and |bent| / max_bend (a weld, a screw, a bolt). 0 without limits; 1 is a limit
/// (over it for `hold` ticks, it breaks; at it bent, it breaks). Derived from the Stress as the
/// last solved tick left it: what `joint.info` shows (`stress.strain`), the inspector's gauge
/// and the hint drawn on a strained connector ([`super::hint`]) read the same number.
pub fn strain(s: &Stress, kind: &str) -> f32 {
    let load = ratio(s, s.load, counts(kind) == Counts::Both);
    let bend = match s.max_bend {
        Some(m) if bends(kind) => s.bent.abs() / m,
        _ => 0.0,
    };
    let x = load.max(bend);
    if x.is_finite() { x.max(0.0) } else { 0.0 }
}

/// The kind of connector `e` is to its Stress: a fastener's kind, "hinge" for a pin, "" else.
pub(crate) fn kind_of(world: &World, e: Entity) -> &'static str {
    match world.get::<Fastener>(e) {
        Some(f) => f.kind.name(),
        None if world.has::<Anchor>(e) => "hinge",
        None => "",
    }
}

/// A connector that breaks in this tick.
struct Due {
    e: Entity,
    kind: &'static str,
    ratio: f32,
    load: Carried,
    effect: Option<String>,
    why: &'static str,
    bent: f32,
}

/// A fixed connector that bent in this tick: what is heard and said of it.
struct Bent {
    e: Entity,
    kind: &'static str,
    /// The torque that bent it, N·m (its size), and how far it has bent in all, rad.
    torque: f32,
    bent: f32,
    /// It was not bending: `joint_bent` is sent and it creaks.
    starts: bool,
    /// |bent| passed another [`CREAK_EVERY`]: it creaks again.
    creaks: bool,
    /// How fast it bends, 0..=1 of its `bend_rate`.
    speed: f32,
}

/// A fixed connector over its yield torque in a judged tick: it bends unless nothing can turn.
struct Want {
    e: Entity,
    kind: &'static str,
    /// The step asked for (signed, rad) and how fast that is (0..=1 of `bend_rate`).
    step: f32,
    speed: f32,
    /// Its Stress as the tick leaves it so far, how far over its limits it is, and why.
    n: Stress,
    ratio: f32,
    why: &'static str,
    bending: Option<Bending>,
}

fn size(x: f32) -> f32 {
    if x.is_finite() { x.abs().min(MAX_LOAD) } else { 0.0 }
}

/// Tick 530: every connector with a Stress whose joint the solver worked on in this tick gets
/// its load, its peak and its count; what has been over a limit for `hold` ticks breaks now,
/// and a fixed connector over its yield torque bends. A joint that sleeps is not read and its
/// Stress is not written: a world at rest writes nothing here. With no Stress in the world it
/// returns at once.
pub(super) fn stress(app: &mut App) {
    if app.world.store::<Stress>().is_empty() {
        // What a Stress that was taken away left behind.
        if !app.world.store::<Bending>().is_empty() {
            let stale: Vec<Entity> = app.world.store::<Bending>().iter().map(|(e, _)| e).collect();
            for e in stale {
                app.world.remove::<Bending>(e);
            }
        }
        return;
    }
    let dt = app.world.try_resource::<gv_core::Time>().map(|t| t.dt).filter(|dt| dt.is_finite() && *dt > 0.0).unwrap_or(1.0 / 60.0);
    let (mut changed, mut due, mut wants): (Vec<(Entity, Stress)>, Vec<Due>, Vec<Want>) = (Vec::new(), Vec::new(), Vec::new());
    // The connectors whose bend goes on or pauses: what their `joint.Bending` becomes (None: it
    // goes).
    let mut pauses: Vec<(Entity, Option<Bending>)> = Vec::new();
    // The joints by body (and the boxes the bends look things up in): kept between ticks
    // (bend.rs). Nothing but the bends writes a joint before it is put back.
    let mut bender = bend::Bender::take(&mut app.world);
    {
        let w = &app.world;
        let st = w.resource::<PhysicsState>();
        let (fasteners, anchors, joints) = (w.store::<Fastener>(), w.store::<Anchor>(), w.store::<Joint>());
        let (stresses, bendings) = (w.store::<Stress>(), w.store::<Bending>());
        // Fixed connectors that hold the same two bodies are judged by their shares of the
        // group's load, and do not bend (bend.rs).
        let (shared, grouped) = bend::shares(w, &st, bender.groups());
        // Nothing that sleeps is bending, and nothing without a Stress: such a `joint.Bending`
        // goes (once: a world at rest has none and writes nothing).
        for (e, _) in bendings.iter() {
            let awake = stresses.contains(e)
                && watched(e, &fasteners, &anchors, &joints)
                    .and_then(|on| on.joint)
                    .and_then(|j| st.joint_load(j))
                    .is_some_and(|l| l.solved);
            if !awake {
                pauses.push((e, None));
            }
        }
        for (e, s) in stresses.iter() {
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
                n.load = match shared.get(&e) {
                    Some(c) => Carried { force: size(c.force), torque: size(c.torque) },
                    None => Carried { force: size((l.force[0] * l.force[0] + l.force[1] * l.force[1]).sqrt()), torque: size(l.torque) },
                };
                n.peak = Carried { force: n.peak.force.max(n.load.force), torque: n.peak.torque.max(n.load.torque) };
            }
            // Asked for (`joint.break`), or counted before: it goes, asleep or not.
            let forced = n.over >= n.hold;
            let r = ratio(&n, n.load, on.torque_counts);
            // The tick is judged: the solver worked on the joint and its quiet ticks are over.
            let mut judged = false;
            if !forced && solved.is_some() {
                if n.quiet > 0 {
                    n.quiet -= 1;
                    n.over = 0;
                } else if r > 1.0 {
                    judged = true;
                    // A tick at k times the limit counts as k ticks at it.
                    let k = if r >= n.hold as f32 { n.hold } else { r as u16 };
                    n.over = n.over.saturating_add(k.max(1)).min(n.hold);
                } else {
                    judged = true;
                    n.over = 0;
                }
            }
            let why = if forced { "asked" } else { why_of(&n, n.load, on.torque_counts) };
            // A fixed connector over its yield torque bends in a tick that is judged, unless
            // it breaks in it (the step is made below, once nothing is borrowed).
            let bending = bendings.get(e);
            if judged
                && on.bends
                && n.over < n.hold
                && !grouped.contains(&e)
                && let (Some(l), Some(j)) = (solved, joints.get(e))
                && matches!(j.kind, JointKind::Fixed { .. })
                && let Some((step, speed)) = bend_step(&n, l.torque, dt)
            {
                wants.push(Want { e, kind: on.kind, step, speed, n, ratio: r, why, bending: bending.copied() });
                continue;
            }
            // A solved tick without a step: the bend pauses, and after [`BEND_PAUSE`] of them
            // it is over.
            if solved.is_some()
                && let Some(b) = bending
            {
                let still = b.still.saturating_add(1);
                pauses.push((e, (still < BEND_PAUSE).then_some(Bending { still })));
            }
            if n.over >= n.hold {
                due.push(Due { e, kind: on.kind, ratio: r, load: n.load, effect: n.effect.clone(), why, bent: n.bent });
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
    for (e, b) in pauses {
        match b {
            Some(b) => {
                app.world.insert(e, b);
            }
            None => {
                app.world.remove::<Bending>(e);
            }
        }
    }
    if !wants.is_empty() {
        bender.boxes_now(&app.world);
        // What pushes the bodies besides their weight (the hands; the springs are kept with the
        // joints): what may pay for a step that lifts a side (bend.rs, `Lift`).
        bender.pushes_now(&app.world);
        // The physics world agrees with the components (nothing but build.follow ran since the
        // write-back, and it moves no body): what the bends write is all it needs after them.
        let agreed = gv_physics::agreement(&app.world);
        let mut written = bend::Written::default();
        // Bends in series are worked out together and made at once (bend.rs); the others one
        // by one, as their wants come.
        let asks: Vec<(Entity, f32)> = wants.iter().map(|w| (w.e, asks_for(w))).collect();
        let plans = bender.plan(&app.world, &asks);
        let mut wants: Vec<Option<Want>> = wants.into_iter().map(Some).collect();
        // What perf.stats shows of the last tick that bent: bends made in series, series made
        // one by one (they would have pushed something into something), bends made alone.
        let (mut in_series, mut unmade, mut alone) = (0usize, 0usize, 0usize);
        for plan in plans {
            let settled = match plan {
                bend::Plan::One(k, side) => {
                    alone += 1;
                    wants[k].take().map(|w| bent_now(app, &mut bender, &mut written, w, side)).into_iter().collect()
                }
                bend::Plan::Held(k) => wants[k].take().map(|w| settle(app, w, Some(Err(bend::Stop::Held)))).into_iter().collect(),
                bend::Plan::Series(series) => {
                    let made = {
                        let st = app.world.resource::<PhysicsState>();
                        bender.series(&app.world, &st, &series, &asks)
                    };
                    match made {
                        Some(made) => {
                            in_series += series.wants.len();
                            let mut results = bend::make_series(&mut app.world, made, &mut written);
                            results.sort_by_key(|(k, _)| *k);
                            results.into_iter().filter_map(|(k, r)| wants[k].take().map(|w| settle(app, w, Some(r)))).collect()
                        }
                        // It would push something into something: one by one.
                        None => {
                            unmade += 1;
                            series
                                .wants
                                .iter()
                                .filter_map(|k| wants[*k].take())
                                .map(|w| bent_now(app, &mut bender, &mut written, w, None))
                                .collect::<Vec<_>>()
                        }
                    }
                }
            };
            due.extend(settled.into_iter().flatten());
        }
        let bender_refreshed = bender.refreshed;
        app.perf.gauge("joint.bends_in_series", in_series as f64);
        app.perf.gauge("joint.series_one_by_one", unmade as f64);
        app.perf.gauge("joint.bends_alone", alone as f64);
        app.perf.gauge("joint.bend_boxes_refreshed", bender_refreshed as f64);
        // What turned is where it is for the physics queries between the ticks too.
        let whole = gv_physics::sync_written(&mut app.world, agreed, &written.bodies, &written.joints);
        app.perf.gauge("joint.bend_sync_all", if whole { 1.0 } else { 0.0 });
    }
    bender.keep(&mut app.world);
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

/// A connector that wants to bend in this tick bends (bend.rs: its free side turns about its
/// point at once), or it cannot (both sides are held, or the turn would push something into
/// something) and the step is not made. Its Stress, its `joint.Bending`, what is said and heard
/// follow what was made. Returns it when it breaks in this tick (bent past its `max_bend`).
fn bent_now(app: &mut App, bender: &mut bend::Bender, written: &mut bend::Written, want: Want, side: Option<bend::Side>) -> Option<Due> {
    let bend = asks_for(&want);
    let made = (bend != 0.0).then(|| {
        let turn = {
            let st = app.world.resource::<PhysicsState>();
            let t = bender.turn(&app.world, &st, want.e, bend, side, want.n.yield_torque.unwrap_or(0.0));
            if let Ok(t) = &t {
                bender.made(&st, t);
            }
            t
        };
        turn.map(|t| {
            let done = t.bent;
            bend::make(&mut app.world, want.e, t, written);
            done
        })
    });
    settle(app, want, made)
}

/// The bend a want asks for in this tick, rad (of b against a): its step, as much of it as
/// `bent` can hold (it stays within a turn). 0: none.
fn asks_for(want: &Want) -> f32 {
    let was = want.n.bent;
    let now = (was + want.step).clamp(-MAX_BENT, MAX_BENT);
    if now != was { now - was } else { 0.0 }
}

/// What follows a want's bend: `made` is the bend it made (of b against a, rad), or why it made
/// none (None: it asked for none). Its Stress, its `joint.Bending`, what is said and heard.
/// Returns it when it breaks in this tick (bent past its `max_bend`, or torn).
fn settle(app: &mut App, want: Want, made: Option<Result<f32, bend::Stop>>) -> Option<Due> {
    let Want { e, kind, step, speed, mut n, ratio, mut why, bending } = want;
    let was = n.bent;
    let now = (was + step).clamp(-MAX_BENT, MAX_BENT);
    let mut stepped = false;
    if let Some(turn) = made {
        if n.max_bend.is_some_and(|max| now.abs() >= max) {
            // Bent as far as it goes: it makes the step and breaks, in this tick (the side
            // lets go where `bent` says it is).
            n.bent = now;
            n.over = n.hold;
            why = "bent";
            stepped = true;
        } else {
            if turn == Err(bend::Stop::Tears) {
                // It presses on the part it holds and would turn on that edge further than a
                // connector tears open (bend.rs, TEAR): it breaks, bent, in this tick.
                n.over = n.hold;
                why = "bent";
            }
            if let Ok(done) = turn {
                let now = (was + done).clamp(-MAX_BENT, MAX_BENT);
                n.bent = now;
                stepped = true;
                let every = |x: f32| (x.abs() / CREAK_EVERY) as u32;
                let b =
                    Bent { e, kind, torque: n.load.torque, bent: now, starts: bending.is_none(), creaks: every(now) != every(was), speed };
                if bending.is_none_or(|b| b.still != 0) {
                    app.world.insert(e, Bending { still: 0 });
                }
                bend_now(app, b);
            }
        }
    }
    // A solved tick without a step: the bend pauses, and after [`BEND_PAUSE`] of them it is
    // over.
    if !stepped && let Some(b) = bending {
        let still = b.still.saturating_add(1);
        if still < BEND_PAUSE {
            app.world.insert(e, Bending { still });
        } else {
            app.world.remove::<Bending>(e);
        }
    }
    let due = (n.over >= n.hold).then(|| Due { e, kind, ratio, load: n.load, effect: n.effect.clone(), why, bent: n.bent });
    if app.world.get::<Stress>(e).is_some_and(|s| *s != n)
        && let Some(mut s) = app.world.get_mut::<Stress>(e)
    {
        *s = n;
    }
    due
}

/// Which limit a load is over by the most: "force" or "torque".
fn why_of(s: &Stress, load: Carried, torque_counts: bool) -> &'static str {
    let f = s.break_force.map_or(0.0, |limit| load.force / limit);
    let t = if torque_counts { s.break_torque.map_or(0.0, |limit| load.torque / limit) } else { 0.0 };
    if t > f { "torque" } else { "force" }
}

/// The step the rest angle of a fixed connector makes in a tick in which its joint applied
/// `torque` to its second body, rad, signed, and how fast that is (0..=1 of `bend_rate`).
/// None: it does not bend.
fn bend_step(s: &Stress, torque: f32, dt: f32) -> Option<(f32, f32)> {
    let y = s.yield_torque?;
    let over = (torque.abs() - y) / y;
    if !(over.is_finite() && over > 0.0 && s.bend_rate > 0.0) {
        return None;
    }
    let speed = over.min(1.0);
    let step = s.bend_rate * dt * speed;
    // `torque` is what the joint applied to its second body to hold it against the load
    // (physics.md, "Joint load"): the load turns that body the other way, and the rest angle
    // is the angle of the second body against the first.
    Some((if torque > 0.0 { -step } else { step }, speed))
}

/// What a fastener holds: its two bodies (None: the board), the point it holds them at
/// (None: not a finite one) and the layer it is drawn on.
type Held = (Option<Entity>, Option<Entity>, Option<[f32; 2]>, i32);

/// The bodies a fastener joins, where it holds them and the layer it is drawn on.
fn fastened(w: &World, e: Entity) -> Option<Held> {
    let (ja, jb) = w.get::<Joint>(e).map(|j| (j.a, j.b))?;
    let board = |e: Entity| build::is_board_point(w, e);
    let layer = [ja, jb].iter().filter_map(|e| build::layer_of(w, *e)).max().unwrap_or(0);
    Some((Some(ja).filter(|e| !board(*e)), Some(jb).filter(|e| !board(*e)), build::joint_point(w, e).filter(|p| finite2(*p)), layer))
}

/// `data` goes to both bodies as signal `name` (once when they are one, to none that is gone).
fn tell(app: &mut App, bodies: [Option<Entity>; 2], name: &'static str, data: &Value) {
    let mut told = None;
    for body in bodies.into_iter().flatten() {
        if app.world.is_alive(body) && told != Some(body) {
            app.send_event(Signal { entity: body, name: name.into(), data: data.clone() });
            told = Some(body);
        }
    }
}

/// The name of the effect a bend or a break of `kind` plays: `<what>_<kind>` when the effects
/// table has it, else `<what>`. The table is not state and nothing but the name of what is
/// played depends on it.
fn effect_of(world: &World, what: &str, kind: &str) -> String {
    let own = format!("{what}_{kind}");
    if effect::table(world).effects.contains_key(&own) { own } else { what.to_string() }
}

/// What a connector that bent says and plays: `joint_bent` goes to both bodies when the bend
/// starts, and it creaks when it starts and for every [`CREAK_EVERY`] it bends on.
fn bend_now(app: &mut App, b: Bent) {
    if !(b.starts || b.creaks) {
        return;
    }
    let Some((a, body_b, pos, layer)) = fastened(&app.world, b.e) else { return };
    if b.starts {
        let data = json!({"joint": b.e, "kind": b.kind, "pos": pos, "a": a, "b": body_b, "torque": b.torque, "bent": b.bent});
        tell(app, [a, body_b], "joint_bent", &data);
    }
    if let Some(pos) = pos {
        let name = effect_of(&app.world, "bend", b.kind);
        let strength = (BEND_STRENGTH + (1.0 - BEND_STRENGTH) * b.speed).clamp(BEND_STRENGTH, 1.0);
        let source = Source::Game("bend", Some(b.e));
        effect::emit(app, Emit { effect: &name, pos, layer, strength, dir: [0.0, 1.0], pitch: 1.0, soft: 0.0, source });
    }
}

/// Break connector `d.e` now: a fastener is removed, a hinge frees its part and keeps its pin;
/// `joint_broke` goes to both bodies and the effect plays at the point (the one its Stress
/// states, else `break_<kind>`, else `break`).
fn break_now(app: &mut App, d: Due) {
    let w = &app.world;
    // The bodies (none: the board), the point and the layer it is drawn on.
    let (a, b, pos, layer, hinge) = if let Some(anchor) = w.get_cloned::<Anchor>(d.e) {
        let Some(l) = anchor.lock else { return };
        (anchor.host, Some(l.part), build::pin_pos(w, &anchor).filter(|p| finite2(*p)), anchor.layer, true)
    } else {
        let Some((a, b, pos, layer)) = fastened(w, d.e) else { return };
        (a, b, pos, layer, false)
    };
    let name = d.effect.clone().unwrap_or_else(|| effect_of(w, "break", d.kind));
    if hinge {
        build::unlock(app, d.e);
        if let Some(mut s) = app.world.get_mut::<Stress>(d.e) {
            s.over = 0;
            s.joint = None;
        }
    } else {
        app.world.despawn(d.e);
    }
    let data = json!({
        "joint": d.e,
        "kind": d.kind,
        "pos": pos,
        "a": a,
        "b": b,
        "force": d.load.force,
        "torque": d.load.torque,
        "why": d.why,
        "bent": d.bent,
    });
    tell(app, [a, b], "joint_broke", &data);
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
            "yield_torque": s.yield_torque,
            "bend_rate": s.bend_rate,
            "max_bend": s.max_bend,
            "bent": s.bent,
            "bending": world.get::<Bending>(connector).is_some_and(|b| b.still == 0),
            "strain": strain(&s, kind_of(world, connector)),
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
    /// weld, screw, bolt: how far it is bent from now on, rad, within a turn either way and
    /// under its `max_bend`: the rest angle of its joint is put there (0 straightens it). The
    /// two bodies are brought to it by the next tick. Nothing else takes a bend out.
    #[serde(default)]
    bent: Option<f32>,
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

/// `joint.set`: give a connector limits, change them or take them away; start its peak anew;
/// put its bend where it is asked to be.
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
            if !p.reset_peak && p.bent.is_none() {
                return Err(ApiError::invalid(format!("{M}: nothing to set"))
                    .hint("pass strength (N), stress {break_force, break_torque, hold, effect, quiet, yield_torque, bend_rate, max_bend} (null: no limits any more), reset_peak: true, or bent (rad; 0 straightens a bent weld)"));
            }
            let Some(old) = old.clone() else {
                let what = if p.reset_peak { "there is no peak to start anew" } else { "it has not bent" };
                return Err(refused(
                    M,
                    format!("{} has no Stress: {what}", s.connector),
                    "give it limits first (strength, or stress {}: its load and peak are then kept and nothing breaks it)",
                ));
            };
            Some(old)
        }
    };
    // The bend it is to have: checked before anything is written.
    let rest = match p.bent {
        None => None,
        Some(to) => Some(bend_to(app, M, &s, new.as_ref(), to)?),
    };
    // Limits under which what it has bent already breaks it are refused: a `max_bend` the
    // bend it keeps is at or past (`bend_to` holds a bend given in the same call to them).
    if rest.is_none()
        && let Some(n) = &new
        && let Some(max) = n.max_bend
        && n.bent.abs() >= max
    {
        return Err(refused(
            M,
            format!("{} has bent {} rad and the max_bend asked for is {max}: it would break", s.connector, n.bent),
            "take the bend out in the same call (bent: 0), state a larger max_bend in `stress`, or break it with joint.break",
        ));
    }
    let new = new.map(|mut n| {
        if p.reset_peak {
            n.peak = Carried::default();
        }
        if let Some((_, to)) = rest {
            n.bent = to;
        }
        n
    });
    match &new {
        Some(n) if old.as_ref() != Some(n) => {
            app.world.insert(s.connector, n.clone());
        }
        None if old.is_some() => {
            app.world.remove::<Stress>(s.connector);
            app.world.remove::<Bending>(s.connector);
        }
        _ => {}
    }
    let bent_asked = rest.is_some();
    if let Some((turn, _)) = rest {
        // The free side turns there at once (bend.rs); a bend that was going on is over, and
        // one that follows starts anew.
        if let Some(t) = turn {
            bend::make(&mut app.world, s.connector, t, &mut bend::Written::default());
        }
        app.world.remove::<Bending>(s.connector);
    }
    if want.is_some() || bent_asked {
        wake(app, &s);
    }
    Ok(json!({"connector": s.connector, "kind": s.kind, "stress": shown(&app.world, s.connector)}))
}

/// `joint.set {bent: to}` on connector `s` whose Stress will be `stress`: the turn that puts it
/// there (None: it is there) and the bend it then has, or why not.
fn bend_to(app: &mut App, m: &str, s: &Seen, stress: Option<&Stress>, to: f32) -> Result<(Option<bend::Turn>, f32), ApiError> {
    if !bends(s.kind) {
        return Err(refused(
            m,
            format!("a {} does not bend: `bent` is refused", s.kind),
            "only a weld, a screw and a bolt bend (joint.info shows `bent` in their stress)",
        ));
    }
    let Some(stress) = stress else {
        return Err(ApiError::invalid(format!("{m}: `stress: null` takes the Stress away and `bent` is kept in it"))
            .hint("straighten it first (bent: 0), then take the limits away; or pass stress {} to keep the bend and have no limits"));
    };
    let hint =
        "rad, within a turn either way (-6.2832..=6.2832) and under max_bend: 0 straightens it; joint.info shows where it is (stress.bent)";
    if !(to.is_finite() && (-MAX_BENT..=MAX_BENT).contains(&to)) {
        return Err(ApiError::invalid(format!("{m}: bent must be {:e}..={MAX_BENT:e} rad, got {to:e}", -MAX_BENT)).hint(hint));
    }
    if let Some(max) = stress.max_bend
        && to.abs() >= max
    {
        return Err(refused(
            m,
            format!("bent {to} is at or past its max_bend {max}: it would break"),
            "pass less than max_bend (0 straightens it), give it a larger max_bend in `stress`, or break it with joint.break",
        ));
    }
    if !matches!(app.world.get::<Joint>(s.connector).map(|j| j.kind.clone()), Some(JointKind::Fixed { .. })) {
        return Err(refused(
            m,
            format!("{} {} has no fixed joint to bend", s.kind, s.connector),
            "joint.info shows its joint (`physics`); a connector the workshop made has one",
        ));
    }
    let by = to - stress.bent;
    if by == 0.0 {
        return Ok((None, to));
    }
    if !by.is_finite() {
        return Err(ApiError::internal(format!("{m}: the bend of {} is not a number", s.connector)));
    }
    // Tried against the physics state as the world is now.
    sync_world(&mut app.world);
    let turn = {
        let st = app.world.resource::<PhysicsState>();
        bend::set_turn(&app.world, &st, s.connector, by)
    };
    match turn {
        Ok(t) => Ok((Some(t), to)),
        Err(bend::Stuck::Held) => Err(refused(
            m,
            format!(
                "{} {} cannot turn: both of its sides are held (a closed loop, a body fixed twice, something fixed or held by a hand on each side)",
                s.kind, s.connector
            ),
            "a bend turns the side that hangs on the connector alone: bend one whose other side is free, or take a connector of the loop away first (joint.break, build.delete)",
        )),
        Err(bend::Stuck::Blocked(why, done)) => {
            let (what, hint) = if why == bend::Stop::Tears {
                (
                    "tear it open: the body it turns presses on the part it is fixed to, and turning on that edge takes it off the connector's point",
                    "bend it less, or the other way",
                )
            } else {
                ("push a body into another", "bend it less, or move what is in the way first (physics.overlaps lists what touches what)")
            };
            Err(refused(m, format!("turning {} {} by {by} rad would {what} (after {done} rad)", s.kind, s.connector), hint)
                .with("turned", json!(done)))
        }
    }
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
