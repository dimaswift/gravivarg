//! A machine as a whole (docs/systems/machine.md, "A machine as a whole"): `machine.move`,
//! `machine.shift`, `machine.copy`, `machine.delete` and `machine.save`. Each takes any entity of
//! a machine and acts on its `bound` set ([`Whole`]): its bodies, the fasteners and pins between
//! them, what holds them to the ground, the roots among them and their script entities.
//!
//! Between ticks they only write state (principle 5): a move writes poses (and, in a running
//! simulation, turns the velocities with it), a shift layers, a copy spawns, and a delete marks
//! (`body.Destroy`): the next tick announces each body and removes it. `machine.save` writes a
//! file and changes no state.
use super::api::{Of, of};
use super::{Machine, machine_body, members, root_of_member, root_pose};
use crate::build::{self, Anchor, Fastener, FastenerKind, Ground, MAX_CONNECTORS, MAX_LAYER, MAX_PARTS, MIN_LAYER, Part, Rule, layer_z};
use crate::editor::{self, Check, Mover};
use crate::hand::Hand;
use crate::results;
use gv_assets::scene::Placement;
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Name, Transform2D, Value, World, json, spec};
use gv_physics::{BodyKind, Collider, DepthLayer, Joint, JointKind, PhysicsState, RigidBody, layers, sync_world};
use gv_render::Visual;
use std::collections::{BTreeMap, BTreeSet};

// ------------------------------------------------------------------------------------ the whole

/// A machine as a whole: what the methods of this module act on, from any of its entities.
pub(crate) struct Whole {
    /// Its root (the one asked about; null: it has none).
    pub root: Option<Entity>,
    /// Every root among its bodies (two machines welded together are one whole), sorted.
    pub roots: Vec<Entity>,
    /// Its bodies, sorted.
    pub bodies: Vec<Entity>,
    /// Fasteners between two of its bodies, sorted.
    pub fasteners: Vec<Entity>,
    /// Fasteners from one of its bodies to the ground (a board point, the bench), sorted.
    pub grounded: Vec<Entity>,
    /// Its pins: those its bodies host, those of the board that hold one of them, and those in
    /// the ground that hold one, sorted.
    pub pins: Vec<Entity>,
    /// The joints that hold its parts on its pins, sorted.
    pub locks: Vec<Entity>,
    /// How it meets the ground.
    pub ground: Ground,
    /// The script entities of its roots, sorted.
    pub scripts: Vec<Entity>,
    /// Ropes whose every tie is on one of its bodies (a stay that holds its boom level), sorted:
    /// a copy and a saved kind have them. They bind nothing (a machine is its `bound` set).
    pub ropes: Vec<Entity>,
    /// The drawings of those ropes (a stretch each between two ties), sorted.
    pub rope_parts: Vec<Entity>,
    /// Ropes tied to one of its bodies and to something that is not (a load, the board), sorted:
    /// not copied, not saved.
    pub ropes_out: Vec<Entity>,
    /// The sockets its bodies host (`dock.Socket`), sorted: copied and saved free.
    pub sockets: Vec<Entity>,
    /// Plugs riding in its sockets ([`riders_of`]: a wire with both plugs in its sockets),
    /// sorted: no members, but copied and saved with it, with their ropes (in `ropes`), and
    /// carried by a move.
    pub riders: Vec<Entity>,
    /// Dock connectors between one of its bodies (or riders) and a body that is neither (a plug
    /// of another machine in its socket, its plug in another's socket), sorted: not copied, not
    /// saved.
    pub docks_out: Vec<Entity>,
    /// Where it is: its pivot's world point and the pivot body's angle (no root: its lowest
    /// body's origin and angle).
    pub pivot: Transform2D,
    /// The body of that pivot.
    pub pivot_body: Entity,
}

impl Whole {
    fn member(&self, e: Entity) -> bool {
        self.bodies.binary_search(&e).is_ok()
    }
    /// What a copy and a saved kind leave out: the ropes and the docks that tie it to
    /// something that is not of it, sorted.
    fn left(&self) -> Vec<Entity> {
        let mut v: Vec<Entity> = self.ropes_out.iter().chain(&self.docks_out).copied().collect();
        v.sort_unstable();
        v
    }
    /// The layers its bodies span, [lowest, highest] (None: none of them has a layer).
    fn layers(&self, world: &World) -> Option<[i32; 2]> {
        self.bodies
            .iter()
            .filter_map(|b| build::layer_of(world, *b))
            .fold(None, |s, l| Some(s.map_or([l, l], |[a, z]: [i32; 2]| [a.min(l), z.max(l)])))
    }
    /// Its connectors as `MAX_CONNECTORS` counts them: pins, fasteners but a rope's links, and
    /// the ropes between its bodies.
    fn connectors(&self, world: &World) -> usize {
        let counted = |f: &Entity| world.get::<Fastener>(*f).is_some_and(|f| f.kind != FastenerKind::Link);
        self.pins.len() + self.fasteners.iter().chain(&self.grounded).filter(|f| counted(f)).count() + self.ropes.len()
    }
}

pub(crate) fn whole(app: &App, method: &str, e: Entity) -> Result<Whole, ApiError> {
    let w = &app.world;
    let (root, set) = match of(app, method, e)? {
        Of::Rooted(r) => {
            let m = w.get::<Machine>(r).map(|m| m.clone()).ok_or_else(|| ApiError::not_found("machine", r))?;
            let from =
                if machine_body(w, m.pivot.body) { Some(m.pivot.body) } else { members(w, r).0.into_iter().find(|b| machine_body(w, *b)) };
            let Some(from) = from else {
                return Err(ApiError::bad_state(format!("{method}: the machine of root {r} has no body that can move"))
                    .hint("the next tick takes a root without bodies away: machine.list lists the machines"));
            };
            (Some(r), build::connected_set(w, from, Rule::Bound))
        }
        Of::Loose { set, roots } => (roots.first().copied(), set),
    };
    if set.cut {
        return Err(ApiError::bad_state(format!("{method}: more than {} bodies or connectors are bound to {e}", build::MAX_SET))
            .hint("a machine holds 2048 bodies at most: break it into smaller ones (joint.break)"));
    }
    if let Some(h) = set.bodies.iter().find(|b| w.has::<Hand>(**b)) {
        return Err(
            ApiError::bad_state(format!("{method}: {h} is a hand")).hint("a hand is a player's and belongs to no machine: give a part")
        );
    }
    let Some(&first) = set.bodies.first() else {
        return Err(ApiError::bad_state(format!("{method}: {e} joins no body that can move"))
            .hint("a machine is the bodies bound to a body that can move: give one of those"));
    };
    let member = |x: Entity| set.bodies.binary_search(&x).is_ok();
    let ground = build::ground_of(w, &set);
    let (mut fasteners, mut grounded, mut pins, mut locks) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for c in &set.connectors {
        if let Some(a) = w.get::<Anchor>(*c) {
            pins.push(*c);
            if let Some(l) = a.lock
                && w.is_alive(l.joint)
            {
                locks.push(l.joint);
            }
        } else if w.has::<Fastener>(*c) {
            match w.get::<Joint>(*c) {
                Some(j) if member(j.a) && member(j.b) => fasteners.push(*c),
                Some(_) => grounded.push(*c),
                None => {}
            }
        }
    }
    locks.sort_unstable();
    locks.dedup();
    let mut roots: Vec<Entity> = set.bodies.iter().filter_map(|b| root_of_member(w, *b)).chain(root).collect();
    roots.sort_unstable();
    roots.dedup();
    let mut scripts: Vec<Entity> = roots.iter().flat_map(|r| members(w, *r).1).collect();
    scripts.sort_unstable();
    scripts.dedup();
    // The plugs riding in its sockets.
    let riders = riders_of(w, &set.bodies);
    let tied = |x: Entity| member(x) || riders.binary_search(&x).is_ok();
    // Its ropes: those whose every tie is on one of its bodies (or riders) come with it; those
    // tied to it and to something else stay.
    let (mut ropes, mut rope_parts, mut ropes_out) = (Vec::new(), Vec::new(), Vec::new());
    for (r, c) in w.store::<crate::connect::Cable>().iter() {
        if !c.ties.iter().any(|t| tied(t.body)) {
            continue;
        }
        if c.ties.len() >= 2 && c.ties.iter().all(|t| !t.board && tied(t.body)) {
            ropes.push(r);
            rope_parts.extend(c.segments.iter().copied().filter(|s| w.is_alive(*s)));
        } else {
            ropes_out.push(r);
        }
    }
    ropes.sort_unstable();
    rope_parts.sort_unstable();
    rope_parts.dedup();
    ropes_out.sort_unstable();
    let mut sockets: Vec<Entity> = set.bodies.iter().flat_map(|b| crate::dock::hosted_by(w, *b)).collect();
    sockets.sort_unstable();
    let mut with_riders: Vec<Entity> = set.bodies.iter().chain(&riders).copied().collect();
    with_riders.sort_unstable();
    let docks_out = crate::dock::docks_out(w, &with_riders);
    let pivot_of_root = root.and_then(|r| w.get::<Machine>(r).map(|m| m.pivot)).filter(|p| member(p.body));
    let (pivot, pivot_body) = match pivot_of_root {
        Some(p) => (root_pose(w, &p), p.body),
        None => (build::pose(w, first), first),
    };
    let pivot = pivot.filter(|t| t.pos.iter().all(|v| v.is_finite()) && t.rot.is_finite()).ok_or_else(|| {
        ApiError::bad_state(format!("{method}: {pivot_body}, the body of its pivot, has no pose"))
            .hint("a body has a core.Transform2D: entity.get shows what it has")
    })?;
    Ok(Whole {
        root,
        roots,
        bodies: set.bodies,
        fasteners,
        grounded,
        pins,
        locks,
        ground,
        scripts,
        ropes,
        rope_parts,
        ropes_out,
        sockets,
        riders,
        docks_out,
        pivot,
        pivot_body,
    })
}

/// The plugs riding in the sockets of `bodies` (sorted): bodies docked (`dock.Plug`) in a
/// socket one of them hosts, bound to nothing (no fastener, no pin: a body alone), on a rope,
/// whose every rope ties only `bodies` and such plugs, none the board. A wire with both its
/// plugs in the machine's sockets rides with it: copied and saved with it, cable and all, and
/// carried by a move; a wire with a plug elsewhere does not (its dock there is left, as any
/// dock out), nor does a plug on no rope (a device of its own plugged in: part A's rule). They
/// are no members (`machine.Member`) and bind nothing.
pub(crate) fn riders_of(w: &World, bodies: &[Entity]) -> Vec<Entity> {
    if !w.is_registered::<crate::dock::Socket>() {
        return Vec::new();
    }
    let member = |b: Entity| bodies.binary_search(&b).is_ok();
    let mut riders: Vec<Entity> = w
        .store::<crate::dock::Socket>()
        .iter()
        .filter(|(_, s)| member(s.host))
        .filter_map(|(_, s)| s.plug)
        .filter(|p| !member(*p) && w.get::<crate::dock::Plug>(*p).is_some_and(|x| x.socket.is_some()))
        .filter(|p| {
            let alone = build::connected_set(w, *p, Rule::Bound);
            alone.bodies == [*p] && alone.connectors.is_empty() && !alone.cut
        })
        .collect();
    riders.sort_unstable();
    riders.dedup();
    if riders.is_empty() {
        return riders;
    }
    let ropes: Vec<Vec<(Entity, bool)>> = w
        .store::<crate::connect::Cable>()
        .iter()
        .map(|(_, c)| c.ties.iter().map(|t| (t.body, t.board)).collect())
        .filter(|ties: &Vec<(Entity, bool)>| ties.iter().any(|t| riders.binary_search(&t.0).is_ok()))
        .collect();
    // A plug on no rope is a device of its own: no rider.
    riders.retain(|p| ropes.iter().any(|ties| ties.iter().any(|t| t.0 == *p)));
    // A plug whose rope goes elsewhere is no rider, nor then a plug tied to it: to a fixed point.
    loop {
        let keep: Vec<Entity> = riders
            .iter()
            .copied()
            .filter(|p| {
                ropes
                    .iter()
                    .filter(|ties| ties.iter().any(|t| t.0 == *p))
                    .all(|ties| ties.iter().all(|(b, board)| !*board && (member(*b) || riders.binary_search(b).is_ok())))
            })
            .collect();
        if keep.len() == riders.len() {
            return riders;
        }
        riders = keep;
    }
}

/// The layer rider `p` belongs on: that of the host of the socket it is docked in (where a copy
/// of it docks), else its own. A shift takes riders along; a plug docked across layers (by an
/// edit, or a world saved before shifts did) is copied and saved where it docks.
fn rider_layer(world: &World, p: Entity) -> Option<i32> {
    let host = world.get::<crate::dock::Plug>(p).and_then(|x| x.socket).and_then(|s| world.get::<crate::dock::Socket>(s).map(|x| x.host));
    host.and_then(|h| build::layer_of(world, h)).or_else(|| build::layer_of(world, p))
}

/// Refused while a hand holds one of its bodies or pins: a move or a shift would leave the
/// hand's grip behind.
fn no_hand(app: &App, method: &str, w: &Whole) -> Result<(), ApiError> {
    let mut holding: Vec<(Entity, Entity, u32)> = app
        .world
        .store::<Hand>()
        .iter()
        .filter_map(|(h, hand)| {
            let g = hand.grip.as_ref()?;
            (w.member(g.target) || g.pin.is_some_and(|p| w.pins.binary_search(&p).is_ok())).then_some((h, g.target, hand.player))
        })
        .collect();
    holding.sort_unstable();
    match holding.first() {
        Some((h, target, player)) => Err(ApiError::bad_state(format!("{method}: hand {h} (player {player}) holds {target} of it"))
            .hint(format!("let go first: hand.grab {{\"player\": {player}, \"on\": false}} (it lets go in the next tick); hand.hop takes a held machine to another layer"))
            .with("hand", json!(h))),
        None => Ok(()),
    }
}

/// Refused while it is held to the bench (or another body that cannot move): the ground stays.
fn not_held(app: &App, method: &str, w: &Whole) -> Result<(), ApiError> {
    match w.ground.held.first() {
        Some((c, body)) => Err(ApiError::bad_state(format!("{method}: {}", build::held_text(&app.world, *c, *body)))
            .hint(format!("delete what holds it there first (build.delete {{\"entity\": \"{c}\"}}), then move it; machine.copy takes such a hold along onto the board"))
            .with("held_by", json!(c))
            .with("blocked_by", json!([body]))),
        None => Ok(()),
    }
}

fn finite(method: &str, what: &str, v: &[f32]) -> Result<(), ApiError> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(ApiError::invalid(format!("{method}: {what} {v:?} must be finite")).hint("positions are [x, y] in metres, angles in radians"))
    }
}

/// Short names of a few entities, for a message.
fn names(world: &World, es: &[Entity]) -> String {
    let n: Vec<String> = es
        .iter()
        .take(4)
        .map(|e| match (world.get::<Part>(*e).map(|p| p.kind.clone()), world.get::<Name>(*e).map(|n| n.0.clone())) {
            (Some(k), _) => format!("{k} {e}"),
            (None, Some(n)) => format!("{n} {e}"),
            _ => e.to_string(),
        })
        .collect();
    let more = es.len().saturating_sub(4);
    if more > 0 { format!("{} and {more} more", n.join(", ")) } else { n.join(", ") }
}

// ------------------------------------------------------------------------------------ params

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveParams {
    /// Any entity of the machine.
    entity: Entity,
    /// Where its pivot goes, world [x, y] m. Give `to` or `by` (neither: it turns in place).
    #[serde(default)]
    to: Option<[f32; 2]>,
    /// How far its pivot goes, [dx, dy] m.
    #[serde(default)]
    by: Option<[f32; 2]>,
    /// The pivot body's angle afterwards, radians CCW. Give `rot` or `turn` (neither: it keeps
    /// its angle).
    #[serde(default)]
    rot: Option<f32>,
    /// How far it turns about its pivot, radians CCW.
    #[serde(default)]
    turn: Option<f32>,
    /// false (default): put it there when there is room, else refuse and say what is in the
    /// way. true: go along the way and stop at the first thing in it (a drag).
    #[serde(default)]
    slide: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShiftParams {
    /// Any entity of the machine.
    entity: Entity,
    /// Layers to move it by: +1 one layer nearer the camera, -1 nearer the board (-7..=7, not 0).
    delta: i32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CopyParams {
    /// Any entity of the machine.
    entity: Entity,
    /// Where the copy's pivot goes, world [x, y] m. Give `at` or `by`.
    #[serde(default)]
    at: Option<[f32; 2]>,
    /// Where the copy goes from the original, [dx, dy] m ([0, 0] with another `layer`: in place
    /// on other layers).
    #[serde(default)]
    by: Option<[f32; 2]>,
    /// How much more the copy is turned than the original, about its pivot, radians CCW
    /// (default 0).
    #[serde(default)]
    turn: Option<f32>,
    /// The copy's lowest layer (default the original's): its bodies keep their layers relative
    /// to it.
    #[serde(default)]
    layer: Option<i32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteParams {
    /// Any entity of the machine.
    entity: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SaveParams {
    /// Any entity of the machine.
    entity: Entity,
    /// The kind's name, and its file's: lower-case letters, digits and underscores, 64 at most.
    name: String,
    /// The id of the folder package the kind file goes into (default: the package of the scene
    /// the game booted; `assets.packages` lists them). A bundle adds no kinds to the catalog, so
    /// a save into one is refused: `dry_run` returns the file to keep.
    #[serde(default)]
    package: Option<String>,
    /// What it is: the kind's doc (default: "A machine saved in the workshop: ...").
    #[serde(default)]
    doc: Option<String>,
    /// Return the file without writing it (works everywhere, the browser too).
    #[serde(default)]
    dry_run: bool,
    /// Write over a machine kind of that name the catalog has already (one saved before, or
    /// one a package ships: a device such as `battery`). Without it such a name is refused, so
    /// a save never replaces a kind by chance. A part kind's name is refused either way.
    #[serde(default)]
    replace: bool,
}

// ------------------------------------------------------------------------------------ move

/// What moves with a machine: its bodies (checked on their layers), its pins of the board and
/// its points of the board, and what it carries along (`along`: [`carried_along`]). The pins
/// its bodies host go where their hosts go.
fn movers(app: &App, w: &Whole, along: &[Entity]) -> Vec<Mover> {
    let world = &app.world;
    let mut out = Vec::new();
    for b in &w.bodies {
        let Some(from) = build::pose(world, *b) else { continue };
        let check_on = world.has::<Collider>(*b).then(|| build::layer_of(world, *b)).flatten();
        out.push(Mover { e: *b, from, check_on, world_pin: false });
    }
    for p in w.ground.world_pins.iter().chain(&w.ground.board_points) {
        let Some(from) = build::pose(world, *p) else { continue };
        out.push(Mover { e: *p, from, check_on: None, world_pin: world.has::<Anchor>(*p) });
    }
    for e in along {
        let Some(from) = build::pose(world, *e) else { continue };
        let check_on = world.has::<Collider>(*e).then(|| build::layer_of(world, *e)).flatten();
        out.push(Mover { e: *e, from, check_on, world_pin: world.has::<Anchor>(*e) });
    }
    out
}

/// What a move of the whole carries besides it: what hangs on its ropes (the load on a
/// crane's rope) with what that is bound to, and its riders, as a drag of one of its parts carries it (the
/// `tied` rule, `editor::moving_set`). A rope to the board carries nothing (it pays out). Pins
/// hosted by those bodies go with their hosts and are not listed. Refused when a hand holds one
/// of them or one is held to something that cannot move: a part drag refuses those too.
fn carried_along(app: &App, method: &str, w: &Whole) -> Result<Vec<Entity>, ApiError> {
    let world = &app.world;
    if w.ropes_out.is_empty() && w.docks_out.is_empty() && w.riders.is_empty() {
        return Ok(Vec::new());
    }
    let set = build::connected_set(world, w.pivot_body, Rule::Tied);
    if set.cut {
        return Err(ApiError::bad_state(format!("{method}: more than {} bodies or connectors are tied to it", build::MAX_SET)).hint(
            "take some of them apart first (build.delete a rope, joint.break): joint.connected {rule: \"tied\"} lists what is tied",
        ));
    }
    let own: BTreeSet<Entity> = w.bodies.iter().chain(&w.pins).chain(&w.ground.world_pins).chain(&w.ground.board_points).copied().collect();
    let mut out = Vec::new();
    for e in set.bodies_and_pins(world) {
        if own.contains(&e) || world.get::<Anchor>(e).is_some_and(|a| a.host.is_some()) {
            continue;
        }
        if world.has::<Hand>(e) {
            let player = world.get::<Hand>(e).map_or(0, |h| h.player);
            return Err(ApiError::bad_state(format!("{method}: hand {e} (player {player}) holds something tied to it"))
                .hint(format!("let go first: hand.grab {{\"player\": {player}, \"on\": false}} (it lets go in the next tick)"))
                .with("hand", json!(e)));
        }
        let fixed = world.get::<RigidBody>(e).is_some_and(|rb| rb.kind == BodyKind::Fixed) && !build::is_board_point(world, e);
        if fixed && !world.has::<Anchor>(e) {
            return Err(ApiError::bad_state(format!(
                "{method}: what hangs on its ropes is held to {}, which cannot move",
                names(world, &[e])
            ))
            .hint("delete the rope (build.delete), or what holds the load there, then move it")
            .with("fixed", json!(e)));
        }
        out.push(e);
    }
    Ok(out)
}

/// The roots of `w` where their pivots are now.
fn roots_follow(app: &mut App, roots: &[Entity]) {
    for r in roots {
        let Some(p) = app.world.get::<Machine>(*r).map(|m| m.pivot) else { continue };
        if let Some(t) = root_pose(&app.world, &p) {
            app.world.insert::<Transform2D>(*r, t);
        }
    }
}

/// The velocity of every moving body of `bodies` turned by `by`: a machine turned in a running
/// simulation goes on moving the way it moved, turned with it. How many were turned.
fn turn_velocities(app: &mut App, bodies: &[Entity], by: f32) -> usize {
    let (s, c) = (libm::sinf(by), libm::cosf(by));
    let mut turned = 0;
    for b in bodies {
        if !build::is_dynamic(&app.world, *b) {
            continue;
        }
        let Ok(v) = app.call("physics.body", json!({"entity": b})) else { continue };
        let lv: [f32; 2] = serde_json::from_value(v["linvel"].clone()).unwrap_or([0.0, 0.0]);
        if lv == [0.0, 0.0] {
            continue;
        }
        let to = [c * lv[0] - s * lv[1], s * lv[0] + c * lv[1]];
        if app.call("physics.set_velocity", json!({"entity": b, "linvel": to})).is_ok() {
            turned += 1;
        }
    }
    turned
}

/// Put a machine somewhere else (the editor's drag and turn of a machine): its pivot from where
/// it is to `to`, checked with `check`. Without `slide` refused when there is no room there.
pub(crate) fn move_whole(
    app: &mut App,
    method: &str,
    w: &Whole,
    to: Transform2D,
    check: Check,
    slide: bool,
) -> Result<results::MachineMoved, ApiError> {
    no_hand(app, method, w)?;
    not_held(app, method, w)?;
    finite(method, "the pivot's pose", &[to.pos[0], to.pos[1], to.rot])?;
    let r0 = w.pivot;
    let along = carried_along(app, method, w)?;
    let ms = movers(app, w, &along);
    if !slide {
        let out: Vec<Entity> = ms.iter().filter(|m| !build::inside(editor::carried(&r0, &to, &m.from).pos)).map(|m| m.e).collect();
        if !out.is_empty() {
            return Err(ApiError::invalid(format!(
                "{method}: {} would leave the workshop (|x|, |y| <= {} m)",
                names(&app.world, &out),
                build::BOUNDS
            ))
            .hint("parts that leave the workshop are removed: keep the machine inside it (outside: its parts that would leave)")
            .with("outside", json!(out)));
        }
    }
    sync_world(&mut app.world);
    let set: BTreeSet<Entity> = ms.iter().map(|m| m.e).collect();
    let (t, blocked_by) = editor::way(app, &ms, &set, &r0, &to, check, slide).map_err(|b| {
        ApiError::bad_state(format!("{method}: {} in the way", names(&app.world, &b)))
            .hint("move what is in the way (blocked_by), pick another place or layer (machine.shift), or pass slide: true to go as far as there is room")
            .with("blocked_by", json!(b))
    })?;
    let r = editor::along(&r0, &to, t);
    let mut moved = Vec::new();
    let mut turned = 0;
    if t > 0.0 {
        moved = editor::put(app, &ms, &r0, &r);
        moved.sort_unstable();
        roots_follow(app, &w.roots);
        crate::connect::pay_out(app);
        build::follow(app);
        sync_world(&mut app.world);
        if r.rot != r0.rot {
            let bodies: Vec<Entity> = w.bodies.iter().chain(&along).copied().collect();
            turned = turn_velocities(app, &bodies, r.rot - r0.rot);
        }
    }
    Ok(results::MachineMoved { root: w.root, moved, fraction: t, pos: r.pos, rot: r.rot, blocked_by, turned })
}

/// `machine.move`: the machine rigid, about its pivot.
fn move_(app: &mut App, p: MoveParams) -> Result<results::MachineMoved, ApiError> {
    const M: &str = "machine.move";
    if p.to.is_some() && p.by.is_some() {
        return Err(ApiError::invalid(format!("{M}: give to or by, not both")).hint("to: where the pivot goes; by: how far"));
    }
    if p.rot.is_some() && p.turn.is_some() {
        return Err(ApiError::invalid(format!("{M}: give rot or turn, not both")).hint("rot: the angle afterwards; turn: how far it turns"));
    }
    if p.to.is_none() && p.by.is_none() && p.rot.is_none() && p.turn.is_none() {
        return Err(ApiError::invalid(format!("{M}: give where it goes (to | by) and/or how it turns (rot | turn)"))
            .hint("e.g. {\"entity\": \"3v0\", \"by\": [0.05, 0], \"turn\": 0.5}"));
    }
    for (what, v) in [("to", p.to), ("by", p.by)] {
        if let Some(v) = v {
            finite(M, what, &v)?;
        }
    }
    for (what, v) in [("rot", p.rot), ("turn", p.turn)] {
        if let Some(v) = v {
            finite(M, what, &[v])?;
        }
    }
    let w = whole(app, M, p.entity)?;
    let r0 = w.pivot;
    let pos = match (p.to, p.by) {
        (Some(t), _) => t,
        (None, Some(b)) => [r0.pos[0] + b[0], r0.pos[1] + b[1]],
        (None, None) => r0.pos,
    };
    let rot = match (p.rot, p.turn) {
        (Some(r), _) => r,
        (None, Some(t)) => r0.rot + t,
        (None, None) => r0.rot,
    };
    move_whole(app, M, &w, Transform2D { pos, rot }, Check::Shapes, p.slide)
}

// ------------------------------------------------------------------------------------ shift

/// Put a machine `delta` layers further (`machine.shift`, the editor's layer keys on a machine).
pub(crate) fn shift_whole(app: &mut App, method: &str, w: &Whole, delta: i32) -> Result<results::MachineShifted, ApiError> {
    if delta == 0 || delta.unsigned_abs() > (MAX_LAYER - MIN_LAYER) as u32 {
        return Err(ApiError::invalid(format!("{method}: delta {delta} must be within -7..=7 and not 0"))
            .hint("+1: one layer nearer the camera, -1: one nearer the board"));
    }
    no_hand(app, method, w)?;
    not_held(app, method, w)?;
    let s = build::shift_by(app, w.pivot_body, delta, None, Rule::Bound).map_err(|r| {
        ApiError::bad_state(format!("{method}: {}", r.reason))
            .hint("make room on the layers it goes to (blocked_by), or shift it the other way")
            .with("blocked_by", json!(r.blocked_by))
    })?;
    let world = &app.world;
    let layers = s.moved.iter().filter_map(|b| build::layer_of(world, *b)).fold([i32::MAX, i32::MIN], |[a, z], l| [a.min(l), z.max(l)]);
    let layers = if layers[0] > layers[1] { [0, 0] } else { layers };
    Ok(results::MachineShifted {
        root: w.root,
        moved: s.moved,
        pins: w.ground.world_pins.clone(),
        layers,
        locked: s.locked,
        released: s.released,
    })
}

fn shift(app: &mut App, p: ShiftParams) -> Result<results::MachineShifted, ApiError> {
    const M: &str = "machine.shift";
    let w = whole(app, M, p.entity)?;
    shift_whole(app, M, &w, p.delta)
}

// ------------------------------------------------------------------------------------ copy

/// A hold of the original on the ground, made again on the board where the copy is.
enum Hold {
    /// A fastener to the ground (`index` in the list): the copy's is to a new point of the
    /// board at `at`, turned `rot`; `a_side`: the ground is its body a.
    Fastener { index: usize, a_side: bool, joint: Joint, at: [f32; 2], rot: f32 },
    /// A pin in the ground (`index`), whose lock joint is `lock` (its index): the copy's is a
    /// pin of the board.
    Pin { index: usize, lock: Option<(usize, Joint)>, rot: f32 },
}

fn set_anchor(kind: &mut JointKind, a_side: bool, to: [f32; 2]) {
    let (JointKind::Revolute { anchor_a, anchor_b, .. }
    | JointKind::Prismatic { anchor_a, anchor_b, .. }
    | JointKind::Fixed { anchor_a, anchor_b, .. }
    | JointKind::Rope { anchor_a, anchor_b, .. }
    | JointKind::Spring { anchor_a, anchor_b, .. }) = kind;
    if a_side {
        *anchor_a = to;
    } else {
        *anchor_b = to;
    }
}

fn anchor_of(kind: &JointKind, a_side: bool) -> [f32; 2] {
    let (JointKind::Revolute { anchor_a, anchor_b, .. }
    | JointKind::Prismatic { anchor_a, anchor_b, .. }
    | JointKind::Fixed { anchor_a, anchor_b, .. }
    | JointKind::Rope { anchor_a, anchor_b, .. }
    | JointKind::Spring { anchor_a, anchor_b, .. }) = kind;
    if a_side { *anchor_a } else { *anchor_b }
}

/// What is in the way of the copies of `bodies` (body, pose, layer), the originals included. A
/// copy may be as deep in something that is not of the machine as its original rests in it now
/// (and [`editor::OVERLAP_TOLERANCE`] more): a machine standing on a floor is copied beside
/// itself on that floor, whatever the solver lets resting bodies sink in by (with gv's defaults
/// more than the tolerance).
fn copy_blockers(app: &App, w: &Whole, bodies: &[(Entity, Transform2D, i32)]) -> Vec<Entity> {
    let world = &app.world;
    let st = world.resource::<PhysicsState>();
    let mut out = BTreeSet::new();
    for (b, at, layer) in bodies {
        let hits = layers::copy_blockers_at(&st, *b, at, *layer, editor::OVERLAP_TOLERANCE);
        if hits.is_empty() {
            continue;
        }
        let rests: BTreeMap<Entity, f32> = match (build::pose(world, *b), build::layer_of(world, *b)) {
            (Some(now), Some(l)) => layers::copy_blockers_at(&st, *b, &now, l, 0.0).into_iter().filter(|(o, _)| !w.member(*o)).collect(),
            _ => BTreeMap::new(),
        };
        for (other, depth) in hits {
            if rests.get(&other).is_some_and(|d| depth <= d + editor::OVERLAP_TOLERANCE) {
                continue;
            }
            out.insert(other);
        }
    }
    out.into_iter().collect()
}

/// `machine.copy`: the whole machine again, made in the call (principle 5: its scripts start in
/// the next tick).
fn copy(app: &mut App, p: CopyParams) -> Result<results::MachineCopied, ApiError> {
    const M: &str = "machine.copy";
    crate::body::ready(app, M)?;
    let w = whole(app, M, p.entity)?;
    let from = w.pivot;
    let pos = match (p.at, p.by) {
        (Some(at), None) => at,
        (None, Some(by)) => [from.pos[0] + by[0], from.pos[1] + by[1]],
        (Some(_), Some(_)) => {
            return Err(ApiError::invalid(format!("{M}: give `at` or `by`, not both"))
                .hint("at: where the copy's pivot goes; by: how far from the original"));
        }
        (None, None) => {
            return Err(ApiError::invalid(format!("{M}: give `at` (where the copy's pivot goes) or `by` (how far from the original)"))
                .hint("by: [0, 0] with another layer copies it in place on other layers"));
        }
    };
    copy_whole(app, M, &w, pos, p.turn.unwrap_or(0.0), p.layer)
}

/// The width and height of the boxes of a machine's bodies together, m (what the editor's
/// duplicate steps over).
pub(crate) fn extent(app: &App, w: &Whole) -> [f32; 2] {
    let st = app.world.resource::<PhysicsState>();
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for b in &w.bodies {
        for p in layers::box_outline_at(&st, *b, None).unwrap_or_default() {
            lo = [lo[0].min(p[0]), lo[1].min(p[1])];
            hi = [hi[0].max(p[0]), hi[1].max(p[1])];
        }
    }
    if lo[0] > hi[0] { [0.0, 0.0] } else { [hi[0] - lo[0], hi[1] - lo[1]] }
}

/// A copy of the machine `w` with its pivot at `pos`, turned `turn` more, its lowest layer
/// `layer` (default the original's): `machine.copy`, and the editor's duplicate of a machine.
pub(crate) fn copy_whole(
    app: &mut App,
    method: &str,
    w: &Whole,
    pos: [f32; 2],
    turn: f32,
    layer: Option<i32>,
) -> Result<results::MachineCopied, ApiError> {
    let from = w.pivot;
    finite(method, "the copy's pose", &[pos[0], pos[1], turn, from.rot + turn])?;
    let to = Transform2D { pos, rot: from.rot + turn };
    let place = |t: &Transform2D| editor::carried(&from, &to, t);
    let world = &app.world;
    // Layers: the copy's bodies keep theirs relative to its lowest. Worked out in i64: a layer
    // is any i32 an agent gives.
    let [lowest, top] = w.layers(world).unwrap_or([0, 0]);
    let layer = layer.unwrap_or(lowest);
    if !(MIN_LAYER..=MAX_LAYER).contains(&layer) {
        let way = if layer < MIN_LAYER { "higher" } else { "lower" };
        return Err(ApiError::invalid(format!("{method}: layer {layer} is outside the layers {MIN_LAYER}..={MAX_LAYER}"))
            .hint(format!("layer is the copy's lowest layer: give a {way} one, within {MIN_LAYER}..={MAX_LAYER}")));
    }
    let delta64 = i64::from(layer) - i64::from(lowest);
    let span = i64::from(top) - i64::from(lowest) + 1;
    let highest = i64::from(top) + delta64;
    let pins_out = w
        .pins
        .iter()
        .filter_map(|pe| world.get::<Anchor>(*pe).map(|a| i64::from(a.layer) + delta64))
        .any(|l| !(i64::from(MIN_LAYER)..=i64::from(MAX_LAYER) + 1).contains(&l));
    if highest > i64::from(MAX_LAYER) || pins_out {
        let at_most = (i64::from(MAX_LAYER) + 1 - span).max(i64::from(MIN_LAYER));
        return Err(ApiError::invalid(format!(
            "{method}: on layer {layer} the copy would span layers {layer}..={highest}, and layers are {MIN_LAYER}..={MAX_LAYER}"
        ))
        .hint(format!("the machine spans {span} layers: give a lower layer ({MIN_LAYER}..={at_most})")));
    }
    // Both within the layers now: the difference is small.
    let delta = layer - lowest;
    // Limits, before anything is made.
    let (parts, more) = (world.store::<Part>().len(), w.bodies.iter().chain(&w.riders).filter(|b| world.has::<Part>(**b)).count());
    if parts + more > MAX_PARTS {
        return Err(ApiError::bad_state(format!(
            "{method}: the workshop is full: {parts} parts and a copy of {more} more, {MAX_PARTS} at most"
        ))
        .hint("delete parts first (build.delete, machine.delete); a rope is 12 parts")
        .with("parts", json!(parts))
        .with("max_parts", json!(MAX_PARTS)));
    }
    let (connectors, more_c) = (build::connectors(world), w.connectors(world));
    if connectors + more_c > MAX_CONNECTORS {
        return Err(ApiError::bad_state(format!(
            "{method}: the workshop has {connectors} connectors and a copy adds {more_c}, {MAX_CONNECTORS} at most"
        ))
        .hint("delete connectors first (build.delete): pins, fasteners and ropes count")
        .with("connectors", json!(connectors))
        .with("max_connectors", json!(MAX_CONNECTORS)));
    }
    // Room: every copied body at its place, against everything, the original included.
    let mut tried = Vec::new();
    let mut out_of_bounds = Vec::new();
    // Each body's layer, a rider's that of the socket it docks in.
    let layer_at = |b: Entity| if w.riders.binary_search(&b).is_ok() { rider_layer(world, b) } else { build::layer_of(world, b) };
    for b in w.bodies.iter().chain(&w.riders) {
        let Some(t) = build::pose(world, *b) else { continue };
        let at = place(&t);
        if !build::inside(at.pos) {
            out_of_bounds.push(*b);
        }
        if let Some(l) = layer_at(*b) {
            tried.push((*b, at, l + delta));
        }
    }
    if !out_of_bounds.is_empty() {
        return Err(ApiError::invalid(format!(
            "{method}: the copy of {} would be outside the workshop (|x|, |y| <= {} m)",
            names(world, &out_of_bounds),
            build::BOUNDS
        ))
        .hint("put the copy inside the workshop (at, by)"));
    }
    sync_world(&mut app.world);
    let blocked = copy_blockers(app, w, &tried);
    if !blocked.is_empty() {
        return Err(ApiError::bad_state(format!(
            "{method}: no room for the copy at {pos:?} on layer {layer}: {} in the way",
            names(&app.world, &blocked)
        ))
        .hint("move what is in the way (blocked_by), or pick another place (at, by), turn or layer")
        .with("blocked_by", json!(blocked)));
    }
    // What is copied: bodies, fasteners (between them, then to the ground), pins, the joints
    // that hold parts on them, the ropes between its bodies with their drawing, roots, scripts,
    // sockets and riders (free: they dock again in the next tick, at their seats).
    // In the order of their ids: the copy's entities are made, and go to the solver, in the
    // original's order (Gauss-Seidel solves joints in order: the same order solves the copy as
    // it solves the original).
    let mut list: Vec<Entity> =
        [&w.bodies, &w.fasteners, &w.grounded, &w.pins, &w.locks, &w.ropes, &w.rope_parts, &w.roots, &w.scripts, &w.sockets, &w.riders]
            .into_iter()
            .flatten()
            .copied()
            .collect();
    list.sort_unstable();
    let index: BTreeMap<Entity, usize> = list.iter().enumerate().map(|(i, e)| (*e, i)).collect();
    // The holds on the ground, worked out before anything is made.
    let world = &app.world;
    let mut holds = Vec::new();
    for g in &w.grounded {
        let Some(j) = world.get::<Joint>(*g).map(|j| j.clone()) else { continue };
        let a_side = !w.member(j.a);
        let ground = if a_side { j.a } else { j.b };
        let gpose = build::pose(world, ground).unwrap_or_default();
        let at = place(&Transform2D { pos: build::to_world(&gpose, anchor_of(&j.kind, a_side)), rot: gpose.rot });
        holds.push(Hold::Fastener { index: index[g], a_side, joint: j, at: at.pos, rot: at.rot });
    }
    for pe in &w.pins {
        let Some(a) = world.get::<Anchor>(*pe).map(|a| a.clone()) else { continue };
        let Some(h) = a.host.filter(|h| !w.member(*h)) else { continue };
        let hrot = build::pose(world, h).map_or(0.0, |t| t.rot);
        let lock = a.lock.and_then(|l| Some((index.get(&l.joint).copied()?, world.get::<Joint>(l.joint).map(|j| j.clone())?)));
        holds.push(Hold::Pin { index: index[pe], lock, rot: hrot + turn });
    }
    // The capture: by NAME, poses relative to the pivot; scripts apart, afresh. Velocities are
    // not copied: the copy starts at rest.
    let cap = crate::body::capture_for_copy(app, method, &list, Placement { pos: from.pos, rot: from.rot }, &["physics.Velocity"])?;
    // References the copy remakes on the board are not "dropped".
    let remade: BTreeSet<(usize, &str)> = holds
        .iter()
        .flat_map(|h| match h {
            Hold::Fastener { index, .. } => vec![(*index, "physics.Joint")],
            Hold::Pin { index, lock, .. } => {
                std::iter::once((*index, "build.Anchor")).chain(lock.as_ref().map(|(i, _)| (*i, "physics.Joint"))).collect()
            }
        })
        .collect();
    // Nor what a copy's sockets and plugs start without (they start free).
    let dropped: Vec<results::CopyDropped> = cap
        .dropped
        .iter()
        .filter(|d| !remade.contains(&(d.index, d.component.as_str())) && !crate::dock::is_state_ref(&d.component, &d.pointer))
        .map(crate::body::copy_dropped)
        .collect();
    // Made.
    let made = gv_assets::scene::spawn_resolved(app, &cap.prefab, Some(Placement { pos: to.pos, rot: to.rot }), None)?;
    let ids: Vec<Entity> = made.entities.iter().map(|s| s.entity).collect();
    if ids.len() != list.len() {
        for e in &ids {
            app.world.despawn(*e);
        }
        return Err(ApiError::internal(format!("{method}: the copy made {} entities of {}", ids.len(), list.len())));
    }
    cap.put_scripts(app, method, &ids)?;
    crate::dock::reset_copied(app, &ids);
    crate::power::reset_copied(app, &ids);
    let copy_of = |e: Entity| index.get(&e).map(|i| ids[*i]);
    let bodies: Vec<Entity> = w.bodies.iter().filter_map(|b| copy_of(*b)).collect();
    let riders: Vec<Entity> = w.riders.iter().filter_map(|b| copy_of(*b)).collect();
    // On their layers, drawn there: a rider on its socket's.
    let from_layers: Vec<(Entity, Option<i32>)> = w
        .bodies
        .iter()
        .filter_map(|b| copy_of(*b).map(|c| (c, None)))
        .chain(w.riders.iter().filter_map(|r| copy_of(*r).map(|c| (c, rider_layer(&app.world, *r)))))
        .collect();
    for (c, rider) in from_layers {
        if let Some(l) = rider.or_else(|| app.world.get::<DepthLayer>(c).map(|d| d.index)) {
            app.world.insert(c, DepthLayer { index: l + delta });
            if let Some(mut v) = app.world.get_mut::<Visual>(c) {
                v.z = layer_z(l + delta);
            }
        }
    }
    for pe in &w.pins {
        let Some(c) = copy_of(*pe) else { continue };
        if let Some(mut a) = app.world.get_mut::<Anchor>(c) {
            a.layer += delta;
        }
    }
    // The pins of the board are where their copies are.
    for pe in &w.ground.world_pins {
        let Some(c) = copy_of(*pe) else { continue };
        let at = app.world.get::<Transform2D>(c).map(|t| t.pos);
        if let (Some(at), Some(mut a)) = (at, app.world.get_mut::<Anchor>(c)) {
            a.local = at;
        }
    }
    // What held the original to the ground holds the copy to the board.
    let mut board = Vec::new();
    for h in holds {
        match h {
            Hold::Fastener { index, a_side, mut joint, at, rot } => {
                let point = build::board_point(app, at);
                app.world.insert(point, Transform2D { pos: at, rot });
                let member = if a_side { joint.b } else { joint.a };
                let Some(mc) = copy_of(member) else { continue };
                if a_side {
                    (joint.a, joint.b) = (point, mc);
                } else {
                    (joint.a, joint.b) = (mc, point);
                }
                set_anchor(&mut joint.kind, a_side, [0.0, 0.0]);
                app.world.insert(ids[index], joint);
                board.push(point);
            }
            Hold::Pin { index, lock, rot } => {
                let c = ids[index];
                let at = app.world.get::<Transform2D>(c).map(|t| t.pos);
                app.world.insert(c, Transform2D { pos: at.unwrap_or_default(), rot });
                if let (Some(at), Some(mut a)) = (at, app.world.get_mut::<Anchor>(c)) {
                    a.host = None;
                    a.local = at;
                }
                app.world.insert(c, RigidBody { kind: BodyKind::Fixed, ..RigidBody::default() });
                if let Some((li, mut joint)) = lock {
                    let Some(part) = copy_of(joint.b) else { continue };
                    (joint.a, joint.b) = (c, part);
                    set_anchor(&mut joint.kind, true, [0.0, 0.0]);
                    app.world.insert(ids[li], joint);
                }
            }
        }
    }
    for c in bodies.iter().chain(&riders) {
        crate::body::apply(app, *c);
    }
    if !w.ropes.is_empty() {
        // The copied ropes drawn on the copy's layers.
        crate::connect::draw_cables(app);
    }
    build::follow(app);
    sync_world(&mut app.world);
    let root = w.root.and_then(copy_of);
    Ok(results::MachineCopied {
        root,
        of: w.root,
        bodies,
        map: list.iter().zip(&ids).map(|(o, c)| [*o, *c]).collect(),
        board,
        pos: to.pos,
        rot: to.rot,
        layer,
        left: w.left(),
        dropped,
    })
}

// ------------------------------------------------------------------------------------ delete

/// Mark a whole machine for the next tick (`machine.delete`, the editor's delete of a machine).
pub(crate) fn delete_whole(app: &mut App, method: &str, w: &Whole) -> Result<results::MachineDeleting, ApiError> {
    crate::body::ready(app, method)?;
    let mut already = Vec::new();
    let mark = |app: &mut App, e: Entity| {
        if app.world.has::<crate::body::Destroy>(e) {
            return false;
        }
        app.world.insert(e, crate::body::Destroy { effect: None, announced: false });
        true
    };
    for b in &w.bodies {
        if !mark(app, *b) {
            already.push(*b);
        }
    }
    // Its pins of the board and in the ground (a pin its bodies host goes with its host), its
    // roots and their scripts: removed with the bodies, without a signal of their own.
    let hosted_here = |world: &World, pe: Entity| world.get::<Anchor>(pe).and_then(|a| a.host).is_some_and(|h| w.member(h));
    let mut with: Vec<Entity> = w.pins.iter().copied().filter(|pe| !hosted_here(&app.world, *pe)).collect();
    with.extend(w.roots.iter().chain(&w.scripts).copied());
    with.sort_unstable();
    with.dedup();
    for e in &with {
        mark(app, *e);
    }
    let mut connectors: Vec<Entity> = w.fasteners.iter().chain(&w.grounded).copied().collect();
    connectors.sort_unstable();
    Ok(results::MachineDeleting { root: w.root, bodies: w.bodies.clone(), with, connectors, already })
}

fn delete(app: &mut App, p: DeleteParams) -> Result<results::MachineDeleting, ApiError> {
    const M: &str = "machine.delete";
    let w = whole(app, M, p.entity)?;
    delete_whole(app, M, &w)
}

// ------------------------------------------------------------------------------------ save

/// A kind name: lower-case letters, digits and underscores, 1 to 64.
fn kind_name(method: &str, name: &str) -> Result<(), ApiError> {
    let ok = !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(ApiError::invalid(format!("{method}: '{name}' is not a kind name"))
            .hint("lower-case letters, digits and underscores, 64 at most (e.g. \"cart\")"))
    }
}

/// The package of the scene the game booted ("core:/scenes/workshop.scene.json" → "core").
pub(super) fn default_package(app: &App) -> Option<String> {
    let projects = app.world.runtime::<crate::project::Projects>()?;
    let scene = projects.scene.as_deref()?;
    scene.split_once(":/").map(|(p, _)| p.to_string()).filter(|p| !p.is_empty())
}

/// Replace every prefab-local reference "@#i" in `v` by "@<names[i]>".
fn named_refs(v: &mut Value, names: &[String]) {
    match v {
        Value::String(s) => {
            if let Some(i) = s.strip_prefix("@#").and_then(|i| i.parse::<usize>().ok())
                && let Some(n) = names.get(i)
            {
                *s = format!("@{n}");
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| named_refs(x, names)),
        Value::Object(o) => o.values_mut().for_each(|x| named_refs(x, names)),
        _ => {}
    }
}

/// Every string of `v` that starts with `@` written with `@@`: a literal in a prefab file.
fn escape_at(v: &mut Value) {
    match v {
        Value::String(s) if s.starts_with('@') => s.insert(0, '@'),
        Value::Array(a) => a.iter_mut().for_each(escape_at),
        Value::Object(o) => o.values_mut().for_each(escape_at),
        _ => {}
    }
}

/// The kind file of a machine: its entities, named, with references by name; poses relative to
/// its pivot, layers relative to its lowest.
pub(crate) fn kind_file(app: &App, method: &str, w: &Whole, name: &str, doc: Option<&str>) -> Result<(Value, usize), ApiError> {
    let world = &app.world;
    // A kind is carried: it holds to nothing.
    let mut held: Vec<Entity> =
        w.ground.world_pins.iter().chain(&w.ground.board_points).chain(w.ground.held.iter().map(|(c, _)| c)).copied().collect();
    held.extend(w.grounded.iter().copied());
    held.sort_unstable();
    held.dedup();
    if !held.is_empty() {
        return Err(ApiError::bad_state(format!(
            "{method}: it holds to the board or the bench ({}): a kind is something a hand carries",
            names(world, &held)
        ))
        .hint("take it off what holds it there (build.delete the pin, weld or slide), then save it")
        .with("held_by", json!(held)));
    }
    if w.roots.len() > 1 {
        return Err(ApiError::bad_state(format!("{method}: machines of {} roots are bound together here ({:?})", w.roots.len(), w.roots))
            .hint("a kind has one root: take them apart (joint.break) and save each"));
    }
    let lowest = w.layers(world).map_or(0, |l| l[0]);
    // The pivot body first: a kind's first body is the part build.spawn answers with. The rest
    // in the order of their ids, as a copy's (`copy_whole`): what build.spawn makes of the file
    // is made in the original's order.
    let mut rest: Vec<Entity> =
        [&w.bodies, &w.fasteners, &w.pins, &w.locks, &w.ropes, &w.rope_parts, &w.roots, &w.scripts, &w.sockets, &w.riders]
            .into_iter()
            .flatten()
            .copied()
            .filter(|e| *e != w.pivot_body)
            .collect();
    rest.sort_unstable();
    let list: Vec<Entity> = std::iter::once(w.pivot_body).chain(rest).collect();
    let is_body = |e: Entity| w.member(e);
    let cap = crate::body::capture_for_copy(app, method, &list, Placement { pos: w.pivot.pos, rot: w.pivot.rot }, &["physics.Velocity"])?;
    // A kind's sockets and plugs are free: what they are docked to is not part of it.
    if let Some(d) = cap.dropped.iter().find(|d| !crate::dock::is_state_ref(&d.component, &d.pointer)) {
        return Err(ApiError::bad_state(format!(
            "{method}: {} of {} refers to {}, which is not part of the machine",
            d.component, d.entity, d.id
        ))
        .hint("a kind holds only what it is made of: remove that reference (entity.patch) or what it names")
        .with("dropped", json!(cap.dropped.iter().map(crate::body::copy_dropped).collect::<Vec<_>>())));
    }
    let mut entities: Vec<(String, serde_json::Map<String, Value>)> = Vec::with_capacity(list.len() + 1);
    // The role of each entity (its core.Name), kept where the file's name must differ.
    let mut roles: Vec<Option<String>> = Vec::with_capacity(list.len() + 1);
    let base = |e: Entity, n: &Option<String>| -> String {
        n.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| {
            if is_body(e) {
                world.get::<Part>(e).map_or("body".into(), |p| p.kind.clone())
            } else if world.has::<Machine>(e) {
                "machine".into()
            } else {
                "entity".into()
            }
        })
    };
    let mut prefab = cap.prefab;
    for (e, ent) in list.iter().zip(prefab.entities.iter_mut()) {
        let c = &mut ent.components;
        // A rider on the layer of the socket it docks in (the kind's plugs stand at its sockets).
        let rider = if w.riders.binary_search(e).is_ok() { rider_layer(world, *e).map(i64::from) } else { None };
        if let Some(Value::Object(d)) = c.get_mut("physics.DepthLayer")
            && let Some(l) = rider.or_else(|| d.get("index").and_then(Value::as_i64))
        {
            d.insert("index".into(), json!(l - i64::from(lowest)));
            if let Some(Value::Object(v)) = c.get_mut("render.Visual") {
                v.insert("z".into(), json!(layer_z((l - i64::from(lowest)) as i32)));
            }
        }
        if let Some(Value::Object(a)) = c.get_mut("build.Anchor")
            && let Some(l) = a.get("layer").and_then(Value::as_i64)
        {
            a.insert("layer".into(), json!(l - i64::from(lowest)));
        }
        if let Some(Value::Object(m)) = c.get_mut("machine.Machine") {
            m.insert("kind".into(), json!(name));
        }
        crate::dock::free_json(c);
        crate::power::free_json(c);
        roles.push(ent.name.clone().filter(|n| !n.is_empty()));
        entities.push((base(*e, &ent.name), std::mem::take(c)));
    }
    // A machine without a root gets one in its kind: what a kind is (machine.Machine.kind).
    if w.roots.is_empty() {
        let mut c = serde_json::Map::new();
        c.insert("machine.Machine".into(), json!({"kind": name, "pivot": {"body": "@#0", "local": [0.0, 0.0]}}));
        c.insert("core.Transform2D".into(), json!({"pos": [0.0, 0.0], "rot": 0.0}));
        let r = entities.len();
        for ((_, comps), e) in entities.iter_mut().zip(&list) {
            if is_body(*e) {
                comps.insert("machine.Member".into(), json!({"machine": format!("@#{r}")}));
            }
        }
        entities.push(("machine".into(), c));
        roles.push(None);
    }
    // Names: unique in the file, so that every reference names one entity. Where that is not
    // the entity's role (two wheels are both "wheel"), the role is written as its core.Name:
    // the spawned kind's members are found by role as the original's are (machine.members).
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for (n, _) in &entities {
        *count.entry(n.as_str()).or_default() += 1;
    }
    let mut taken: BTreeSet<String> = entities.iter().filter(|(n, _)| count[n.as_str()] == 1).map(|(n, _)| n.clone()).collect();
    let mut names: Vec<String> = Vec::with_capacity(entities.len());
    for (i, (n, _)) in entities.iter().enumerate() {
        if count[n.as_str()] == 1 {
            names.push(n.clone());
            continue;
        }
        let mut u = format!("{n}_{i}");
        while taken.contains(&u) {
            u.push('_');
        }
        taken.insert(u.clone());
        names.push(u);
    }
    // The scripts as they are, an `@` of theirs written `@@` (a file's references start with one).
    let mut scripts: BTreeMap<usize, Value> = BTreeMap::new();
    for (i, s) in &cap.scripts {
        let mut s = s.clone();
        escape_at(&mut s);
        scripts.insert(*i, s);
    }
    let mut out = Vec::with_capacity(entities.len());
    for (i, ((_, mut comps), n)) in entities.into_iter().zip(&names).enumerate() {
        for v in comps.values_mut() {
            named_refs(v, &names);
        }
        if let Some(role) = roles.get(i).cloned().flatten()
            && role != *n
        {
            comps.insert("core.Name".into(), json!(role));
        }
        if let Some(s) = scripts.remove(&i) {
            comps.insert("script.Script".into(), s);
        }
        out.push(json!({"name": n, "components": comps}));
    }
    let doc = doc.map(str::to_string).unwrap_or_else(|| {
        format!(
            "A machine saved in the workshop: {} bodies, {} connectors, {} scripts",
            w.bodies.len(),
            w.connectors(world),
            w.scripts.len()
        )
    });
    Ok((json!({"doc": doc, "entities": out}), w.connectors(world)))
}

/// The package a kind is saved into: a package id (no path) of a mounted package. Written into,
/// a bundle is refused: the catalog takes no kinds from one (docs/systems/bundles.md), so
/// build.spawn could never make what was saved (`dry_run` only returns the file).
fn target_package(app: &App, method: &str, package: &str, dry_run: bool) -> Result<(), ApiError> {
    let shown: String = package.chars().take(64).collect();
    if gv_assets::package::validate_id(package).is_err() {
        return Err(ApiError::invalid(format!("{method}: package '{shown}' is not a package id"))
            .hint("give the id of a folder package, e.g. \"core\" ([a-z][a-z0-9_]*, 64 at most; assets.packages lists them): the file goes to its prefabs/kinds/"));
    }
    let Some(assets) = app.world.runtime::<gv_assets::Assets>() else {
        return Err(
            ApiError::bad_state(format!("{method}: no packages are mounted")).hint("dry_run: true returns the file without writing it")
        );
    };
    match assets.vfs().mount(package) {
        None => Err(ApiError::invalid(format!("{method}: package '{package}' is not loaded"))
            .hint("assets.packages lists the loaded packages: give the id of a folder package")),
        Some(m) if m.is_bundle() && !dry_run => Err(ApiError::bad_state(format!(
            "{method}: '{package}' is a bundle, and a bundle adds no kinds to the catalog: build.spawn could not make it again"
        ))
        .hint("save into a folder package (natively), or pass dry_run: true for the file and keep it yourself")),
        Some(_) => Ok(()),
    }
}

fn save(app: &mut App, p: SaveParams) -> Result<results::MachineSaved, ApiError> {
    const M: &str = "machine.save";
    kind_name(M, &p.name)?;
    if let Some(d) = &p.doc
        && (d.len() > 1024 || d.chars().any(char::is_control))
    {
        return Err(ApiError::invalid(format!("{M}: doc must be plain text of 1024 bytes at most")).hint("one line saying what it is"));
    }
    let package = match p.package.clone().or_else(|| default_package(app)) {
        Some(pk) => pk,
        None => {
            return Err(ApiError::invalid(format!("{M}: no package to save into (the game booted no scene of a package)"))
                .hint("give package: the id of a folder package (assets.packages lists them), or dry_run: true for the file"));
        }
    };
    target_package(app, M, &package, p.dry_run)?;
    let cat = crate::catalog::catalog(app, M)?;
    let mut replaced = None;
    if let Some(k) = cat.get(&p.name) {
        if k.machine.is_none() {
            return Err(ApiError::bad_state(format!("{M}: '{}' is a part kind already ({})", p.name, k.source_path()))
                .hint("give the machine another name: build.catalog lists the kinds"));
        }
        if !p.replace {
            return Err(ApiError::bad_state(format!(
                "{M}: '{}' is a machine kind already ({}): a save would replace it",
                p.name,
                k.source_path()
            ))
            .hint("give the machine another name (build.catalog lists the kinds), or replace: true to write over that kind (one you saved before; a package's own kind, a device, is better left as it is)")
            .with("kind", json!(p.name))
            .with("source", json!(k.source_path())));
        }
        replaced = Some(k.source_path().to_string());
    }
    let w = whole(app, M, p.entity)?;
    let (file, connectors) = kind_file(app, M, &w, &p.name, p.doc.as_deref())?;
    let path = format!("{package}:{}{}.prefab.json", crate::catalog::KINDS_DIR, p.name);
    let text = serde_json::to_string_pretty(&file).map_err(|e| ApiError::internal(format!("{M}: {e}")))?;
    let mut written = false;
    if !p.dry_run {
        let mut assets = app.world.runtime_mut::<gv_assets::Assets>().ok_or_else(|| {
            ApiError::bad_state(format!("{M}: no packages are mounted")).hint("dry_run returns the file without writing it")
        })?;
        assets.write_file(&path, text.as_bytes()).map_err(|e| {
            ApiError::bad_state(format!("{M}: {}", e.message))
                .hint("dry_run: true returns the file without writing it (a bundle adds no kinds); natively, save into a folder package")
                .with("why", json!(e.hint))
        })?;
        drop(assets);
        crate::catalog::invalidate(&app.world);
        written = true;
    }
    Ok(results::MachineSaved {
        kind: p.name,
        path,
        written,
        bodies: w.bodies.len(),
        connectors,
        scripts: w.scripts.len(),
        left: w.left(),
        replaced,
        file,
    })
}

// ------------------------------------------------------------------------------------ register

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "machine.move",
        spec(
            "machine",
            "Move a machine as a whole, rigid about its pivot: to | by, rot | turn; refused with what is in the way, or slide: true",
        )
        .mutates()
        .returns::<results::MachineMoved>()
        .example(json!({"entity": "3v0", "by": [0.02, 0.0]})),
        move_,
    );
    api.add(
        "machine.shift",
        spec(
            "machine",
            "Put a whole machine delta layers further (all its bodies, and its pins of the board), or refuse with what is in the way",
        )
        .mutates()
        .returns::<results::MachineShifted>()
        .example(json!({"entity": "9v0", "delta": 1})),
        shift,
    );
    api.add(
        "machine.copy",
        spec("machine", "Copy a whole machine (bodies, connectors, root, scripts afresh) at | by, turn?, layer?; refused whole without room or past a limit")
            .mutates()
            .returns::<results::MachineCopied>()
            .example(json!({"entity": "9v0", "by": [0.1, 0.0]})),
        copy,
    );
    api.add(
        "machine.delete",
        spec("machine", "Delete a whole machine: its bodies are destroyed in the next tick (destroyed signals), its pins, root and scripts go with them")
            .mutates()
            .returns::<results::MachineDeleting>()
            .example(json!({"entity": "9v0"})),
        delete,
    );
    api.add(
        "machine.save",
        spec(
            "machine",
            "Save a machine as a kind of the catalog (prefabs/kinds/<name>.prefab.json of a package); build.spawn {kind} makes it again",
        )
        .mutates()
        .host()
        .no_rollback()
        .returns::<results::MachineSaved>()
        .example(json!({"entity": "9v0", "name": "gearbox", "package": "core", "dry_run": true})),
        save,
    );
}
