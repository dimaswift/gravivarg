//! Stage 5 of ADR 0009, part B: the machine plugin (docs/systems/machine.md). Membership that
//! follows connectivity (each case, with a restore at every tick giving the hashes of the
//! uninterrupted run), roots and pivots, scripts and the relay, the methods between ticks,
//! hostile data, worlds at rest and what it costs. Natively and as wasm under node
//! (`cargo wtest -p gravivarg --test machine`).
use gravivarg::build::{self, Anchor, Fastener, FastenerKind, Lock, Rule};
use gravivarg::machine::{self, Graph, Listen, MAX_MEMBERS, Machine, Member, Pivot};
use gv_core::{App, Entity, Signal, Stage, Transform2D, Value, codes, json};
use gv_engine::Engine;
use gv_physics::{Collider, Joint, JointKind, RigidBody};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;

mod stress;
use stress::*;

/// From one block of a row to the next, m: 24 mm blocks 6 mm apart (a weld bridges the gap;
/// no contact between them).
const W: f32 = 0.03;

// ------------------------------------------------------------------------------------ worlds

/// A paused engine with the workshop's solver settings and no gravity: parts stay put.
fn space() -> Engine {
    let mut e = engine(Rig::Workshop);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// Same, with the packages of `extra` over the game's.
fn space_over(extra: &[&std::path::Path]) -> Engine {
    let mut e = engine_over(Rig::Workshop, extra);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// `n` blocks in a row from `at` to the right on `layer`, each welded to the one before:
/// (blocks, welds).
fn row(app: &mut App, n: usize, at: [f32; 2], layer: i32) -> (Vec<Entity>, Vec<Entity>) {
    let blocks: Vec<Entity> = (0..n).map(|i| spawn(app, "block", [at[0] + W * i as f32, at[1]], layer)).collect();
    let welds = (1..n).map(|i| weld(app, blocks[i - 1], blocks[i])).collect();
    (blocks, welds)
}

/// A weld between two blocks side by side.
fn weld(app: &mut App, a: Entity, b: Entity) -> Entity {
    let (pa, pb) = (pos(app, a), pos(app, b));
    make(app, json!({"kind": "weld", "a": a, "b": b, "at": [(pa[0] + pb[0]) * 0.5, (pa[1] + pb[1]) * 0.5]}))
}

/// The fastener between two bodies, if there is one.
fn weld_between(app: &App, a: Entity, b: Entity) -> Option<Entity> {
    let joints = app.world.store::<Joint>();
    let mut found: Vec<Entity> = app
        .world
        .store::<Fastener>()
        .iter()
        .map(|(j, _)| j)
        .filter(|j| joints.get(*j).is_some_and(|x| (x.a, x.b) == (a, b) || (x.a, x.b) == (b, a)))
        .collect();
    found.sort();
    found.first().copied()
}

fn root_of(app: &mut App, e: Entity) -> Entity {
    ent(&call(app, "machine.root", json!({"entity": e}))["root"])
}

fn member(app: &App, e: Entity) -> Option<Entity> {
    app.world.get::<Member>(e).map(|m| m.machine)
}

fn mach(app: &App, r: Entity) -> Machine {
    app.world.get_cloned::<Machine>(r).unwrap_or_else(|| panic!("{r} is no root"))
}

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

/// What the roots heard: (tick, root, name, data) of every `member_added` and `member_removed`
/// (ticks counted as `sim.step` counts them).
type Said = Rc<RefCell<Vec<(u64, Entity, String, Value)>>>;

fn listen(app: &mut App) -> Said {
    let said: Said = Rc::new(RefCell::new(Vec::new()));
    let into = said.clone();
    app.add_system(Stage::PostTick, "test.machine_ear", 1, move |app: &mut App| {
        let tick = app.world.tick + 1;
        for s in app.events::<Signal>().iter().filter(|s| s.name.starts_with("member_")) {
            into.borrow_mut().push((tick, s.entity, s.name.to_string(), s.data.clone()));
        }
    });
    said
}

fn heard(said: &Said) -> Vec<(u64, Entity, String, Value)> {
    said.borrow().clone()
}

/// A plan: what is done before each tick (1-based, as `sim.step` counts them).
type Plan<'a> = &'a dyn Fn(&mut App, u64);

/// Runs `plan` for `ticks` ticks from where the app is, keeping an image after every tick:
/// then from every image the rest of the run has the hashes of the uninterrupted one, and the
/// roots hear the same. Returns what the roots heard in the uninterrupted run; the app ends
/// where it ended.
fn same_after_a_restore_at_every_tick(app: &mut App, said: &Said, ticks: u64, plan: Plan) -> Vec<(u64, Entity, String, Value)> {
    let start = app.world.tick;
    said.borrow_mut().clear();
    let mut images = vec![(app.snapshot().unwrap(), app.state_hash_hex())];
    for t in 1..=ticks {
        plan(app, start + t);
        step(app, 1);
        assert_eq!(app.last_panic, None);
        images.push((app.snapshot().unwrap(), app.state_hash_hex()));
    }
    let all = heard(said);
    let hashes: Vec<String> = images.iter().map(|i| i.1.clone()).collect();
    for (k, (image, _)) in images[..images.len() - 1].iter().enumerate() {
        app.restore(image).unwrap();
        said.borrow_mut().clear();
        for t in k as u64 + 1..=ticks {
            plan(app, start + t);
            step(app, 1);
            assert_eq!(app.state_hash_hex(), hashes[t as usize], "restored after tick {}: tick {} differs", start + k as u64, start + t);
        }
        let expected: Vec<_> = all.iter().filter(|s| s.0 > start + k as u64).cloned().collect();
        assert_eq!(heard(said), expected, "what the roots heard after a restore at tick {}", start + k as u64);
    }
    all
}

/// A pass over what the last pass left changes nothing (no write, no signal).
fn a_second_pass_changes_nothing(app: &mut App) {
    let before = app.state_hash_hex();
    machine::forget(app);
    let pass = machine::track(app).expect("a pass");
    assert!(pass.idle(), "a second pass did {pass:?}");
    assert_eq!(app.state_hash_hex(), before);
}

// ------------------------------------------------------------------------------------ tracking

/// A body welded to a member joins at the next tick; cut off, the half without the pivot
/// leaves; welded back, it joins again. The roots hear each, and a restore at every tick
/// gives the same run.
#[test]
fn a_body_bound_to_a_member_joins_and_one_cut_off_leaves() {
    let mut e = space();
    let app = &mut e.app;
    let said = listen(app);
    let (b, _) = row(app, 3, [0.0, 0.2], 1);
    let r = root_of(app, b[0]);
    assert_eq!(b.iter().map(|x| member(app, *x)).collect::<Vec<_>>(), vec![Some(r); 3], "machine.root makes the bound set members");
    assert_eq!(mach(app, r).pivot, Pivot { body: b[0], local: [0.0, 0.0] }, "the lowest body's origin");
    let d = spawn(app, "block", [W * 3.0, 0.2], 1);
    step(app, 2);
    assert!(heard(&said).is_empty(), "machine.root sends nothing: {:?}", heard(&said));
    // The plan reads what it acts on from the world: after a restore it acts on the same.
    let plan = |app: &mut App, t: u64| match t - 2 {
        1 => {
            weld(app, b[2], d);
        }
        4 => {
            let j = weld_between(app, b[1], b[2]).expect("the weld");
            call(app, "joint.break", json!({"joint": j}));
        }
        8 => {
            weld(app, b[1], b[2]);
        }
        _ => {}
    };
    let got = same_after_a_restore_at_every_tick(app, &said, 12, &plan);
    let want = vec![
        (3, r, "member_added".to_string(), json!({"member": d})),
        // Broken between ticks: the tick removes the weld (joint.stress, 530), the track
        // (532) sees it in the same tick.
        (6, r, "member_removed".to_string(), json!({"member": b[2], "why": "unbound"})),
        (6, r, "member_removed".to_string(), json!({"member": d, "why": "unbound"})),
        // Made between ticks: the next tick's tidy (180) sees it.
        (10, r, "member_added".to_string(), json!({"member": b[2]})),
        (10, r, "member_added".to_string(), json!({"member": d})),
    ];
    assert_eq!(got, want);
    assert_eq!([b[0], b[1], b[2], d].map(|x| member(app, x)), [Some(r); 4]);
    a_second_pass_changes_nothing(app);
}

/// The nearest member decides who a loose body joins (hops through loose bodies); at the
/// same distance the lower root takes it. Both machines keep what they have.
#[test]
fn the_nearest_member_decides_and_a_tie_goes_to_the_lower_root() {
    let mut e = space();
    let app = &mut e.app;
    let said = listen(app);
    let b: Vec<Entity> = (0..5).map(|i| spawn(app, "block", [W * i as f32, 0.2], 1)).collect();
    let (ra, rb) = (root_of(app, b[0]), root_of(app, b[4]));
    assert!(ra < rb);
    step(app, 1);
    let plan = |app: &mut App, t: u64| {
        if t == 3 {
            for i in 1..5 {
                weld(app, b[i - 1], b[i]);
            }
        }
    };
    let got = same_after_a_restore_at_every_tick(app, &said, 4, &plan);
    assert_eq!(b.iter().map(|x| member(app, *x)).collect::<Vec<_>>(), [Some(ra), Some(ra), Some(ra), Some(rb), Some(rb)]);
    let added = |r: Entity, m: Entity| (3, r, "member_added".to_string(), json!({"member": m}));
    assert_eq!(got, vec![added(ra, b[1]), added(rb, b[3]), added(ra, b[2])], "a level at a time, the lower root first");
    let i = call(app, "machine.info", json!({"entity": b[2]}));
    assert_eq!((ent(&i["root"]), ents(&i["bodies"]), ents(&i["roots"]), u(&i["bound"])), (ra, b[..3].to_vec(), vec![ra, rb], 5), "{i}");
    a_second_pass_changes_nothing(app);
}

const LISTENER: &str = r#"
-- Counts what it hears; keeps the last signal's name and member.
function on_signal(self, name, data)
    local v = self.vars
    v.heard = (v.heard or 0) + 1
    v.last = name
    v.member = data and data.member
    v.names = (v.names or "") .. name .. " "
end
"#;

/// A package `mtest` with the listener script (`mtest:/scripts/listener.lua`).
fn scripts(name: &str) -> PathBuf {
    let root = tmp(&format!("machine_{name}"));
    package(&root, "mtest", &[("scripts/listener.lua", LISTENER.to_string())]);
    root
}

fn vars(app: &mut App, e: Entity) -> Value {
    component(app, e, "script.Script")["vars"].clone()
}

fn add_script(app: &mut App, e: Entity, src: &str, vars: Value, listen: Value) -> (Entity, Entity) {
    let r = call(app, "machine.script", json!({"entity": e, "src": src, "vars": vars, "listen": listen}));
    (ent(&r["root"]), ent(&r["script"]))
}

/// Two machines welded together keep their members and their scripts (a battery welded into a
/// car is still a battery); each script hears what is sent to its own machine only, with
/// `member`; whole-machine questions see both. Unwelded, nothing changes either.
#[test]
fn two_machines_welded_together_keep_their_members_and_scripts() {
    let pkg = scripts("two");
    let mut e = space_over(&[&pkg]);
    let app = &mut e.app;
    let said = listen(app);
    let (a, _) = row(app, 2, [0.0, 0.2], 1);
    let (b, _) = row(app, 2, [2.0 * W, 0.2], 1);
    let (ra, sa) = add_script(app, a[0], "mtest:/scripts/listener.lua", json!({}), json!([]));
    let (rb, sb) = add_script(app, b[0], "mtest:/scripts/listener.lua", json!({}), json!([]));
    step(app, 1);
    let plan = |app: &mut App, t: u64| match t {
        3 => {
            weld(app, a[1], b[0]);
        }
        5 => {
            call(app, "script.signal", json!({"entity": b[1], "name": "ping", "data": {"n": 1}}));
        }
        7 => {
            let j = weld_between(app, a[1], b[0]).unwrap();
            call(app, "joint.break", json!({"joint": j}));
        }
        _ => {}
    };
    let got = same_after_a_restore_at_every_tick(app, &said, 9, &plan);
    assert!(got.is_empty(), "nobody joined or left: {got:?}");
    assert_eq!([a[0], a[1], b[0], b[1]].map(|x| member(app, x)), [Some(ra), Some(ra), Some(rb), Some(rb)]);
    // The ping to b1 reaches b's script only; the broken weld's joint_broke goes to both of
    // its bodies, each heard by its own machine's script.
    let (va, vb) = (vars(app, sa), vars(app, sb));
    assert_eq!((va["names"].clone(), va["member"].clone()), (json!("joint_broke "), json!(a[1])), "{va}");
    assert_eq!((vb["names"].clone(), vb["member"].clone()), (json!("ping joint_broke "), json!(b[0])), "{vb}");
    // While welded, info says both are bound.
    weld(app, a[1], b[0]);
    step(app, 1);
    let i = call(app, "machine.info", json!({"entity": a[0]}));
    assert_eq!((ents(&i["bodies"]), ents(&i["scripts"]), ents(&i["roots"]), u(&i["bound"])), (a.clone(), vec![sa], vec![ra, rb], 4), "{i}");
    let weld_ab = weld_between(app, a[1], b[0]).unwrap();
    assert_eq!(machine::machine_of(&app.world, weld_ab), Some(ra), "a fastener belongs to the lower root of its bodies");
    a_second_pass_changes_nothing(app);
}

/// The pivot's body destroyed: the pivot moves to the lowest body left, at the same world
/// point; the root stays where it was. The scripts hear `destroyed` with the member.
#[test]
fn the_pivot_body_gone_moves_the_pivot_keeping_its_world_point() {
    let pkg = scripts("pivot");
    let mut e = space_over(&[&pkg]);
    let app = &mut e.app;
    let said = listen(app);
    let (b, _) = row(app, 3, [0.0, 0.2], 1);
    let r = ent(&call(app, "machine.root", json!({"entity": b[1], "local": [0.004, 0.003]}))["root"]);
    let (_, s) = add_script(app, b[0], "mtest:/scripts/listener.lua", json!({}), json!([]));
    step(app, 1);
    let point = pos(app, r);
    let want = build::to_world(&tf(app, b[0]), [0.004, 0.003]);
    assert!(dist(point, want) < 1e-6, "the root is at the pivot: {point:?} {want:?}");
    let plan = |app: &mut App, t: u64| {
        if t == 3 {
            call(app, "body.destroy", json!({"entity": b[0]}));
        }
    };
    let got = same_after_a_restore_at_every_tick(app, &said, 4, &plan);
    assert!(!alive(app, b[0]));
    assert!(got.is_empty(), "a destroyed member is told by `destroyed`, not member_removed: {got:?}");
    let m = mach(app, r);
    assert_eq!(m.pivot.body, b[1], "the lowest body left");
    let now = build::to_world(&tf(app, b[1]), m.pivot.local);
    assert!(dist(now, point) < 1e-5 && dist(pos(app, r), point) < 1e-5, "the same world point: {now:?} {:?} {point:?}", pos(app, r));
    let v = vars(app, s);
    assert_eq!((v["last"].clone(), v["member"].clone()), (json!("destroyed"), json!(b[0])), "{v}");
    a_second_pass_changes_nothing(app);
}

/// No bodies left: the root goes, and its script entities with it.
#[test]
fn no_bodies_left_takes_the_root_and_its_scripts() {
    let pkg = scripts("gone");
    let mut e = space_over(&[&pkg]);
    let app = &mut e.app;
    let said = listen(app);
    let (b, _) = row(app, 2, [0.0, 0.2], 1);
    let (r, s) = add_script(app, b[0], "mtest:/scripts/listener.lua", json!({}), json!([]));
    let (_, s2) = add_script(app, b[1], "mtest:/scripts/listener.lua", json!({}), json!([]));
    step(app, 1);
    let plan = |app: &mut App, t: u64| match t {
        3 => {
            call(app, "body.destroy", json!({"entity": b[0]}));
        }
        5 => {
            call(app, "body.destroy", json!({"entity": b[1]}));
        }
        _ => {}
    };
    same_after_a_restore_at_every_tick(app, &said, 7, &plan);
    assert!(!alive(app, r) && !alive(app, s) && !alive(app, s2), "root and scripts gone");
    assert!(app.world.store::<Machine>().is_empty() && app.world.store::<Member>().is_empty());
}

/// A member that cannot move any more leaves (`why: "fixed"`); the ground it is welded to is
/// never a member; welded to the bench, two machines stay two.
#[test]
fn a_member_made_fixed_leaves_and_the_ground_joins_nothing() {
    let mut e = space();
    let app = &mut e.app;
    let said = listen(app);
    let bench = post_at(app, [-W, 0.2]);
    let (a, _) = row(app, 2, [0.0, 0.2], 1);
    let (b, _) = row(app, 2, [-3.0 * W, 0.2], 1);
    weld(app, a[0], bench);
    weld(app, b[1], bench);
    let (ra, rb) = (root_of(app, a[0]), root_of(app, b[0]));
    step(app, 1);
    assert_eq!(member(app, bench), None);
    let plan = |app: &mut App, t: u64| {
        if t == 3 {
            call(app, "entity.patch", json!({"entity": a[1], "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
        }
    };
    let got = same_after_a_restore_at_every_tick(app, &said, 4, &plan);
    assert_eq!(got, vec![(3, ra, "member_removed".to_string(), json!({"member": a[1], "why": "fixed"}))]);
    assert_eq!([a[0], a[1], b[0], b[1], bench].map(|x| member(app, x)), [Some(ra), None, Some(rb), Some(rb), None]);
    let i = call(app, "machine.info", json!({"entity": a[0]}));
    assert_eq!((ents(&i["roots"]), u(&i["bound"])), (vec![ra], 1), "{i}");
    let err = refused(app, "machine.info", json!({"entity": bench}), codes::BAD_STATE);
    assert!(err.message.contains("the ground is no machine"), "{err:?}");
    a_second_pass_changes_nothing(app);
}

// ------------------------------------------------------------------------------------ agreement

/// A small deterministic generator (xorshift64*).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

fn raw_body(app: &mut App, dynamic: bool, at: [f32; 2]) -> Entity {
    let e = app.world.spawn();
    app.world.insert(e, Transform2D { pos: at, rot: 0.0 });
    app.world.set_json(e, "physics.RigidBody", json!({"kind": if dynamic { "dynamic" } else { "fixed" }})).unwrap();
    e
}

fn raw_fastener(app: &mut App, kind: FastenerKind, a: Entity, b: Entity) -> Entity {
    let j = app.world.spawn();
    app.world
        .insert(j, Joint { a, b, kind: JointKind::Fixed { anchor_a: [0.0; 2], anchor_b: [0.0; 2], angle: 0.0 }, contacts_enabled: false });
    app.world.insert(j, gravivarg::build::Fastener { kind });
    j
}

fn raw_root(app: &mut App, body: Entity) -> Entity {
    let r = app.world.spawn();
    app.world.insert(r, Machine { kind: None, name: None, pivot: Pivot { body, local: [0.0, 0.0] }, listen: Vec::new() });
    r
}

/// What the track left, checked against the rule (`connected_set`, bound): every root's pivot
/// is its member, its members are bound to the pivot, every body bound to a member is a member
/// of some machine, and the index's answer for every body is the rule's.
fn check_tracked(app: &App, seed: u64) {
    let w = &app.world;
    let graph = Graph::of(w);
    let mut bodies: Vec<Entity> = w.store::<RigidBody>().entities().to_vec();
    bodies.sort();
    for b in &bodies {
        if machine::machine_body(w, *b) {
            assert_eq!(graph.component(*b), build::connected_set(w, *b, Rule::Bound).bodies, "seed {seed}: the graph of {b}");
        }
    }
    let mut roots: Vec<Entity> = w.store::<Machine>().entities().to_vec();
    roots.sort();
    for r in &roots {
        let m = mach(app, *r);
        assert_eq!(member(app, m.pivot.body), Some(*r), "seed {seed}: the pivot of {r} is its member");
        let set: BTreeSet<Entity> = build::connected_set(w, m.pivot.body, Rule::Bound).bodies.into_iter().collect();
        let (mine, _) = machine::members(w, *r);
        assert!(mine.iter().all(|b| set.contains(b)), "seed {seed}: members of {r} outside its bound set");
        for b in &set {
            assert!(member(app, *b).is_some(), "seed {seed}: {b} is bound to {r}'s pivot and no member");
        }
    }
    for (e, m) in w.store::<Member>().iter() {
        assert!(w.has::<Machine>(m.machine) && m.machine != e, "seed {seed}: {e} names no machine");
    }
}

/// 100 random assemblies of raw components with random roots, then fasteners taken away and
/// added twice: after each pass what the track left agrees with `connected_set`, and a pass
/// over it changes nothing.
#[test]
fn the_track_agrees_with_the_bound_rule_on_random_assemblies() {
    let _turn = log_turn();
    let mut e = space();
    let app = &mut e.app;
    let mut checked = 0;
    for seed in 0..100u64 {
        let mut r = Rng(0x51A7_E5ED ^ ((seed + 1) * 0x9E37_79B9));
        let n = 2 + r.below(30) as usize;
        let mut bodies: Vec<Entity> = (0..n).map(|i| raw_body(app, !r.chance(10), [0.01 * i as f32, 0.0])).collect();
        let pick = |r: &mut Rng, of: &[Entity]| of[r.below(of.len() as u64) as usize];
        let mut fasteners = Vec::new();
        for _ in 0..r.below(2 * n as u64) {
            let (a, b) = (pick(&mut r, &bodies), pick(&mut r, &bodies));
            let kind = FastenerKind::ALL[r.below(7) as usize];
            fasteners.push(raw_fastener(app, kind, a, b));
        }
        let mut pins = Vec::new();
        for _ in 0..r.below(n as u64 / 3 + 1) {
            let host = (!r.chance(25)).then(|| pick(&mut r, &bodies));
            let part = pick(&mut r, &bodies);
            let pin = app.world.spawn();
            let lock = app.world.spawn();
            app.world.insert(
                pin,
                Anchor { host, local: [0.0; 2], layer: 1, motor: None, lock: Some(Lock { part, joint: lock, socket: [0.0; 2] }) },
            );
            pins.push(pin);
            pins.push(lock);
        }
        let roots: Vec<Entity> = (0..1 + r.below(4)).map(|_| raw_root(app, pick(&mut r, &bodies))).collect();
        for round in 0..3 {
            machine::forget(app);
            machine::track(app);
            check_tracked(app, seed);
            a_second_pass_changes_nothing(app);
            checked += 1;
            // Some fasteners go, some come; a body goes.
            for _ in 0..r.below(4) {
                if !fasteners.is_empty() {
                    let f = fasteners.remove(r.below(fasteners.len() as u64) as usize);
                    app.world.despawn(f);
                }
            }
            for _ in 0..r.below(4) {
                let (a, b) = (pick(&mut r, &bodies), pick(&mut r, &bodies));
                fasteners.push(raw_fastener(app, FastenerKind::Weld, a, b));
            }
            if round == 1 && bodies.len() > 2 {
                let d = bodies.remove(r.below(bodies.len() as u64) as usize);
                app.world.despawn(d);
            }
        }
        for x in bodies.iter().chain(&fasteners).chain(&pins).chain(&roots) {
            app.world.despawn(*x);
        }
        let left: Vec<Entity> = app.world.store::<Member>().entities().to_vec();
        for x in left {
            app.world.despawn(x);
        }
    }
    eprintln!("MACHINE agreement: {checked} passes over 100 random assemblies agree with connected_set");
}

// ------------------------------------------------------------------------------------ hostile data

/// The tests that count the `machine` log records and those that write some take turns (the
/// log is the process's).
static LOG: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn log_turn() -> std::sync::MutexGuard<'static, ()> {
    LOG.lock().unwrap_or_else(|e| e.into_inner())
}

fn log_cursor(app: &mut App) -> u64 {
    call(app, "log.tail", json!({"limit": 1}))["cursor"].as_u64().unwrap_or(0)
}

/// The log records of target `machine` at `level` or worse since `after` (no other test of
/// this file writes any: the log is the process's).
fn machine_log(app: &mut App, after: u64, level: &str) -> Vec<String> {
    let r = call(app, "log.tail", json!({"level": level, "after": after, "target": "machine", "limit": 1000}));
    r["records"].as_array().unwrap_or_else(|| panic!("{r}")).iter().map(|x| x["msg"].as_str().unwrap_or("").to_string()).collect()
}

/// A row of three welded blocks rooted on the first, a loose block welded to nothing, a dead
/// entity, and the listener script's package.
struct Hostile {
    b: Vec<Entity>,
    w: Vec<Entity>,
    r: Entity,
    loose: Entity,
    dead: Entity,
}

fn hostile_world(app: &mut App) -> Hostile {
    let (b, w) = row(app, 3, [0.0, 0.2], 1);
    let r = root_of(app, b[0]);
    let loose = spawn(app, "block", [0.5, 0.2], 1);
    let dead = app.world.spawn();
    app.world.despawn(dead);
    step(app, 1);
    Hostile { b, w, r, loose, dead }
}

fn spawn_with(app: &mut App, components: Value) -> Entity {
    ent(&call(app, "entity.spawn", json!({"components": components}))["entity"])
}

fn machine_value(body: Entity) -> Value {
    json!({"pivot": {"body": body, "local": [0.0, 0.0]}})
}

/// Every root is where a root may be: finite, with a finite pivot.
fn all_finite(app: &App) {
    for (r, m) in app.world.store::<Machine>().iter() {
        assert!(m.pivot.local.iter().all(|v| v.is_finite()), "{r}: {m:?}");
        if let Some(t) = app.world.get::<Transform2D>(r) {
            assert!(t.pos.iter().all(|v| v.is_finite()) && t.rot.is_finite(), "{r}: {t:?}");
        }
    }
}

/// Hostile data (entity.spawn / set / patch): a Machine on a body or a connector, a pivot on a
/// dead body, on another machine's member, two roots naming one body, Members naming a dead
/// root, no root or themselves (bodies and script entities), a cycle of roots, a Member on a
/// connector. The next tick repairs each with one warning (a root whose pivot body is dead and
/// that has no bodies goes like one whose last body was destroyed: an info line); nothing
/// panics, nothing non-finite is stored.
#[test]
fn hostile_data_is_repaired_by_the_next_tick_with_one_warning() {
    let _turn = log_turn();
    type Case = (&'static str, fn(&mut App, &Hostile) -> Value, fn(&mut App, &Hostile, &Value), usize);
    let pkg = scripts("hostile");
    let cases: Vec<Case> = vec![
        (
            "a Machine on a body",
            |app, h| {
                call(app, "entity.set", json!({"entity": h.b[1], "components": {"machine.Machine": machine_value(h.b[1])}}));
                Value::Null
            },
            |app, h, _| {
                assert!(!app.world.has::<Machine>(h.b[1]));
                assert_eq!(member(app, h.b[1]), Some(h.r));
            },
            1,
        ),
        (
            "a Machine on a connector",
            |app, h| {
                call(app, "entity.set", json!({"entity": h.w[0], "components": {"machine.Machine": machine_value(h.b[1])}}));
                Value::Null
            },
            |app, h, _| assert!(!app.world.has::<Machine>(h.w[0])),
            1,
        ),
        (
            "a root whose pivot body is dead",
            |app, h| json!(spawn_with(app, json!({"machine.Machine": machine_value(h.dead)}))),
            |app, _, v| assert!(!alive(app, ent(v)), "the root without bodies goes"),
            0,
        ),
        (
            "a root whose pivot is another machine's member",
            |app, h| json!(spawn_with(app, json!({"machine.Machine": machine_value(h.b[1])}))),
            |app, h, v| {
                assert!(!alive(app, ent(v)));
                assert_eq!(member(app, h.b[1]), Some(h.r), "the member stays where it was");
            },
            1,
        ),
        (
            "a pivot moved by data onto another machine's member",
            |app, h| {
                let other = root_of(app, h.loose);
                call(
                    app,
                    "entity.patch",
                    json!({"entity": h.r, "component": "machine.Machine", "pointer": "/pivot/body", "value": h.loose}),
                );
                json!(other)
            },
            |app, h, v| {
                assert_eq!(mach(app, h.r).pivot.body, h.b[0], "back to its lowest body");
                assert_eq!(member(app, h.loose), Some(ent(v)));
            },
            1,
        ),
        (
            "two roots naming one loose body",
            |app, h| {
                let one = spawn_with(app, json!({"machine.Machine": machine_value(h.loose)}));
                let two = spawn_with(app, json!({"machine.Machine": machine_value(h.loose)}));
                json!([one, two])
            },
            |app, h, v| {
                let (one, two) = (ent(&v[0]), ent(&v[1]));
                assert_eq!(member(app, h.loose), Some(one), "the lower root takes it");
                assert!(!alive(app, two), "the other has no body");
            },
            1,
        ),
        (
            "Members naming a dead root, no root and themselves",
            |app, h| {
                let (x, y) = (spawn(app, "block", [0.6, 0.2], 1), spawn(app, "block", [0.7, 0.2], 1));
                for (e, m) in [(h.loose, h.dead), (x, h.b[1]), (y, y)] {
                    call(app, "entity.set", json!({"entity": e, "components": {"machine.Member": {"machine": m}}}));
                }
                json!([x, y])
            },
            |app, h, v| {
                for e in [h.loose, ent(&v[0]), ent(&v[1])] {
                    assert_eq!(member(app, e), None, "{e}");
                }
            },
            1,
        ),
        (
            "a Member naming a dead root on a body bound to a machine",
            |app, h| {
                let x = spawn(app, "block", [3.0 * W, 0.2], 1);
                weld(app, h.b[2], x);
                call(app, "entity.set", json!({"entity": x, "components": {"machine.Member": {"machine": h.dead}}}));
                json!(x)
            },
            |app, h, v| assert_eq!(member(app, ent(v)), Some(h.r), "let go, then it joins the machine it is bound to"),
            1,
        ),
        (
            "script entities of a dead root and of a body",
            |app, h| {
                let s = spawn_with(
                    app,
                    json!({"machine.Member": {"machine": h.dead}, "script.Script": {"src": "mtest:/scripts/listener.lua"}}),
                );
                let t = spawn_with(
                    app,
                    json!({"machine.Member": {"machine": h.b[1]}, "script.Script": {"src": "mtest:/scripts/listener.lua"}}),
                );
                json!([s, t])
            },
            |app, _, v| assert!(!alive(app, ent(&v[0])) && !alive(app, ent(&v[1])), "gone"),
            1,
        ),
        (
            "a cycle of roots",
            |app, h| {
                let other = root_of(app, h.loose);
                call(app, "entity.set", json!({"entity": h.r, "components": {"machine.Member": {"machine": other}}}));
                call(app, "entity.set", json!({"entity": other, "components": {"machine.Member": {"machine": h.r}}}));
                json!(other)
            },
            |app, h, v| {
                assert!(!app.world.has::<Member>(h.r) && !app.world.has::<Member>(ent(v)));
                assert_eq!((member(app, h.b[0]), member(app, h.loose)), (Some(h.r), Some(ent(v))), "each keeps its bodies");
            },
            1,
        ),
        (
            "a Member on a connector",
            |app, h| {
                call(app, "entity.set", json!({"entity": h.w[1], "components": {"machine.Member": {"machine": h.r}}}));
                Value::Null
            },
            |app, h, _| assert!(!app.world.has::<Member>(h.w[1])),
            1,
        ),
    ];
    for (name, make, check, warnings) in cases {
        let mut e = space_over(&[&pkg]);
        let app = &mut e.app;
        let h = hostile_world(app);
        let v = make(app, &h);
        let cursor = log_cursor(app);
        step(app, 2);
        assert_eq!(app.last_panic, None, "{name}");
        check(app, &h, &v);
        let warned = machine_log(app, cursor, "warn");
        assert_eq!(warned.len(), warnings, "{name}: {warned:?}");
        all_finite(app);
        a_second_pass_changes_nothing(app);
        eprintln!("MACHINE hostile, {name}: {warned:?}");
    }
}

/// Values a machine cannot hold are refused where they are written, with what to do: a pivot
/// that is not finite (1e39 reads as infinity in an f32) or far from its body, a name too
/// long, a signal it does not know, a signal twice; in a scene file too, which then spawns
/// nothing.
#[test]
fn values_a_machine_cannot_hold_are_refused() {
    let mut e = space();
    let app = &mut e.app;
    let h = hostile_world(app);
    let before = app.state_hash_hex();
    let bad = [
        (json!({"pivot": {"body": h.b[0], "local": [1e39, 0.0]}}), "finite"),
        (json!({"pivot": {"body": h.b[0], "local": [50.0, 0.0]}}), "within"),
        (json!({"pivot": {"body": h.b[0], "local": [0.0, 0.0]}, "name": "n".repeat(65)}), "64 at most"),
        (json!({"pivot": {"body": h.b[0], "local": [0.0, 0.0]}, "listen": ["sound"]}), "impact"),
        (json!({"pivot": {"body": h.b[0], "local": [0.0, 0.0]}, "listen": ["impact", "impact"]}), "twice"),
        (json!({"pivot": {"body": h.b[0]}}), "local"),
    ];
    for (value, says) in &bad {
        let err = app.call("entity.set", json!({"entity": h.r, "components": {"machine.Machine": value}})).expect_err(&value.to_string());
        assert!(err.to_string().contains(says), "{value}: {err}");
        let err = app.call("entity.spawn", json!({"components": {"machine.Machine": value}})).expect_err(&value.to_string());
        assert!(err.to_string().contains(says), "{value}: {err}");
    }
    let err = app
        .call("entity.patch", json!({"entity": h.r, "component": "machine.Machine", "pointer": "/pivot/local/0", "value": 1e39}))
        .unwrap_err();
    assert!(err.to_string().contains("finite"), "{err}");
    assert_eq!(app.state_hash_hex(), before, "nothing was written");
    // A scene that holds one spawns nothing.
    let root = tmp("machine_scene");
    let scene = json!({"entities": [
        {"name": "base", "components": {"core.Transform2D": {"pos": [0.3, 0.3]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.01]}}}}},
        {"name": "crane", "components": {"machine.Machine": {"pivot": {"body": "@base", "local": [1e39, 0.0]}}}},
    ]});
    package(&root, "mscene", &[("scenes/bad.scene.json", scene.to_string())]);
    drop(e);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let before = app.state_hash_hex();
    let err = app.call("scene.load", json!({"path": "mscene:/scenes/bad.scene.json"})).expect_err("refused");
    assert!(err.to_string().contains("finite"), "{err}");
    assert_eq!(app.state_hash_hex(), before);
}

/// A machine as data in a scene: a root naming its pivot body; the first tick makes every
/// body bound to it a member.
#[test]
fn a_machine_in_a_scene_file_gets_its_members_at_the_first_tick() {
    let root = tmp("machine_scene_ok");
    let body = |x: f32| json!({"core.Transform2D": {"pos": [x, 0.3]}, "physics.RigidBody": {}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.01]}}}, "physics.DepthLayer": {"index": 1}});
    let joint = json!({"physics.Joint": {"a": "@base", "b": "@arm", "kind": {"fixed": {"anchor_a": [0.015, 0.0], "anchor_b": [-0.015, 0.0]}}}, "build.Fastener": {"kind": "weld"}});
    let scene = json!({"entities": [
        {"name": "base", "components": body(0.3)},
        {"name": "arm", "components": body(0.33)},
        {"name": "weld", "components": joint},
        {"name": "crane", "components": {"machine.Machine": {"name": "crane", "pivot": {"body": "@base", "local": [0.0, 0.0]}}}},
    ]});
    package(&root, "mscene", &[("scenes/crane.scene.json", scene.to_string())]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let said = listen(app);
    call(app, "scene.load", json!({"path": "mscene:/scenes/crane.scene.json"}));
    let find = |app: &App, n: &str| app.world.find_by_name(n)[0];
    let (base, arm, crane) = (find(app, "base"), find(app, "arm"), find(app, "crane"));
    step(app, 1);
    assert_eq!((member(app, base), member(app, arm)), (Some(crane), Some(crane)));
    let added: Vec<Value> = heard(&said).iter().map(|s| s.3["member"].clone()).collect();
    assert_eq!(added, vec![json!(base), json!(arm)], "the pivot claimed, then what is bound to it");
    let l = call(app, "machine.list", json!({"name": "crane"}));
    assert_eq!((u(&l["count"]), ent(&l["machines"][0]["root"])), (1, crane), "{l}");
}

/// 2 049 bodies welded in a chain, all members of one root (only data can make that): the
/// machine keeps 2 048 and lets the highest go, with one warning; a second pass changes
/// nothing.
#[test]
fn a_machine_of_more_than_2048_bodies_lets_the_highest_go() {
    let _turn = log_turn();
    let mut e = space();
    let app = &mut e.app;
    let said = listen(app);
    let n = MAX_MEMBERS + 1;
    let bodies: Vec<Entity> = (0..n).map(|i| raw_body(app, true, [-9.0 + 0.008 * i as f32, 9.0])).collect();
    for w in bodies.windows(2) {
        raw_fastener(app, FastenerKind::Weld, w[0], w[1]);
    }
    let r = raw_root(app, bodies[0]);
    for b in &bodies {
        app.world.insert(*b, Member { machine: r, turned_on: Vec::new() });
    }
    let cursor = log_cursor(app);
    step(app, 1);
    assert_eq!(app.last_panic, None);
    let (mine, _) = machine::members(&app.world, r);
    assert_eq!(mine.len(), MAX_MEMBERS);
    assert_eq!(member(app, bodies[n - 1]), None, "the highest");
    assert_eq!(heard(&said), vec![(1, r, "member_removed".to_string(), json!({"member": bodies[n - 1], "why": "full"}))]);
    let warned = machine_log(app, cursor, "warn");
    assert_eq!(warned.len(), 1, "{warned:?}");
    a_second_pass_changes_nothing(app);
    step(app, 1);
    assert_eq!(heard(&said).len(), 1, "and not again");
}

// ------------------------------------------------------------------------------------ principle 5

/// Every `machine.*` method that changes the world, called between ticks: call, snapshot, step
/// 40 ticks, hashes and what the roots heard; restore, step, the same. The reads change
/// nothing. The world: gravity, a floor, a row of three blocks on it with a listener's
/// package, a block falling onto it (contacts, an impact).
#[test]
fn every_machine_method_between_ticks_is_state() {
    let pkg = scripts("p5");
    type Calls = fn(&[Entity]) -> Vec<(&'static str, Value)>;
    let cases: Vec<(&str, Calls)> = vec![
        ("machine.root", |b| {
            vec![(
                "machine.root",
                json!({"entity": b[1], "name": "row", "kind": "test", "pivot": b[2], "local": [0.003, 0.0], "listen": ["impact"]}),
            )]
        }),
        ("machine.pivot, rooting", |b| vec![("machine.pivot", json!({"entity": b[0], "at": [W, 0.02]}))]),
        ("machine.pivot of a root", |b| {
            vec![("machine.root", json!({"entity": b[0]})), ("machine.pivot", json!({"entity": b[2], "local": [0.0, 0.005]}))]
        }),
        ("machine.name, rooting", |b| vec![("machine.name", json!({"entity": b[1], "name": "row", "kind": "test"}))]),
        ("machine.name of a root", |b| {
            vec![("machine.root", json!({"entity": b[0], "name": "a"})), ("machine.name", json!({"entity": b[0], "name": ""}))]
        }),
        ("machine.script, rooting, listening", |b| {
            vec![(
                "machine.script",
                json!({"entity": b[0], "src": "mtest:/scripts/listener.lua", "vars": {"k": 1}, "name": "ear", "listen": ["impact", "contact"]}),
            )]
        }),
        ("machine.script twice", |b| {
            vec![
                ("machine.script", json!({"entity": b[0], "src": "mtest:/scripts/listener.lua"})),
                ("machine.script", json!({"entity": b[2], "src": "core:/scripts/machine_impacts.lua", "listen": ["impact"]})),
            ]
        }),
    ];
    for (name, calls) in cases {
        let mut e = engine_over(Rig::Workshop, &[&pkg]);
        let app = &mut e.app;
        let said = listen(app);
        floor(app, -0.5, 0.5, 0.0);
        let (b, _) = row(app, 3, [0.0, 0.0125], 1);
        spawn(app, "block", [W, 0.08], 1);
        step(app, 12);
        let before = app.state_hash_hex();
        for (m, p) in [
            ("machine.info", json!({"entity": b[0]})),
            ("machine.list", json!({})),
            ("machine.members", json!({"entity": b[0], "with": ["build.Part"]})),
            ("machine.bounds", json!({"entity": b[1]})),
        ] {
            call(app, m, p);
            assert_eq!(app.state_hash_hex(), before, "{m} wrote something");
        }
        for (m, p) in calls(&b) {
            call(app, m, p);
        }
        assert_ne!(app.state_hash_hex(), before, "{name}: wrote nothing");
        let image = app.snapshot().unwrap();
        let run = |app: &mut App| {
            said.borrow_mut().clear();
            let h: Vec<String> = (0..40)
                .map(|_| {
                    step(app, 1);
                    assert_eq!(app.last_panic, None);
                    app.state_hash_hex()
                })
                .collect();
            let vars: Vec<Value> = app.world.store::<gv_script::Script>().iter().map(|(_, s)| json!(s.vars.0)).collect();
            (h, heard(&said), vars)
        };
        let first = run(app);
        app.restore(&image).unwrap();
        let again = run(app);
        assert_eq!(first, again, "{name}: after a restore");
        eprintln!("MACHINE principle 5, {name}: {} heard by roots, scripts {:?}", first.1.len(), first.2);
    }
}

// ------------------------------------------------------------------------------------ the API

/// What the methods answer and refuse: a refusal says what to do and changes nothing.
#[test]
fn the_methods_answer_and_refuse_as_they_say() {
    let mut e = space();
    let app = &mut e.app;
    let (a, wa) = row(app, 3, [0.0, 0.2], 1);
    let (b, _) = row(app, 2, [0.0, 0.4], 2);
    let (c, _) = row(app, 2, [0.0, 0.6], 1);
    let lone = spawn(app, "block", [0.5, 0.6], 1);
    let ground = post_at(app, [0.5, 0.0]);
    step(app, 1);
    // Unrooted: the bound set, no root.
    let i = call(app, "machine.info", json!({"entity": wa[0]}));
    assert_eq!(
        (i["root"].clone(), ents(&i["bodies"]), ents(&i["connectors"]), u(&i["bound"])),
        (Value::Null, a.clone(), wa.clone(), 3),
        "{i}"
    );
    // Rooting: refusals first.
    refused(app, "machine.root", json!({"entity": a[0], "pivot": b[0]}), codes::INVALID_PARAMS);
    refused(app, "machine.root", json!({"entity": a[0], "local": [0.0, 0.0], "at": [0.0, 0.2]}), codes::INVALID_PARAMS);
    refused(app, "machine.root", json!({"entity": a[0], "at": [99.0, 0.2]}), codes::INVALID_PARAMS);
    refused(app, "machine.root", json!({"entity": a[0], "local": [30.0, 0.0]}), codes::INVALID_PARAMS);
    refused(app, "machine.root", json!({"entity": a[0], "name": "x".repeat(65)}), codes::INVALID_PARAMS);
    refused(app, "machine.root", json!({"entity": ground}), codes::BAD_STATE);
    refused(app, "machine.root", json!({"entity": "999v0"}), codes::NOT_FOUND);
    let r = call(app, "machine.root", json!({"entity": a[1], "name": "crane", "kind": "crane", "pivot": a[2], "at": [2.0 * W, 0.21]}));
    let ra = ent(&r["root"]);
    assert_eq!((r["pivot"]["body"].clone(), u(&r["bodies"])), (json!(a[2]), 3), "{r}");
    assert!(dist([f(&r["pivot"]["at"][0]), f(&r["pivot"]["at"][1])], [2.0 * W, 0.21]) < 1e-6, "{r}");
    assert!(dist(pos(app, ra), [2.0 * W, 0.21]) < 1e-6, "the root is at the pivot at once");
    let err = refused(app, "machine.root", json!({"entity": a[0]}), codes::BAD_STATE);
    assert!(err.message.contains("already"), "{err:?}");
    // Naming, pivots and scripts root a machine that has none.
    let n = call(app, "machine.name", json!({"entity": b[0], "name": "battery"}));
    let rb = ent(&n["root"]);
    assert_eq!((n["rooted"].clone(), n["name"].clone(), n["kind"].clone()), (json!(true), json!("battery"), Value::Null), "{n}");
    assert_eq!(call(app, "machine.name", json!({"entity": b[1], "kind": "cell"}))["rooted"], false);
    refused(app, "machine.name", json!({"entity": b[1]}), codes::INVALID_PARAMS);
    let n = call(app, "machine.name", json!({"entity": b[1], "name": ""}));
    assert_eq!((n["name"].clone(), n["kind"].clone()), (Value::Null, json!("cell")));
    refused(app, "machine.pivot", json!({"entity": a[0], "body": b[0]}), codes::INVALID_PARAMS);
    let p = call(app, "machine.pivot", json!({"entity": a[0], "local": [0.0, 0.001]}));
    assert_eq!(
        (ent(&p["root"]), p["rooted"].clone(), p["pivot"]["body"].clone()),
        (ra, json!(false), json!(a[0])),
        "the entity is the body: {p}"
    );
    refused(app, "machine.script", json!({"entity": c[0], "src": "nowhere"}), codes::INVALID_PARAMS);
    refused(app, "machine.script", json!({"entity": c[0], "src": "core:/scripts/machine_impacts.lua", "vars": [1]}), codes::INVALID_PARAMS);
    let sc = call(
        app,
        "machine.script",
        json!({"entity": c[1], "src": "core:/scripts/machine_impacts.lua", "name": "counter", "listen": ["impact"]}),
    );
    let (rc, s) = (ent(&sc["root"]), ent(&sc["script"]));
    assert_eq!(
        (sc["rooted"].clone(), sc["listen"].clone(), sc["name"].clone()),
        (json!(true), json!(["impact"]), json!("counter")),
        "{sc}"
    );
    // Bound to a rooted machine since the last tick: it joins it at the next.
    let x = spawn(app, "block", [3.0 * W, 0.2], 1);
    weld(app, a[2], x);
    let err = refused(app, "machine.name", json!({"entity": x, "name": "x"}), codes::BAD_STATE);
    assert!(err.message.contains("joins it at the next"), "{err:?}");
    step(app, 1);
    assert_eq!(member(app, x), Some(ra));
    // Reads.
    let i = call(app, "machine.info", json!({"entity": s}));
    assert_eq!(
        (ent(&i["root"]), ents(&i["bodies"]), ents(&i["scripts"]), i["listen"].clone()),
        (rc, c.clone(), vec![s], json!(["impact"])),
        "{i}"
    );
    let l = call(app, "machine.list", json!({}));
    let roots: Vec<Value> = l["machines"].as_array().unwrap().iter().map(|m| m["root"].clone()).collect();
    assert_eq!(
        roots,
        vec![json!(ra), json!(rb), json!(rc)],
        "three rooted, no unrooted pair (the lone block is no machine of its own): {l}"
    );
    assert_eq!(u(&call(app, "machine.list", json!({"rooted": false}))["count"]), 0);
    assert_eq!(ent(&call(app, "machine.list", json!({"name": "crane"}))["machines"][0]["root"]), ra);
    let y = spawn(app, "block", [0.5 + W, 0.6], 1);
    weld(app, lone, y);
    let l = call(app, "machine.list", json!({"rooted": false}));
    assert_eq!((u(&l["count"]), ent(&l["machines"][0]["body"]), u(&l["machines"][0]["bodies"])), (1, lone, 2), "{l}");
    let l = call(app, "machine.list", json!({"limit": 2}));
    assert_eq!((u(&l["count"]), l["truncated"].clone(), l["machines"].as_array().unwrap().len()), (4, json!(true), 2), "{l}");
    refused(app, "machine.list", json!({"limit": 0}), codes::INVALID_PARAMS);
    call(app, "entity.set", json!({"entity": c[0], "components": {"core.Name": "button"}}));
    let m = call(app, "machine.members", json!({"entity": c[1]}));
    assert_eq!(u(&m["count"]), 3, "two bodies and the script: {m}");
    let m = call(app, "machine.members", json!({"entity": c[1], "name": "button"}));
    assert_eq!(
        (u(&m["count"]), m["members"][0]["entity"].clone(), m["members"][0]["kind"].clone()),
        (1, json!(c[0]), json!("block")),
        "{m}"
    );
    let m = call(app, "machine.members", json!({"entity": c[1], "with": ["script.Script"]}));
    assert_eq!(
        (u(&m["count"]), m["members"][0]["script"].clone(), m["members"][0]["body"].clone()),
        (1, json!("core:/scripts/machine_impacts.lua"), json!(false)),
        "{m}"
    );
    let err = refused(app, "machine.members", json!({"entity": c[1], "with": ["script.Scrip"]}), codes::INVALID_PARAMS);
    assert!(err.data["similar"].to_string().contains("script.Script"), "{err:?}");
    let bb = call(app, "machine.bounds", json!({"entity": a[0]}));
    let (lo, hi) = ([f(&bb["min"][0]), f(&bb["min"][1])], [f(&bb["max"][0]), f(&bb["max"][1])]);
    assert!((lo[0] - (-0.012)).abs() < 0.002 && (hi[0] - (3.0 * W + 0.012)).abs() < 0.002, "{bb}");
    assert!((lo[1] - (0.2 - 0.012)).abs() < 0.002 && (hi[1] - (0.2 + 0.012)).abs() < 0.002, "{bb}");
    assert_eq!((u(&bb["bodies"]), bb["layers"].clone(), bb["without"].clone()), (4, json!([1, 1]), json!([])), "{bb}");
    refused(app, "machine.info", json!({"entity": ground}), codes::BAD_STATE);
    // A script entity whose machine is gone: refused until the tick takes it away.
    let gone = spawn_with(app, json!({"machine.Member": {"machine": ground}}));
    refused(app, "machine.info", json!({"entity": gone}), codes::BAD_STATE);
}

/// The relay: whatever is sent to a member, a connector of the machine or its root is heard by
/// every script entity of the machine, with `member`; `member_added` keeps the member it
/// names. A machine's scripts hear nothing of a loose body, and no relay without a root.
#[test]
fn the_scripts_of_a_machine_hear_what_its_members_hear() {
    let pkg = scripts("relay");
    let mut e = space_over(&[&pkg]);
    let app = &mut e.app;
    let (b, w) = row(app, 2, [0.0, 0.2], 1);
    let loose = spawn(app, "block", [2.0 * W, 0.2], 1);
    let (r, s1) = add_script(app, b[0], "mtest:/scripts/listener.lua", json!({}), json!([]));
    let (_, s2) = add_script(app, b[0], "mtest:/scripts/listener.lua", json!({}), json!([]));
    step(app, 1);
    for (to, member) in [(b[1], b[1]), (w[0], w[0]), (r, r)] {
        call(app, "script.signal", json!({"entity": to, "name": "ping", "data": {}}));
        for s in [s1, s2] {
            assert_eq!(vars(app, s)["member"], json!(member), "sent to {to}");
        }
    }
    call(app, "script.signal", json!({"entity": loose, "name": "pong", "data": {}}));
    assert_eq!(vars(app, s1)["last"], "ping", "a loose body is no member");
    // A body joins: the scripts hear member_added with the member, not the root.
    weld(app, b[1], loose);
    step(app, 1);
    let v = vars(app, s1);
    assert_eq!((v["last"].clone(), v["member"].clone()), (json!("member_added"), json!(loose)), "{v}");
    // One script signals another through the root.
    call(app, "script.signal", json!({"entity": s1, "name": "hello", "data": {}}));
    assert_eq!((vars(app, s2)["last"].clone(), vars(app, s2)["member"].clone()), (json!("hello"), json!(s1)));
}

// ------------------------------------------------------------------------------------ the example scripts

fn flags(app: &App, e: Entity) -> (bool, Vec<Listen>) {
    let c = app.world.get_cloned::<Collider>(e).unwrap();
    (c.impact_signal, app.world.get::<Member>(e).map(|m| m.turned_on.clone()).unwrap_or_default())
}

/// core:/scripts/machine_impacts.lua counts the hits any part of its machine takes, by the
/// part's role. `listen: ["impact"]` turns the members' impact signals on, and off again when
/// the machine stops asking or a member leaves.
#[test]
fn the_impact_counter_counts_the_hits_of_any_member() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -0.5, 0.5, 0.0);
    let (b, w) = row(app, 3, [0.0, 0.1], 1);
    call(app, "entity.set", json!({"entity": b[1], "components": {"core.Name": "tail"}}));
    assert!(!flags(app, b[0]).0, "parts send no impact unless asked");
    // One that sent impacts before it was a member: the machine did not turn it on.
    call(app, "entity.patch", json!({"entity": b[2], "component": "physics.Collider", "pointer": "/impact_signal", "value": true}));
    let (r, s) = add_script(app, b[0], "core:/scripts/machine_impacts.lua", json!({}), json!(["impact"]));
    step(app, 1);
    let on = (true, vec![Listen::Impact]);
    assert_eq!([flags(app, b[0]), flags(app, b[1]), flags(app, b[2])], [on.clone(), on.clone(), (true, vec![])]);
    for _ in 0..240 {
        step(app, 1);
        if vars(app, s)["impacts"].as_u64().unwrap_or(0) >= 1 {
            break;
        }
    }
    let v = vars(app, s);
    assert!(u(&v["impacts"]) >= 1 && f(&v["hardest"]) > 0.0, "it landed: {v}");
    assert!(v["last"] == "block" || v["last"] == "tail", "the role of the part hit: {v}");
    eprintln!("MACHINE impacts after the landing: {v}");
    // The machine stops asking: what it turned on goes off, the other stays on.
    call(app, "entity.patch", json!({"entity": r, "component": "machine.Machine", "pointer": "/listen", "value": []}));
    step(app, 1);
    assert_eq!([flags(app, b[0]), flags(app, b[1]), flags(app, b[2])], [(false, vec![]), (false, vec![]), (true, vec![])]);
    // Asking again, then a member leaves: the one that left goes quiet.
    call(app, "entity.patch", json!({"entity": r, "component": "machine.Machine", "pointer": "/listen", "value": ["impact"]}));
    step(app, 1);
    call(app, "joint.break", json!({"joint": w[0]}));
    step(app, 1);
    assert_eq!((member(app, b[1]), member(app, b[2])), (None, None), "the half without the pivot left");
    assert_eq!([flags(app, b[0]), flags(app, b[1]), flags(app, b[2])], [on, (false, vec![]), (true, vec![])]);
    a_second_pass_changes_nothing(app);
}

/// core:/scripts/machine_toggle.lua: a switch flipped by what its machine's "button" hears,
/// shown on its "lamp"; it finds both by role. A signal to another member flips nothing; a
/// real touch flips it too (contact_begin, on for parts already).
#[test]
fn the_toggle_flips_on_what_its_button_hears_and_shows_it_on_the_lamp() {
    let pkg = scripts("toggle");
    let mut e = engine_over(Rig::Workshop, &[&pkg]);
    let app = &mut e.app;
    floor(app, -0.5, 0.5, 0.0);
    let (b, _) = row(app, 3, [0.0, 0.0125], 1);
    call(app, "entity.set", json!({"entity": b[1], "components": {"core.Name": "button"}}));
    call(app, "entity.set", json!({"entity": b[2], "components": {"core.Name": "lamp"}}));
    let vars0 = json!({"from": "button", "signal": "pressed", "lamp": "lamp"});
    let (r, t) = add_script(app, b[0], "core:/scripts/machine_toggle.lua", vars0, json!([]));
    let (_, ear) = add_script(app, b[0], "mtest:/scripts/listener.lua", json!({}), json!([]));
    step(app, 30);
    let tint = |app: &mut App| -> Vec<f32> { component(app, b[2], "render.Visual")["tint"].as_array().unwrap().iter().map(f).collect() };
    assert_eq!(tint(app), [0.2f32, 0.2, 0.1, 1.0], "off");
    call(app, "script.signal", json!({"entity": b[2], "name": "pressed", "data": {}}));
    assert_eq!(vars(app, t)["flips"], 0, "the lamp is no button");
    call(app, "script.signal", json!({"entity": b[1], "name": "pressed", "data": {}}));
    let v = vars(app, t);
    assert_eq!((v["on"].clone(), v["flips"].clone()), (json!(true), json!(1)), "{v}");
    assert_eq!(tint(app), [1.0f32, 1.0, 0.5, 1.0], "on");
    assert_eq!((vars(app, ear)["last"].clone(), vars(app, ear)["member"].clone()), (json!("toggled"), json!(r)), "every script hears it");
    // A real touch: something dropped on the button.
    call(app, "entity.patch", json!({"entity": t, "component": "script.Script", "pointer": "/vars/signal", "value": "contact_begin"}));
    spawn(app, "block", [W, 0.08], 1);
    step(app, 120);
    let v = vars(app, t);
    assert!(u(&v["flips"]) >= 2, "the dropped block flipped it: {v}");
    assert_eq!(v["on"], json!(u(&v["flips"]) % 2 == 1), "{v}");
    eprintln!("MACHINE toggle after the drop: {v}");
}

// ------------------------------------------------------------------------------------ at rest, and costs

/// A machine of [`hundred`]: its root (when it has one) and its blocks.
type Rooted = (Option<Entity>, Vec<Entity>);

/// 100 machines of 10 welded blocks each (a root on each when `rooted`), in rows, without
/// gravity: (root, blocks).
fn hundred(app: &mut App, rooted: bool) -> Vec<Rooted> {
    (0..100)
        .map(|k| {
            let at = [-4.5 + 0.35 * (k % 25) as f32, 0.1 + 0.1 * (k / 25) as f32];
            let (b, _) = row(app, 10, at, 1);
            let r = rooted.then(|| root_of(app, b[0]));
            (r, b)
        })
        .collect()
}

/// 1 024 blocks welded in one chain, in rows that turn back (tests/joint_sets.rs), without
/// gravity.
fn chain_1024(app: &mut App) -> Vec<Entity> {
    const ROW: usize = 250;
    let at = |i: usize| -> [f32; 2] {
        let (row, col) = (i / ROW, i % ROW);
        let col = if row % 2 == 0 { col } else { ROW - 1 - col };
        [-7.5 + W * col as f32, 0.5 + W * row as f32]
    };
    let blocks: Vec<Entity> = (0..build::MAX_PARTS).map(|i| spawn(app, "block", at(i), 1)).collect();
    for i in 1..blocks.len() {
        let (p, q) = (at(i - 1), at(i));
        make(app, json!({"kind": "weld", "a": blocks[i - 1], "b": blocks[i], "at": [(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5]}));
    }
    blocks
}

fn versions(app: &App) -> [u64; 8] {
    let w = &app.world;
    [
        w.store_version::<Machine>(),
        w.store_version::<Member>(),
        w.store_version::<Fastener>(),
        w.store_version::<Joint>(),
        w.store_version::<Anchor>(),
        w.store_version::<gravivarg::connect::Cable>(),
        w.store_version::<RigidBody>(),
        w.store_version::<Collider>(),
    ]
}

fn root_poses(app: &App) -> Vec<(Entity, [u32; 3])> {
    let mut v: Vec<(Entity, [u32; 3])> = app
        .world
        .store::<Machine>()
        .entities()
        .iter()
        .map(|r| {
            let t = tf(app, *r);
            (*r, [t.pos[0].to_bits(), t.pos[1].to_bits(), t.rot.to_bits()])
        })
        .collect();
    v.sort();
    v
}

/// A world at rest writes nothing and runs no pass: 100 machines of 10 blocks (with a script
/// each on ten of them), and a machine of 1 024 blocks, asleep for 600 ticks leave every store
/// the track reads, the roots' poses and the pass count as they were.
#[test]
fn machines_at_rest_write_nothing_and_run_no_pass() {
    let pkg = scripts("rest");
    for big in [false, true] {
        let mut e = space_over(&[&pkg]);
        let app = &mut e.app;
        let bodies: Vec<Entity> = if big {
            let chain = chain_1024(app);
            root_of(app, chain[0]);
            chain
        } else {
            let m = hundred(app, true);
            for (_, b) in m.iter().take(10) {
                add_script(app, b[0], "mtest:/scripts/listener.lua", json!({}), json!(["impact"]));
            }
            m.into_iter().flat_map(|(_, b)| b).collect()
        };
        step(app, 400);
        let asleep = bodies.iter().filter(|b| sleeping(app, **b)).count();
        assert_eq!(asleep, bodies.len(), "everything asleep");
        let before = (versions(app), machine::passes(app), root_poses(app));
        step(app, 600);
        assert_eq!((versions(app), machine::passes(app), root_poses(app)), before, "600 ticks at rest");
        eprintln!(
            "MACHINE at rest: {} roots, {} members, 600 ticks: no store written, no pass ({} passes before)",
            before.2.len(),
            bodies.len(),
            before.1
        );
    }
}

/// The costs of `frames` frames of the running game, ms, by the engine's per-system clock
/// (tests/perf.rs): the mean of each system named, the mean and the largest of their sum in a
/// frame, and the mean of the whole tick; `between` runs before each frame. Means, not
/// medians: a world whose welds break in one tick and are made in the next runs its passes in
/// two systems by turns, and a median would see neither.
fn cost(e: &mut Engine, frames: usize, names: &[&str], between: &mut dyn FnMut(&mut App)) -> Cost {
    let mut own = vec![0.0; names.len()];
    let (mut sum, mut most, mut tick) = (0.0, 0.0f64, 0.0);
    for _ in 0..frames {
        between(&mut e.app);
        assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        let mut frame = 0.0;
        for (i, n) in names.iter().enumerate() {
            let ms = e.app.perf.systems.get(*n).map_or(0.0, |p| p.last_ms);
            own[i] += ms;
            frame += ms;
        }
        sum += frame;
        most = most.max(frame);
        tick += e.app.perf.systems.values().map(|p| p.last_ms).sum::<f64>();
    }
    let n = frames as f64;
    Cost { own: own.into_iter().map(|x| x / n).collect(), sum: sum / n, most, tick: tick / n }
}

#[derive(Clone, Debug)]
struct Cost {
    own: Vec<f64>,
    sum: f64,
    most: f64,
    tick: f64,
}

/// What machines cost a tick (the test profile, the per-system clock): `machine.track` (532),
/// `machine.follow` (540), and the two systems a pass also runs in, from `build::tidy`:
/// `build.prepare` (180: what was made between ticks) and `joint.stress` (530: what broke),
/// and `script.signals` (900), which delivers what the roots hear and asks the relay. With no
/// machine; 100 machines of 10 blocks at rest; the same 100 whose middle welds break and are
/// made again by turns, every tick (500 bodies leave or join in every tick); one machine of
/// 1 024 blocks at rest, and with its middle weld broken and made again (512 leave or join).
/// What the passes add is the changing world less the same world changing as much without a
/// root. The numbers are printed (docs/systems/machine.md has them); the bounds asserted are
/// about ten times the largest measured, natively and in wasm.
#[test]
fn what_machines_cost_a_tick() {
    const SYSTEMS: [&str; 5] = ["machine.track", "machine.follow", "build.prepare", "joint.stress", "script.signals"];
    let mut lines = Vec::new();
    let mut got: BTreeMap<&str, Cost> = BTreeMap::new();
    for scenario in
        ["no machine", "100 at rest", "100 changing, no root", "100 changing", "1024 at rest", "1024 changing, no root", "1024 changing"]
    {
        let mut e = space();
        let app = &mut e.app;
        let rooted = scenario != "no machine" && !scenario.ends_with("no root");
        let (groups, chain): (Vec<Rooted>, Vec<Entity>) = if scenario.starts_with("1024") {
            let c = chain_1024(app);
            if rooted {
                root_of(app, c[0]);
            }
            (Vec::new(), c)
        } else {
            (hundred(app, rooted), Vec::new())
        };
        step(app, 400);
        call(app, "sim.resume", json!({}));
        let passes = machine::passes(app);
        let t0 = app.world.tick;
        let changing = scenario.contains("changing");
        let mut between = |app: &mut App| {
            if !changing {
                return;
            }
            let pairs: Vec<(Entity, Entity)> =
                if chain.is_empty() { groups.iter().map(|(_, b)| (b[4], b[5])).collect() } else { vec![(chain[511], chain[512])] };
            for (a, b) in pairs {
                match weld_between(app, a, b) {
                    Some(j) => {
                        call(app, "joint.break", json!({"joint": j}));
                    }
                    None => {
                        let (pa, pb) = (pos(app, a), pos(app, b));
                        call(
                            app,
                            "joint.make",
                            json!({"kind": "weld", "a": a, "b": b, "at": [(pa[0] + pb[0]) * 0.5, (pa[1] + pb[1]) * 0.5]}),
                        );
                    }
                }
            }
        };
        // The lowest of three runs of 60 frames (the machine is shared).
        let best = (0..3).map(|_| cost(&mut e, 60, &SYSTEMS, &mut between)).min_by(|a, b| a.sum.total_cmp(&b.sum)).unwrap();
        let app = &mut e.app;
        let ticks = app.world.tick - t0;
        let ran = machine::passes(app) - passes;
        let o = &best.own;
        lines.push(format!(
            "{scenario}: track {:.4}, follow {:.4}, prepare {:.4}, stress {:.4}, signals {:.4} ms; the five {:.4} ms a tick (at most {:.3}) of a tick of {:.3} ms; {ran} passes in {ticks} ticks",
            o[0], o[1], o[2], o[3], o[4], best.sum, best.most, best.tick
        ));
        if changing && rooted {
            assert!(ran >= ticks, "{scenario}: a pass every tick at least ({ran} in {ticks})");
        } else {
            assert_eq!(ran, 0, "{scenario}: no pass");
        }
        got.insert(scenario, best);
    }
    eprintln!("COST machines: {}", lines.join("; "));
    let g = |k: &str| got[k].clone();
    let (none, rest, big_rest) = (g("no machine"), g("100 at rest"), g("1024 at rest"));
    let pass = g("100 changing").sum - g("100 changing, no root").sum;
    let big_pass = g("1024 changing").sum - g("1024 changing, no root").sum;
    eprintln!("COST machine passes: 100 machines changing {pass:.4} ms a tick, 1024 blocks changing {big_pass:.4} ms a tick");
    // Without machines and at rest the track finds out in a look at eight versions; at rest the
    // follow looks at each root.
    assert!(none.own[0] < BOUND_LOOK && none.own[1] < BOUND_LOOK, "no machine: {none:?}");
    assert!(rest.own[0] < BOUND_LOOK && big_rest.own[0] < BOUND_LOOK && big_rest.own[1] < BOUND_LOOK, "at rest: {rest:?} {big_rest:?}");
    assert!(rest.own[1] < BOUND_FOLLOW_100, "100 roots at rest: {rest:?}");
    assert!(pass < BOUND_PASS_100 && big_pass < BOUND_PASS_1024, "the passes: {pass} {big_pass}");
}

/// The bounds of `what_machines_cost_a_tick`, ms (about ten times the largest measured,
/// natively and in wasm; docs/systems/machine.md, "Cost").
const BOUND_LOOK: f64 = 0.03;
const BOUND_FOLLOW_100: f64 = 0.15;
const BOUND_PASS_100: f64 = 35.0;
const BOUND_PASS_1024: f64 = 30.0;

/// The member index (runtime) answers from every store it reads: a script entity made a
/// connector by data between ticks is no script of its machine from then on, whatever was
/// asked before (an index keyed on fewer stores answered from what it had built).
#[test]
fn the_member_index_follows_every_store_it_reads() {
    let mut e = space();
    let app = &mut e.app;
    let (b, _) = row(app, 2, [0.0, 0.2], 1);
    let r = root_of(app, b[0]);
    let s = spawn_with(app, json!({"machine.Member": {"machine": r}}));
    step(app, 1);
    assert_eq!(machine::members(&app.world, r), (b.clone(), vec![s]));
    app.world.insert(s, Fastener { kind: FastenerKind::Weld });
    assert_eq!(machine::members(&app.world, r), (b.clone(), vec![]), "a connector is no member");
    let m = call(app, "machine.members", json!({"entity": b[0]}));
    assert_eq!(u(&m["count"]), 2, "{m}");
}

/// The state hash of a machine's run with gravity: a row of five blocks rooted with the impact
/// counter falls on the floor, a block is welded on and a weld breaks on the way; the same
/// natively and in wasm (pinned).
const MACHINE_RUN_HASH: &str = "5046412d23a47760";

#[test]
fn a_machine_run_hashes_the_same_natively_and_in_wasm() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -0.5, 0.5, 0.0);
    let (b, w) = row(app, 5, [0.0, 0.1], 1);
    call(
        app,
        "machine.script",
        json!({"entity": b[2], "src": "core:/scripts/machine_impacts.lua", "listen": ["impact"], "name": "counter"}),
    );
    call(app, "machine.pivot", json!({"entity": b[0], "body": b[2], "local": [0.0, 0.005]}));
    let x = spawn(app, "block", [5.0 * W, 0.1], 1);
    step(app, 10);
    weld(app, b[4], x);
    step(app, 10);
    call(app, "joint.break", json!({"joint": w[1]}));
    step(app, 100);
    let r = root_of_member_or_panic(app, b[2]);
    let s = machine::members(&app.world, r).1;
    let v = vars(app, s[0]);
    let hash = app.state_hash_hex();
    eprintln!("MACHINE run hash {hash}: counter {v}, members {:?}", machine::members(&app.world, r).0);
    assert_eq!(machine::members(&app.world, r).0, vec![b[2], b[3], b[4], x], "the half with the pivot");
    assert!(u(&v["impacts"]) >= 1, "{v}");
    assert_eq!(hash, MACHINE_RUN_HASH);
}

fn root_of_member_or_panic(app: &App, e: Entity) -> Entity {
    machine::root_of_member(&app.world, e).unwrap_or_else(|| panic!("{e} is no member"))
}

/// A weld of a machine that bends writes its joint every tick it bends (bend.rs), and a hand's
/// grip and a motor write joints too: none of that changes what is bound to what, so no pass
/// runs (the track keys on the fasteners' bodies, not on the joint store's version).
#[test]
fn a_bending_weld_runs_no_pass() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let bench = post_at(app, [-W, 0.3]);
    let (b, w) = row(app, 3, [0.0, 0.3], 1);
    weld(app, bench, b[0]);
    root_of(app, b[0]);
    call(app, "joint.set", json!({"joint": w[0], "stress": {"yield_torque": 1e-5, "bend_rate": 0.5, "max_bend": 1.2}}));
    step(app, 2);
    let (passes, joints) = (machine::passes(app), app.world.store_version::<Joint>());
    let mut bent = 0;
    for _ in 0..60 {
        step(app, 1);
        bent += usize::from(call(app, "joint.info", json!({"joint": w[0]}))["stress"]["bending"] == true);
    }
    assert!(bent > 30 && app.world.store_version::<Joint>() != joints, "it bent in {bent} ticks");
    let i = call(app, "joint.info", json!({"joint": w[0]}));
    eprintln!("MACHINE bending: {bent} ticks of 60, bent {}, {} passes", i["stress"]["bent"], machine::passes(app) - passes);
    assert_eq!(machine::passes(app), passes, "no pass while it bends");
    assert!(b.iter().all(|x| member(app, *x).is_some()));
}
