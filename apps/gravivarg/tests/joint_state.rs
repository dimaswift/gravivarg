//! Connectors, `joint.Stress` and bending as state (ADR 0009 stage 4, its review): a long
//! session the same with and without frames, sound and effects and after a restore at every
//! tick, every method between ticks, worlds at rest, old images, hostile parameters, data and
//! files, the connected set against an oracle, and what the stage costs. Natively and as wasm
//! under node (`cargo wtest -p gravivarg --test joint_state`); the golden tests pin digests that
//! are the same in both.
use gravivarg::build::{self, Anchor, BoardPoint, Fastener, FastenerKind, Lock, Rule};
use gravivarg::connect::{Cable, Tie};
use gravivarg::hand::{Grip, Hand};
use gravivarg::joint::{Bending, Stress};
use gv_core::{App, Entity, Transform2D, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::{Joint, JointKind, RigidBody};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

mod stress;
use stress::*;

// ------------------------------------------------------------------------------------ engines

/// A paused nogpu engine with an empty world, the rig's settings, saves in memory, the
/// packages of `roots` and the audio mode asked for (off | virtual).
fn engine_with(rig: Rig, roots: &[PathBuf], audio: &str) -> Engine {
    let roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    let args: Vec<String> = [
        "--mode=nogpu".to_string(),
        format!("--audio={audio}"),
        "--paused".into(),
        "--log=warn".into(),
        "--scene=none".into(),
        format!("--packages={}", roots.join(",")),
    ]
    .to_vec();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2 && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0);
    apply_rig(&mut e.app, rig);
    e
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::write(&dst, std::fs::read(&src).unwrap()).unwrap();
        }
    }
}

/// The game's packages with an empty effects table.
fn packages_without_effects(name: &str) -> PathBuf {
    let root = tmp(&format!("joint_state_{name}"));
    copy_dir(&packages(), &root);
    std::fs::write(root.join("core/tables/effects.json"), r#"{"effects": {}}"#).unwrap();
    root
}

fn steps(app: &mut App, n: u64) {
    step(app, n);
    assert_eq!(app.last_panic, None, "a system panicked");
}

fn digest(parts: &[String]) -> String {
    gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(parts.join("\n").as_bytes()))
}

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

// ------------------------------------------------------------------------------------ oracles

/// `build::group_of` as it was on aca0d77 (`git show aca0d77:apps/gravivarg/src/build.rs`).
fn old_group_of(world: &gv_core::World, root: Entity) -> Vec<Entity> {
    let links = build::fasteners(world);
    let mut group = BTreeSet::from([root]);
    let mut todo = vec![root];
    while let Some(e) = todo.pop() {
        for (_, _, a, b) in &links {
            let other = if *a == e {
                *b
            } else if *b == e {
                *a
            } else {
                continue;
            };
            if group.insert(other) {
                todo.push(other);
            }
        }
    }
    group.into_iter().collect()
}

fn is_dynamic(world: &gv_core::World, e: Entity) -> bool {
    world.get::<RigidBody>(e).is_some_and(|rb| rb.kind == gv_physics::BodyKind::Dynamic)
}

/// `editor::rigid_set` as it was on aca0d77 (`git show aca0d77:apps/gravivarg/src/editor.rs`).
fn old_rigid_set(world: &gv_core::World, root: Entity) -> Vec<Entity> {
    const MAX_SET: usize = 2048;
    let links = build::fasteners(world);
    let pins = build::anchors(world);
    let hands: Vec<(Entity, Entity)> = world.store::<Hand>().iter().filter_map(|(e, h)| h.grip.as_ref().map(|g| (e, g.target))).collect();
    let ropes: Vec<Vec<Entity>> =
        world.store::<Cable>().iter().map(|(_, c)| c.ties.iter().map(|t| t.body).filter(|b| is_dynamic(world, *b)).collect()).collect();
    let mut set = BTreeSet::new();
    let mut todo = vec![root];
    while let Some(e) = todo.pop() {
        if set.len() >= MAX_SET || !set.insert(e) {
            continue;
        }
        for (_, _, a, b) in &links {
            if *a == e {
                todo.push(*b);
            } else if *b == e {
                todo.push(*a);
            }
        }
        for (pe, a) in &pins {
            let locked = a.lock.as_ref().map(|l| l.part);
            if a.host == Some(e) || locked == Some(e) {
                todo.push(*pe);
            }
            if *pe == e {
                todo.extend(a.host);
                todo.extend(locked);
            }
        }
        todo.extend(hands.iter().filter(|(_, t)| *t == e).map(|(h, _)| *h));
        for r in ropes.iter().filter(|r| r.contains(&e)) {
            todo.extend(r.iter().copied());
        }
    }
    set.into_iter().collect()
}

/// The four rules as docs/systems/joint.md states them, written plainly (every connector
/// looked at for every member): (bodies, connectors), both sorted.
fn reference(world: &gv_core::World, root: Entity, rule: Rule) -> (Vec<Entity>, Vec<Entity>) {
    let joints = world.store::<Joint>();
    let fasteners: Vec<(Entity, Entity, Entity)> = world
        .store::<Fastener>()
        .iter()
        .filter(|(_, f)| rule != Rule::Bound || f.kind != FastenerKind::Dock)
        .filter_map(|(j, _)| joints.get(j).map(|x| (j, x.a, x.b)))
        .collect();
    let pins: Vec<(Entity, Option<Entity>, Option<Entity>)> =
        world.store::<Anchor>().iter().map(|(p, a)| (p, a.host, a.lock.map(|l| l.part))).collect();
    let ropes: Vec<(Entity, Vec<Entity>)> = world
        .store::<Cable>()
        .iter()
        .map(|(c, cable)| {
            let mut t: Vec<Entity> = cable.ties.iter().map(|t| t.body).filter(|b| is_dynamic(world, *b)).collect();
            t.sort();
            t.dedup();
            (c, t)
        })
        .collect();
    let grips: Vec<(Entity, Entity)> = world.store::<Hand>().iter().filter_map(|(h, x)| x.grip.map(|g| (h, g.target))).collect();
    let connector = |e: Entity| world.has::<Anchor>(e) || world.has::<Fastener>(e) || world.has::<Cable>(e);
    let (mut bodies, mut conns, mut seen) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut todo = vec![root];
    let alive = |e: Entity| world.is_alive(e);
    while let Some(e) = todo.pop() {
        if !seen.insert(e) {
            continue;
        }
        if connector(e) {
            if e == root {
                conns.insert(e);
            }
        } else {
            // `bound` does not go through the ground (a body that cannot move): it is no
            // member, and the set asked of it is that body alone.
            if rule == Rule::Bound && !is_dynamic(world, e) {
                if e == root {
                    bodies.insert(e);
                }
                continue;
            }
            bodies.insert(e);
        }
        let mut next: Vec<Entity> = Vec::new();
        for (j, a, b) in &fasteners {
            if (*a == e || *b == e || (*j == e && e == root)) && alive(*a) && alive(*b) {
                conns.insert(*j);
                next.extend([*a, *b]);
            }
        }
        match rule {
            Rule::Fastened => {}
            Rule::Carried => {
                for (p, host, part) in &pins {
                    if *host == Some(e) || (*p == e && e == root) {
                        conns.insert(*p);
                        next.extend(*part);
                    }
                }
            }
            Rule::Bound | Rule::Tied => {
                for (p, host, part) in &pins {
                    if *host == Some(e) || *part == Some(e) || (*p == e && e == root) {
                        conns.insert(*p);
                        next.extend(*host);
                        next.extend(*part);
                    }
                }
            }
        }
        if rule == Rule::Tied {
            for (c, tied) in &ropes {
                if tied.contains(&e) || (*c == e && e == root) {
                    conns.insert(*c);
                    next.extend(tied.iter().copied());
                }
            }
            for (h, target) in &grips {
                if *target == e {
                    next.push(*h);
                }
            }
        }
        todo.extend(next.into_iter().filter(|n| *n != e && alive(*n) && !seen.contains(n)));
    }
    // `carried` takes the hosts of its pins that hang on nothing else (that can move, no
    // fastener between two live bodies, on no pin, their pins hold members or nothing), when
    // the set is more than the root alone.
    if rule == Rule::Carried && bodies.len() >= 2 {
        let members = bodies.clone();
        let mut hosts: Vec<Entity> = pins
            .iter()
            .filter(|(_, _, part)| part.is_some_and(|x| members.contains(&x)))
            .filter_map(|(_, host, _)| *host)
            .filter(|h| !members.contains(h) && alive(*h))
            .collect();
        hosts.sort();
        hosts.dedup();
        for h in hosts {
            let fastened = fasteners.iter().any(|(_, a, b)| (*a == h || *b == h) && alive(*a) && alive(*b));
            let on_a_pin = pins.iter().any(|(_, _, part)| *part == Some(h));
            let holds_others = pins.iter().any(|(_, host, part)| *host == Some(h) && part.is_some_and(|x| !members.contains(&x)));
            if is_dynamic(world, h) && !fastened && !on_a_pin && !holds_others {
                bodies.insert(h);
                conns.extend(pins.iter().filter(|(_, host, _)| *host == Some(h)).map(|(p, _, _)| *p));
            }
        }
    }
    (bodies.into_iter().collect(), conns.into_iter().collect())
}

// ------------------------------------------------------------------------------------ (4) connected_set

/// What one random assembly is made of.
struct Assembly {
    bodies: Vec<Entity>,
    connectors: Vec<Entity>,
    /// Entities that are only there to be pointed at (lock joints, grip joints).
    extra: Vec<Entity>,
}

const KINDS: [FastenerKind; 7] = FastenerKind::ALL;

fn raw_body(app: &mut App, dynamic: bool) -> Entity {
    let e = app.world.spawn();
    app.world.insert(e, Transform2D { pos: [0.0, 0.0], rot: 0.0 });
    let kind = if dynamic { "dynamic" } else { "fixed" };
    app.world.set_json(e, "physics.RigidBody", json!({"kind": kind})).unwrap();
    e
}

fn raw_fastener(app: &mut App, kind: FastenerKind, a: Entity, b: Entity) -> Entity {
    let j = app.world.spawn();
    app.world
        .insert(j, Joint { a, b, kind: JointKind::Fixed { anchor_a: [0.0; 2], anchor_b: [0.0; 2], angle: 0.0 }, contacts_enabled: false });
    app.world.insert(j, Fastener { kind });
    j
}

/// A random assembly of raw components (no physics): bodies (some fixed), fasteners of every
/// kind, pins hosted or on the board with a part or none, ropes, hands that grip. Hostile ones
/// add cycles through one body, bodies joined to themselves, a part on a pin hosted by itself,
/// dead entities in every reference and connectors whose joint was taken away.
fn assembly(app: &mut App, r: &mut Rng, hostile: bool) -> Assembly {
    let n = 2 + r.below(24) as usize;
    let mut bodies: Vec<Entity> = (0..n).map(|_| raw_body(app, !r.chance(15))).collect();
    let (mut connectors, mut extra) = (Vec::new(), Vec::new());
    let pick = |r: &mut Rng, of: &[Entity]| of[r.below(of.len() as u64) as usize];
    for _ in 0..r.below(2 * n as u64) {
        let (a, b) = (pick(r, &bodies), pick(r, &bodies));
        if a == b && !hostile {
            continue;
        }
        let kind = KINDS[r.below(7) as usize];
        connectors.push(raw_fastener(app, kind, a, b));
    }
    for _ in 0..r.below(n as u64 / 2 + 2) {
        let host = (!r.chance(25)).then(|| pick(r, &bodies));
        let mut part = r.chance(70).then(|| pick(r, &bodies));
        if part == host && !hostile {
            part = None;
        }
        let pin = app.world.spawn();
        let lock = part.map(|p| {
            let j = app.world.spawn();
            extra.push(j);
            Lock { part: p, joint: j, socket: [0.0, 0.0] }
        });
        app.world.insert(pin, Anchor { host, local: [0.0, 0.0], layer: 1, motor: None, lock });
        app.world.insert(pin, Transform2D::default());
        connectors.push(pin);
    }
    for _ in 0..r.below(4) {
        let ties: Vec<Tie> = (0..2 + r.below(3)).map(|_| Tie { body: pick(r, &bodies), local: [0.0, 0.0], board: false }).collect();
        let c = app.world.spawn();
        app.world.insert(c, Cable { ties, length: 0.1, drum: None, segments: Vec::new() });
        connectors.push(c);
    }
    for _ in 0..r.below(3) {
        let h = raw_body(app, true);
        let j = app.world.spawn();
        extra.push(j);
        let target = pick(r, &bodies);
        app.world.insert(h, Hand { grip: Some(Grip { target, joint: j, pin: None, mass: 0.01, inertia: 0.0 }), ..Default::default() });
        bodies.push(h);
    }
    if hostile {
        // A part on a pin hosted by itself, through a weld loop.
        let x = pick(r, &bodies);
        let y = pick(r, &bodies);
        connectors.push(raw_fastener(app, FastenerKind::Weld, x, y));
        connectors.push(raw_fastener(app, FastenerKind::Weld, y, x));
        let pin = app.world.spawn();
        let j = app.world.spawn();
        extra.push(j);
        app.world.insert(
            pin,
            Anchor { host: Some(x), local: [0.0, 0.0], layer: 1, motor: None, lock: Some(Lock { part: x, joint: j, socket: [0.0; 2] }) },
        );
        connectors.push(pin);
        // Two pins on one host.
        for _ in 0..2 {
            let pin = app.world.spawn();
            app.world.insert(pin, Anchor { host: Some(y), local: [0.0, 0.0], layer: 1, motor: None, lock: None });
            connectors.push(pin);
        }
        // A connector whose joint was taken away raw.
        if let Some(f) = connectors.iter().copied().find(|c| app.world.has::<Fastener>(*c)) {
            app.world.remove_by_name(f, "physics.Joint").unwrap();
        }
        // Dead entities in every reference: some bodies and some lock and grip joints go.
        for _ in 0..1 + r.below(3) {
            let d = pick(r, &bodies);
            app.world.despawn(d);
        }
        for _ in 0..r.below(2) {
            if !extra.is_empty() {
                let d = pick(r, &extra);
                app.world.despawn(d);
            }
        }
        bodies.retain(|b| app.world.is_alive(*b));
    }
    Assembly { bodies, connectors, extra }
}

fn clear(app: &mut App, a: &Assembly) {
    for e in a.bodies.iter().chain(&a.connectors).chain(&a.extra) {
        app.world.despawn(*e);
    }
}

/// 200 random assemblies: `connected_set` against the functions it replaced (on the
/// assemblies the API can make) and against the rules as written (on all of them, hostile ones
/// included), for every body and every connector as the root. Sorted, no member twice, never
/// a dead body, the same in two runs; the digest of every answer is pinned (native == wasm).
#[test]
fn golden_connected_set_against_the_old_functions_on_200_random_assemblies() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (mut answers, mut others) = (Vec::new(), Vec::new());
    let mut compared = [0usize; 4];
    for seed in 0..200u64 {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ (seed + 1));
        let hostile = seed % 4 == 3;
        let a = assembly(app, &mut r, hostile);
        let w = &app.world;
        let roots: Vec<Entity> = a.bodies.iter().chain(&a.connectors).copied().filter(|e| w.is_alive(*e)).collect();
        for root in roots {
            for rule in [Rule::Fastened, Rule::Carried, Rule::Bound, Rule::Tied] {
                let got = build::connected_set(w, root, rule);
                let again = build::connected_set(w, root, rule);
                assert_eq!(got, again, "seed {seed}: two runs");
                assert!(!got.cut, "seed {seed}");
                for list in [&got.bodies, &got.connectors] {
                    assert!(list.windows(2).all(|p| p[0] < p[1]), "seed {seed} {root} {rule:?}: sorted, once each: {list:?}");
                }
                assert!(got.bodies.iter().all(|b| w.is_alive(*b)), "seed {seed} {root} {rule:?}: a dead body in {:?}", got.bodies);
                assert_eq!(
                    (got.bodies.clone(), got.connectors.clone()),
                    reference(w, root, rule),
                    "seed {seed} hostile {hostile}: {root} by {rule:?}"
                );
                let answer = format!("{seed} {root} {rule:?} {:?} {:?}", got.bodies, got.connectors);
                if rule != Rule::Bound {
                    others.push(answer.clone());
                }
                answers.push(answer);
                compared[0] += 1;
            }
            let connector = w.has::<Fastener>(root) || w.has::<Cable>(root) || w.has::<Anchor>(root);
            if !hostile && !connector {
                let fastened = build::connected_set(w, root, Rule::Fastened);
                assert_eq!(fastened.bodies, old_group_of(w, root), "seed {seed}: fastened of {root} against group_of");
                let tied = build::connected_set(w, root, Rule::Tied);
                assert_eq!(tied.bodies_and_pins(w), old_rigid_set(w, root), "seed {seed}: tied of {root} against rigid_set");
                assert_eq!(gravivarg::editor::moving_set(w, root), (old_rigid_set(w, root), false), "seed {seed}: moving_set of {root}");
                compared[1] += 1;
            }
            if hostile {
                compared[2] += 1;
            }
        }
        compared[3] += a.connectors.len();
        clear(app, &a);
    }
    let d = digest(&answers);
    let o = digest(&others);
    eprintln!("STATE connected_set: the answers of fastened, carried and tied: digest {o}");
    eprintln!(
        "STATE connected_set: {} answers checked against the rules, {} roots against group_of and rigid_set, {} roots of hostile assemblies, {} connectors; digest {d}",
        compared[0], compared[1], compared[2], compared[3]
    );
    assert_eq!(o, OTHER_RULES_DIGEST, "fastened, carried and tied answer as before stage 5");
    assert_eq!(d, CONNECTED_DIGEST, "the answers natively and in wasm");
}

/// Changed on purpose in the stage 4 review fixes (was b8241f92111be541): the carried set takes
/// the host of a part's pin when that host hangs on nothing else (build::Rule::Carried).
/// Changed on purpose in stage 5, part B (was a15dfa38d9439e9f): the bound set does not go
/// through a body that cannot move (the ground). [`OTHER_RULES_DIGEST`] shows the other three
/// rules answer as before.
const CONNECTED_DIGEST: &str = "c5eef22607903357";
/// The answers of `fastened`, `carried` and `tied` alone: computed on 4b7640a, before `bound`
/// changed, and the same after.
const OTHER_RULES_DIGEST: &str = "23e91773ba3d22e4";

/// The ground is no part of a machine: two bodies welded to one fixed body (the bench) and one
/// on a pin the bench hosts are three machines by `bound`. Each lists the connector that holds
/// it to the ground, never the fixed body; asked of the fixed body, the set is the body alone.
/// The other rules still go through it (a move in stasis is refused for what is tied to the
/// bench).
#[test]
fn the_ground_joins_no_machines() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let bench = raw_body(app, false);
    let (x, y, z) = (raw_body(app, true), raw_body(app, true), raw_body(app, true));
    let wx = raw_fastener(app, FastenerKind::Weld, x, bench);
    let wy = raw_fastener(app, FastenerKind::Screw, bench, y);
    let pin = app.world.spawn();
    let lock = app.world.spawn();
    app.world.insert(
        pin,
        Anchor { host: Some(bench), local: [0.0, 0.0], layer: 1, motor: None, lock: Some(Lock { part: z, joint: lock, socket: [0.0; 2] }) },
    );
    let w = &app.world;
    let bound = |e: Entity| {
        let s = build::connected_set(w, e, Rule::Bound);
        (s.bodies, s.connectors)
    };
    assert_eq!(bound(x), (vec![x], vec![wx]));
    assert_eq!(bound(y), (vec![y], vec![wy]));
    assert_eq!(bound(z), (vec![z], vec![pin]));
    assert_eq!(bound(bench), (vec![bench], vec![]), "the ground alone");
    assert_eq!(bound(wx), (vec![x], vec![wx]), "from the weld: the body that can move");
    assert_eq!(bound(pin), (vec![z], vec![pin]));
    for e in [x, y, z, bench] {
        assert_eq!(bound(e), reference(w, e, Rule::Bound), "{e}");
    }
    let tied = build::connected_set(w, x, Rule::Tied);
    assert_eq!(tied.bodies, vec![bench, x, y, z], "tied goes through the bench");
    // The API says the same.
    let r = call(app, "joint.connected", json!({"entity": x, "rule": "bound"}));
    assert_eq!((r["bodies"].clone(), r["connectors"].clone()), (json!([x]), json!([wx])));
}

/// The cap: a chain of 2 100 welded bodies and a star of 2 100 around one hub answer cut,
/// never panic, and the same twice; `joint.connected` says so; a move refuses it whole.
#[test]
fn the_cap_is_reported_and_never_panics() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let chain: Vec<Entity> = (0..2100).map(|_| raw_body(app, true)).collect();
    for w in chain.windows(2) {
        raw_fastener(app, FastenerKind::Weld, w[0], w[1]);
    }
    let hub = raw_body(app, true);
    for _ in 0..2100 {
        let leaf = raw_body(app, true);
        raw_fastener(app, FastenerKind::Bolt, hub, leaf);
    }
    for (root, what) in [(chain[0], "chain"), (chain[1050], "chain middle"), (hub, "star")] {
        for rule in [Rule::Fastened, Rule::Carried, Rule::Bound, Rule::Tied] {
            let s = build::connected_set(&app.world, root, rule);
            assert!(s.cut && s.bodies.len() <= build::MAX_SET && s.connectors.len() <= build::MAX_SET, "{what} {rule:?}");
            assert_eq!(s, build::connected_set(&app.world, root, rule));
        }
        let r = call(app, "joint.connected", json!({"entity": root, "rule": "tied"}));
        assert_eq!(r["cut"], json!(true), "{what}");
        assert!(gravivarg::editor::moving_set(&app.world, root).1, "{what}");
    }
}

// ------------------------------------------------------------------------------------ the session

/// A script that, from inside its ticks (Tick 100), makes the calls its `vars.calls` list
/// (`{n, m, p, as?, use?}`: in its n-th tick, method m with params p; `as` keeps the connector
/// made under a name, `use` puts the one kept under that name in as `joint`). What fails is
/// kept in `vars.errors`.
const MAKER: &str = r#"
function on_tick(self, dt)
	local n = (self.vars.n or 0) + 1
	self.vars.n = n
	for _, c in ipairs(self.vars.calls) do
		if c.n == n then
			local p = c.p
			if c.use ~= nil then p.joint = self.vars.made[c.use] end
			local r, err = gv.try_call(c.m, p)
			if err ~= nil then
				self.vars.errors = (self.vars.errors or "") .. c.m .. ": " .. err.message .. "; "
			elseif c.as ~= nil then
				self.vars.made[c.as] = r.connector
			end
		end
	end
end
"#;

fn script_package(name: &str) -> PathBuf {
    let root = tmp(&format!("joint_state_scripts_{name}"));
    package(&root, "statetest", &[("scripts/maker.lua", MAKER.into())]);
    root
}

/// A post whose right face is at `x`, a rod_11 from `x` along +x on `layer`: (post, rod).
fn beam_at(app: &mut App, x: f32, y: f32, layer: i32) -> (Entity, Entity) {
    let p = post_at(app, [x - 0.0105, y]);
    let rod = spawn(app, "rod_11", [x + 0.0005 + HALF, y], layer);
    (p, rod)
}

fn rod_moment(app: &mut App, rig: Rig, rod: Entity) -> f32 {
    mass(app, rod) * rig.g() * HALF
}

type Action = Box<dyn Fn(&mut App)>;

/// Everything stage 4 lets one do, in one workshop: connectors of every kind made between
/// ticks (`joint.make`, a script eval) and inside them (a script's `on_tick`), loads that break
/// by force, by torque and by bending, `joint.break`, `joint.set`, a layer change, a delete, a
/// hand that pulls a part off a weld. Returns what is done between ticks, by tick.
fn session(app: &mut App, rig: Rig) -> Vec<(u64, Action)> {
    let g = rig.g();
    // Bends, then snaps when it has bent 0.5 rad (the short form of a weld).
    let (p1, r1) = beam_at(app, -0.6, 0.5, 1);
    make(app, json!({"kind": "weld", "a": p1, "b": r1, "at": [-0.6, 0.5], "strength": 0.3}));
    // Breaks by torque.
    let (p2, r2) = beam_at(app, -0.3, 0.5, 1);
    let m2 = rod_moment(app, rig, r2);
    make(app, json!({"kind": "weld", "a": p2, "b": r2, "at": [-0.3, 0.5], "stress": {"break_force": 1.0, "break_torque": 0.5 * m2}}));
    // A gauge broken by joint.break at tick 30.
    let (p3, r3) = beam_at(app, 0.0, 0.5, 1);
    let gauge = make(app, json!({"kind": "weld", "a": p3, "b": r3, "at": [0.0, 0.5], "stress": {}}));
    // Holds, until joint.set gives it a limit under its load at tick 45.
    let (p4, r4) = beam_at(app, 0.3, 0.5, 1);
    let m4 = rod_moment(app, rig, r4);
    let held = make(app, json!({"kind": "weld", "a": p4, "b": r4, "at": [0.3, 0.5], "strength": 5.0}));
    // Deleted at tick 50.
    let (p5, r5) = beam_at(app, 0.6, 0.5, 1);
    let deleted = make(app, json!({"kind": "weld", "a": p5, "b": r5, "at": [0.6, 0.5], "strength": 5.0}));
    // A screw that breaks by torque and a bolt that breaks by force: a second rod on the layer
    // in front, fixed to the end of a welded one.
    for (x, kind) in [(-0.6f32, "screw"), (-0.3, "bolt")] {
        let (p, r) = beam_at(app, x, 0.3, 1);
        make(app, json!({"kind": "weld", "a": p, "b": r, "at": [x, 0.3]}));
        let hung = spawn(app, "rod_11", [x + 0.095 + HALF, 0.3], 2);
        let w = mass(app, hung) * g;
        let stress = if kind == "screw" {
            json!({"break_force": 10.0, "break_torque": 0.3 * w * (HALF - 0.005)})
        } else {
            json!({"break_force": 0.3 * w})
        };
        make(app, json!({"kind": kind, "a": r, "b": hung, "at": [x + 0.1, 0.3], "stress": stress}));
    }
    // A block on a slide to the board that its weight breaks.
    let block = spawn(app, "block", [0.0, 0.3], 1);
    make(app, json!({"kind": "slide", "a": block, "at": [0.0, 0.3], "axis": [1.0, 0.0], "travel": [-0.02, 0.02], "strength": 0.001}));
    // A weight on a spring from the board, broken by its weight.
    let weight = spawn(app, "weight", [0.3, 0.25], 1);
    let ww = mass(app, weight) * g;
    make(
        app,
        json!({"kind": "spring", "a": weight, "at": [0.3, 0.258], "at_b": [0.3, 0.35], "stiffness": 3.0, "damping": 0.05, "strength": 0.5 * ww}),
    );
    // A rod hung on a board pin that its weight pulls off.
    let hung = spawn_turned(app, "rod_11", [0.6, 0.3], 1, -std::f32::consts::FRAC_PI_2);
    let hw = mass(app, hung) * g;
    make(app, json!({"kind": "hinge", "a": hung, "at": [0.6, 0.35], "strength": 0.5 * hw}));
    // A weight on a rope from the board: it never breaks.
    let roped = spawn(app, "weight", [0.8, 0.25], 1);
    make(app, json!({"kind": "rope", "a": roped, "at": [0.8, 0.258], "at_b": [0.8, 0.35], "slack": 0.0}));
    // Two rods welded end to end on the floor, changed to the layer in front at tick 40.
    let left = spawn(app, "rod_11", [-0.3, 0.01], 2);
    let right = spawn(app, "rod_11", [-0.3 + 0.1115, 0.01], 2);
    make(app, json!({"kind": "weld", "a": left, "b": right, "at": [-0.3 + 0.05575, 0.01]}));
    // A rod welded to a post that the hand pulls off (strength 2 N against its 5 N).
    let (p6, r6) = beam_at(app, 0.3, 0.1, 0);
    make(app, json!({"kind": "weld", "a": p6, "b": r6, "at": [0.3, 0.1], "strength": 2.0}));
    // A scripted body makes connectors of every kind inside its ticks: a weld of a block to
    // the floor (20th tick) given limits (22nd) and broken (60th); a slide, a hinge, a spring,
    // a screw, a rope and a bolt between blocks on the floor and the board (3rd to 9th); the
    // screw broken (40th) and the hinge given a strength (41st).
    let ground = floor(app, -0.95, 0.95, 0.0);
    let resting = spawn(app, "block", [-0.75, 0.012], 1);
    let on_floor = |app: &mut App, x: f32, layer: i32| spawn(app, "block", [x, 0.012], layer);
    let (s1, h1, sp1, sp2) = (on_floor(app, 0.66, 1), on_floor(app, 0.70, 1), on_floor(app, 0.74, 1), on_floor(app, 0.78, 1));
    let (sc1, sc2, r1, bo1, bo2) =
        (on_floor(app, 0.83, 1), on_floor(app, 0.83, 2), on_floor(app, 0.88, 1), on_floor(app, 0.925, 1), on_floor(app, 0.925, 2));
    let calls = json!([
        {"n": 3, "m": "joint.make", "p": {"kind": "slide", "a": s1, "at": [0.66, 0.012], "axis": [1.0, 0.0], "travel": [-0.01, 0.01], "strength": 0.5}},
        {"n": 4, "m": "joint.make", "p": {"kind": "hinge", "a": h1, "at": [0.70, 0.012], "strength": 1.0}, "as": "hinge"},
        {"n": 5, "m": "joint.make", "p": {"kind": "spring", "a": sp1, "b": sp2, "at": [0.74, 0.012], "at_b": [0.78, 0.012], "stiffness": 2.0, "damping": 0.05, "strength": 1.0}},
        {"n": 6, "m": "joint.make", "p": {"kind": "screw", "a": sc1, "b": sc2, "at": [0.83, 0.012], "stress": {}}, "as": "screw"},
        {"n": 7, "m": "joint.make", "p": {"kind": "rope", "a": r1, "at": [0.88, 0.02], "at_b": [0.88, 0.2]}},
        {"n": 8, "m": "joint.make", "p": {"kind": "bolt", "a": bo1, "b": bo2, "at": [0.925, 0.012], "strength": 1.0}},
        {"n": 20, "m": "joint.make", "p": {"kind": "weld", "a": ground, "b": resting, "at": [-0.75, 0.0], "strength": 0.002}, "as": "weld"},
        {"n": 22, "m": "joint.set", "p": {"stress": {"break_force": 100.0, "break_torque": 100.0}}, "use": "weld"},
        {"n": 40, "m": "joint.break", "p": {}, "use": "screw"},
        {"n": 41, "m": "joint.set", "p": {"strength": 0.5}, "use": "hinge"},
        {"n": 60, "m": "joint.break", "p": {}, "use": "weld"},
    ]);
    let vars = json!({"calls": calls, "made": {"none": ""}});
    let scripted = spawn(app, "block", [-0.85, 0.012], 1);
    call(
        app,
        "entity.set",
        json!({"entity": scripted, "components": {"script.Script": {"src": "statetest:/scripts/maker.lua", "vars": vars}}}),
    );
    // Between ticks, from Luau: a weld made by script.eval at tick 70 between two blocks on the
    // floor, and given limits by it at tick 71.
    let b1 = spawn(app, "block", [0.0, 0.012], 1);
    let b2 = spawn(app, "block", [0.0245, 0.012], 1);
    let mut plan: Vec<(u64, Action)> = Vec::new();
    plan.push((
        30,
        Box::new(move |app: &mut App| {
            call(app, "joint.break", json!({"joint": gauge}));
        }),
    ));
    plan.push((
        40,
        Box::new(move |app: &mut App| {
            let r = call(app, "build.snap", json!({"entity": left, "delta": 1}));
            assert!(r.to_string().contains(&right.to_string()), "the weld carries the other rod: {r}");
        }),
    ));
    plan.push((
        45,
        Box::new(move |app: &mut App| {
            call(app, "joint.set", json!({"joint": held, "stress": {"break_force": 10.0, "break_torque": 0.5 * m4}}));
        }),
    ));
    plan.push((
        50,
        Box::new(move |app: &mut App| {
            call(app, "build.delete", json!({"entity": deleted}));
        }),
    ));
    plan.push((
        70,
        Box::new(move |app: &mut App| {
            let code = format!(
                "local r = gv.call('joint.make', {{kind = 'weld', a = '{b1}', b = '{b2}', at = {{0.01225, 0.012}}, stress = {{}}}})\nweld_made = r.connector\nreturn r.connector"
            );
            let r = app.call("script.eval", json!({"code": code})).unwrap_or_else(|e| panic!("script.eval: {e}"));
            assert!(r.to_string().contains('v'), "{r}");
        }),
    ));
    plan.push((
        71,
        Box::new(move |app: &mut App| {
            let list = call(app, "joint.list", json!({"entity": b1}));
            let weld = ent(&list["connectors"][0]["connector"]);
            let code = format!("gv.call('joint.set', {{joint = '{weld}', strength = 0.5, reset_peak = true}})");
            app.call("script.eval", json!({"code": code})).unwrap_or_else(|e| panic!("script.eval: {e}"));
        }),
    ));
    // The hand: over the rod at tick 80, solid at 81, down at 83, grips at 113, pulls at 114.
    let over = move |app: &mut App| -> [f32; 2] {
        let c = pos(app, r6);
        let mut y = c[1] + 0.08;
        loop {
            let q = json!({"center": [c[0], y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": 0});
            if call(app, "physics.query_circle", q)["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(r6)) {
                return [c[0], y];
            }
            y -= 0.0005;
            assert!(y > c[1] - 0.08);
        }
    };
    plan.push((
        80,
        Box::new(move |app: &mut App| {
            let at = over(app);
            call(app, "hand.move", json!({"player": 1, "to": [at[0], at[1] + 0.02]}));
        }),
    ));
    plan.push((81, Box::new(|app: &mut App| drop(call(app, "hand.materialize", json!({"player": 1}))))));
    plan.push((
        83,
        Box::new(move |app: &mut App| {
            let at = over(app);
            call(app, "hand.move", json!({"player": 1, "to": at}));
        }),
    ));
    plan.push((113, Box::new(|app: &mut App| drop(call(app, "hand.grab", json!({"player": 1}))))));
    plan.push((
        114,
        Box::new(|app: &mut App| {
            let h = call(app, "hand.state", json!({"player": 1}))["hands"][0].clone();
            call(app, "hand.move", json!({"player": 1, "to": [f(&h["pos"][0]) + 0.15, f(&h["pos"][1])]}));
        }),
    ));
    let _ = (r1, r3, r5, p4, roped, hung);
    plan
}

/// Run the plan from the current tick to `to`: the actions due at a tick are done before it.
/// `frames`: a frame between every two ticks (render-less; Frame-stage systems run).
fn run_plan(e: &mut Engine, plan: &[(u64, Action)], to: u64, frames: bool, mut each: impl FnMut(&mut App)) {
    while e.app.world.tick < to {
        let t = e.app.world.tick;
        for (at, act) in plan {
            if *at == t {
                act(&mut e.app);
            }
        }
        steps(&mut e.app, 1);
        if frames {
            assert_eq!(e.frame(DT), Step::Continue);
        }
        each(&mut e.app);
    }
}

const SESSION_TICKS: u64 = 400;

/// (the state hash at every 50th tick, the signals said, the number of breaks).
fn session_run(rig: Rig, roots: &[PathBuf], audio: &str, frames: bool) -> (Vec<String>, Vec<String>, usize) {
    let mut e = engine_with(rig, roots, audio);
    let heard = ear(&mut e.app);
    let plan = session(&mut e.app, rig);
    let mut hashes = vec![format!("0 {}", e.app.state_hash_hex())];
    run_plan(&mut e, &plan, SESSION_TICKS, frames, |app| {
        if app.world.tick % 50 == 0 {
            hashes.push(format!("{} {}", app.world.tick, app.state_hash_hex()));
        }
    });
    let scripted: Vec<Entity> = e.app.world.query_names(&["script.Script"], &[]).unwrap();
    for s in scripted {
        let c = component(&mut e.app, s, "script.Script");
        if std::env::var("STATE_DEBUG").is_ok() {
            eprintln!("SCRIPT {s}: {c}");
        }
        assert!(c["vars"].get("errors").is_none_or(|x| x.is_null()), "the calls from inside the ticks: {}", c["vars"]["errors"]);
        assert_eq!(c["vars"]["made"].as_object().map(|m| m.len()), Some(4), "{}", c["vars"]);
    }
    let said: Vec<String> = heard.borrow().iter().map(|(t, to, d)| format!("{t} {to} {d}")).collect();
    let breaks = heard.borrow().iter().map(|h| h.2["joint"].to_string()).collect::<BTreeSet<_>>().len();
    // Everything left stored is finite.
    for (c, s) in e.app.world.store::<Stress>().iter() {
        let all = [s.load.force, s.load.torque, s.peak.force, s.peak.torque, s.bent, s.bend_rate];
        assert!(all.iter().all(|x| x.is_finite()), "{c}: {s:?}");
    }
    (hashes, said, breaks)
}

/// (1) The long session gives the same state hash at every 50th tick with sim.step alone, with
/// a frame per tick, with an empty effects table and with the audio on (virtual); and the same
/// natively and in wasm (the digest is pinned).
#[test]
fn golden_a_long_session_is_the_same_with_and_without_frames_sound_and_effects() {
    let scripts = script_package("session");
    let rig = Rig::Workshop;
    let base = session_run(rig, &[packages(), scripts.clone()], "off", false);
    eprintln!("STATE session: {} breaks; hashes {:?}", base.2, base.0);
    for s in &base.1 {
        eprintln!("  said {}", &s[..s.len().min(220)]);
    }
    assert!(base.2 >= 9, "the session breaks what it is meant to: {} breaks", base.2);
    let framed = session_run(rig, &[packages(), scripts.clone()], "off", true);
    assert_eq!(framed.0, base.0, "a frame per tick");
    assert_eq!(framed.1, base.1, "a frame per tick: the signals");
    let empty = packages_without_effects("session");
    let quiet = session_run(rig, &[empty, scripts.clone()], "off", false);
    assert_eq!(quiet.0, base.0, "an empty effects table");
    assert_eq!(quiet.1, base.1, "an empty effects table: the signals");
    let heard = session_run(rig, &[packages(), scripts], "virtual", true);
    assert_eq!(heard.0, base.0, "audio on (virtual), a frame per tick");
    let d = digest(&[base.0.join(","), base.1.join("|")]);
    eprintln!("STATE session digest {d}");
    assert_eq!(d, SESSION_DIGEST, "native == wasm");
}

/// Changed on purpose in the stage 4 review fixes (was df8053b8d7cb91ac): a bend turns the side
/// it moves at once (bend.rs), welds that hold one body together share its load, and the
/// script package is named `statetest`.
const SESSION_DIGEST: &str = "75c920da9f90739d";

// ------------------------------------------------------------------------------------ (2) save and restore

const RESTORE_TICKS: u64 = 125;

/// (2) The session, saved after every one of its first 125 ticks (in which connectors break by
/// force, by torque, by bending, by `joint.break` between ticks and from a script, and by a
/// hand): restored from each image and run on, every tick has the hash of the uninterrupted
/// run and the same is said; the Stress, Bending and Joint of every connector come back as
/// they were. And the same through `save.write` / `save.load` and `project.save` /
/// `project.open` at five of those ticks.
#[test]
fn the_session_is_the_same_after_a_restore_at_every_tick_and_a_save_and_open() {
    let scripts = script_package("restore");
    let rig = Rig::Workshop;
    let mut e = engine_with(rig, &[packages(), scripts], "off");
    let heard = ear(&mut e.app);
    let plan = session(&mut e.app, rig);
    let state = |app: &App| -> Vec<String> {
        let mut v: Vec<String> = app.world.store::<Stress>().iter().map(|(c, s)| format!("{c} {s:?}")).collect();
        v.extend(app.world.store::<Bending>().iter().map(|(c, b)| format!("{c} {b:?}")));
        v
    };
    let mut images = vec![(0u64, e.app.snapshot().unwrap(), e.app.state_hash_hex(), state(&e.app))];
    // How many images hold a count under way, quiet ticks left, a bend, a Bending, a peak.
    let mut held = [0usize; 5];
    run_plan(&mut e, &plan, RESTORE_TICKS, false, |app| {
        images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex(), state(app)));
        let st = app.world.store::<Stress>();
        held[0] += usize::from(st.iter().any(|(_, s)| s.over > 0 && s.over < s.hold));
        held[1] += usize::from(st.iter().any(|(_, s)| s.quiet > 0));
        held[2] += usize::from(st.iter().any(|(_, s)| s.bent != 0.0));
        held[3] += usize::from(!app.world.store::<Bending>().is_empty());
        held[4] += usize::from(st.iter().any(|(_, s)| s.peak.force > s.load.force));
    });
    eprintln!(
        "STATE restore: images holding over under way {}, quiet ticks {}, a bend {}, a Bending {}, a peak over the load {}",
        held[0], held[1], held[2], held[3], held[4]
    );
    assert!(held.iter().all(|n| *n > 0), "every kind of state is in some image: {held:?}");
    let said_all: Vec<(u64, Entity, Value)> = heard.borrow().clone();
    let breaks = said_all.iter().map(|h| h.2["why"].to_string()).collect::<BTreeSet<_>>();
    assert!(breaks.len() >= 3, "force, torque, bent, asked: {breaks:?}");
    let hashes: Vec<String> = images.iter().map(|i| i.2.clone()).collect();
    for (k, image) in images[..images.len() - 1].iter().enumerate() {
        heard.borrow_mut().clear();
        e.app.restore(&image.1).unwrap();
        assert_eq!(e.app.world.tick, image.0);
        assert_eq!(state(&e.app), image.3, "the Stress and Bending of every connector after a restore at tick {}", image.0);
        let mut i = k;
        let mut wrong = None;
        run_plan(&mut e, &plan, RESTORE_TICKS, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        assert_eq!(wrong, None, "restored at tick {}: the first tick whose hash differs", image.0);
        let expected: Vec<_> = said_all.iter().filter(|s| s.0 > image.0).cloned().collect();
        assert_eq!(*heard.borrow(), expected, "what was said after a restore at tick {}", image.0);
    }
    eprintln!("STATE restore: {} images, the same run from each; breaks by {breaks:?}", images.len());
    // Through the saves the game makes: a save slot and a project.
    for (at, how) in (1..RESTORE_TICKS).step_by(3).map(|t| (t, if t % 2 == 0 { "save" } else { "project" })) {
        e.app.restore(&images[at as usize].1).unwrap();
        let name = format!("state{at}");
        if how == "save" {
            call(&mut e.app, "save.write", json!({"name": name}));
        } else {
            call(&mut e.app, "project.save", json!({"name": name}));
        }
        // Somewhere else first: the save must bring it all back.
        e.app.restore(&images[0].1).unwrap();
        if how == "save" {
            call(&mut e.app, "save.load", json!({"name": name}));
        } else {
            call(&mut e.app, "project.open", json!({"name": name}));
        }
        assert_eq!(e.app.world.tick, at, "{how} {at}");
        assert_eq!(e.app.state_hash_hex(), hashes[at as usize], "{how} opened at tick {at}");
        let mut i = at as usize;
        let mut wrong = None;
        run_plan(&mut e, &plan, RESTORE_TICKS, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        assert_eq!(wrong, None, "{how} saved and opened at tick {at}: the first tick whose hash differs");
    }
}

// ------------------------------------------------------------------------------------ principle 5

/// Every method stage 4 added that can be called between ticks: call, snapshot, step, hash;
/// restore, step, the same hash. The reading methods change nothing.
#[test]
fn every_new_method_between_ticks_is_state() {
    let rig = Rig::Workshop;
    type Call = fn(&Fixture) -> Vec<(&'static str, Value)>;
    struct Fixture {
        rod: Entity,
        weld: Entity,
        pin: Entity,
        block: Entity,
        hung: Entity,
    }
    let fixture = |app: &mut App| -> Fixture {
        let (post, rod) = beam_at(app, 0.0, 0.3, 1);
        let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": [0.0, 0.3], "strength": 0.3}));
        let hung = spawn_turned(app, "rod_11", [0.3, 0.3], 1, -std::f32::consts::FRAC_PI_2);
        let pin = make(app, json!({"kind": "hinge", "a": hung, "at": [0.3, 0.35], "strength": 1.0}));
        floor(app, -0.95, 0.95, 0.0);
        let block = spawn(app, "block", [-0.3, 0.012], 1);
        let block2 = spawn(app, "block", [-0.3 + 0.0245, 0.012], 1);
        Fixture { rod, weld, pin, block, hung: block2 }
    };
    let cases: Vec<(&str, Call)> = vec![
        ("joint.make weld", |f| {
            vec![(
                "joint.make",
                json!({"kind": "weld", "a": f.block, "b": f.hung, "at": [-0.3 + 0.01225, 0.012], "stress": {"break_torque": 1e-4}}),
            )]
        }),
        ("joint.make slide", |f| {
            vec![(
                "joint.make",
                json!({"kind": "slide", "a": f.block, "at": [-0.3, 0.012], "axis": [0.0, 1.0], "travel": [-0.01, 0.01], "spring": {"stiffness": 3.0, "damping": 0.1}, "strength": 0.004}),
            )]
        }),
        ("joint.make spring", |f| {
            vec![(
                "joint.make",
                json!({"kind": "spring", "a": f.block, "at": [-0.3, 0.02], "at_b": [-0.3, 0.1], "stiffness": 2.0, "strength": 0.001}),
            )]
        }),
        ("joint.make rope", |f| vec![("joint.make", json!({"kind": "rope", "a": f.block, "at": [-0.3, 0.02], "at_b": [-0.3, 0.1]}))]),
        ("joint.set strength", |f| vec![("joint.set", json!({"joint": f.weld, "strength": 0.2}))]),
        ("joint.set stress with a yield", |f| {
            vec![(
                "joint.set",
                json!({"joint": f.weld, "stress": {"break_torque": 0.01, "yield_torque": 2e-4, "bend_rate": 5.0, "max_bend": 1.0}}),
            )]
        }),
        ("joint.set bent", |f| vec![("joint.set", json!({"joint": f.weld, "bent": -0.2}))]),
        ("joint.set reset_peak", |f| vec![("joint.set", json!({"joint": f.weld, "reset_peak": true}))]),
        ("joint.set null", |f| vec![("joint.set", json!({"joint": f.weld, "stress": null}))]),
        ("joint.set on a hinge", |f| vec![("joint.set", json!({"joint": f.pin, "stress": {"break_force": 0.001, "hold": 3}}))]),
        ("joint.break weld", |f| vec![("joint.break", json!({"joint": f.weld}))]),
        ("joint.break hinge", |f| vec![("joint.break", json!({"joint": f.pin}))]),
        ("joint.break twice and set after", |f| {
            vec![
                ("joint.break", json!({"joint": f.weld})),
                ("joint.break", json!({"joint": f.weld})),
                ("joint.set", json!({"joint": f.weld, "reset_peak": true})),
            ]
        }),
    ];
    for (name, calls) in cases {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let f = fixture(app);
        steps(app, 12);
        let before = app.state_hash_hex();
        for m in ["joint.info", "joint.list", "joint.connected"] {
            let p = match m {
                "joint.info" => json!({"joint": f.weld}),
                "joint.list" => json!({}),
                _ => json!({"entity": f.rod, "rule": "tied"}),
            };
            call(app, m, p);
            assert_eq!(app.state_hash_hex(), before, "{m} wrote something");
        }
        for (m, p) in calls(&f) {
            call(app, m, p);
        }
        assert_ne!(app.state_hash_hex(), before, "{name}: wrote nothing");
        let image = app.snapshot().unwrap();
        let run = |app: &mut App| {
            heard.borrow_mut().clear();
            let h: Vec<String> = (0..40)
                .map(|_| {
                    steps(app, 1);
                    app.state_hash_hex()
                })
                .collect();
            (h, heard.borrow().clone())
        };
        let first = run(app);
        app.restore(&image).unwrap();
        let again = run(app);
        assert_eq!(first, again, "{name}: after a restore");
        let _ = (f.hung,);
        eprintln!("STATE principle 5, {name}: {} signals, same after a restore", first.1.len());
    }
}

// ------------------------------------------------------------------------------------ (3) at rest

/// 200 blocks hanging on 200 welds with limits, under two fixed bars.
fn hanging(app: &mut App, n: usize, limits: Value) -> (Vec<Entity>, Vec<Entity>) {
    let (mut welds, mut blocks) = (Vec::new(), Vec::new());
    for row in 0..n.div_ceil(100) {
        let y = 1.0 - 0.1 * row as f32;
        let bar = json!({
            "core.Transform2D": {"pos": [0.0, y + 0.005]},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.6, 0.005]}}, "friction": 0.8},
        });
        let bar = ent(&call(app, "entity.spawn", json!({"name": "bar", "components": bar}))["entity"]);
        for col in 0..(n - row * 100).min(100) {
            let x = -1.485 + 0.03 * col as f32;
            let block = spawn(app, "block", [x, y - 0.0005 - 0.012], 1);
            let mut p = json!({"kind": "weld", "a": bar, "b": block, "at": [x, y - 0.00025]});
            for (k, v) in limits.as_object().unwrap() {
                p[k] = v.clone();
            }
            welds.push(make(app, p));
            blocks.push(block);
        }
    }
    (welds, blocks)
}

/// The write versions of every component a connector, a part or the stress system touches.
fn versions(app: &App) -> Vec<(&'static str, u64)> {
    let w = &app.world;
    vec![
        ("core.Transform2D", w.store_version::<Transform2D>()),
        ("physics.RigidBody", w.store_version::<RigidBody>()),
        ("physics.Collider", w.store_version::<gv_physics::Collider>()),
        ("physics.Joint", w.store_version::<Joint>()),
        ("physics.DepthLayer", w.store_version::<gv_physics::DepthLayer>()),
        ("build.Fastener", w.store_version::<Fastener>()),
        ("build.Anchor", w.store_version::<Anchor>()),
        ("build.BoardPoint", w.store_version::<BoardPoint>()),
        ("build.Part", w.store_version::<build::Part>()),
        ("build.Cable", w.store_version::<Cable>()),
        ("joint.Stress", w.store_version::<Stress>()),
        ("joint.Bending", w.store_version::<Bending>()),
        ("render.Visual", w.store_version::<gv_render::Visual>()),
        ("body.Body", w.store_version::<gravivarg::body::Body>()),
    ]
}

/// What a world written by `build` asleep for 600 ticks writes: (the columns written, ticks to
/// fall asleep).
fn written_at_rest(app: &mut App, blocks: &[Entity]) -> (Vec<&'static str>, u64) {
    let mut t = 0;
    while !blocks.iter().all(|b| sleeping(app, *b)) {
        steps(app, 10);
        t += 10;
        assert!(t < 1200, "asleep after {t} ticks: {}", blocks.iter().filter(|b| sleeping(app, **b)).count());
    }
    steps(app, 2);
    let before = versions(app);
    steps(app, 600);
    let after = versions(app);
    (before.iter().zip(&after).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0).collect(), t)
}

/// (3) A world at rest writes nothing: 200 stressed welds (strength) asleep, 600 ticks; no
/// column is written. Beside it, for the cause: 200 blocks asleep on a floor, and 200 welds
/// without a Stress.
#[test]
fn a_world_at_rest_with_200_stressed_welds_writes_nothing() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    floor(app, -1.6, 1.6, 0.0);
    let resting: Vec<Entity> = (0..200)
        .map(|i: i32| spawn(app, "block", [-1.5 + 0.03 * (i % 100) as f32, 0.012 + 0.03 * (i / 100) as f32], 1 + i / 100))
        .collect();
    let plain = written_at_rest(app, &resting);
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (_, blocks) = hanging(app, 200, json!({}));
    assert!(app.world.store::<Stress>().is_empty());
    let unstressed = written_at_rest(app, &blocks);
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (welds, blocks) = hanging(app, 200, json!({"strength": 10.0}));
    let stresses: Vec<_> = welds.iter().map(|w| stress_of(app, *w)).collect();
    let stressed = written_at_rest(app, &blocks);
    eprintln!(
        "STATE at rest, 600 ticks: 200 blocks on a floor wrote {plain:?}; 200 welds without a Stress {unstressed:?}; 200 with one {stressed:?}"
    );
    let now: Vec<_> = welds.iter().map(|w| stress_of(app, *w)).collect();
    assert!(stresses.iter().zip(&now).all(|(a, b)| a.as_ref().map(|s| (s.over, s.bent)) == b.as_ref().map(|s| (s.over, s.bent))));
    // Transform2D is written at rest by a world with no connector at all (blocks on a floor):
    // not this stage's. What the welds and their Stress add: nothing.
    assert_eq!(stressed.0, plain.0, "a world at rest with 200 stressed welds wrote more than one without connectors");
    assert_eq!(unstressed.0, plain.0);
}

/// (3) `joint.stress` touches no connector whose joint the solver did not work on: one weld of
/// 200 kept awake and loaded; the other 199 Stress values do not change, the one does.
#[test]
fn the_stress_system_reads_only_what_was_solved() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (welds, blocks) = hanging(app, 200, json!({"strength": 10.0}));
    let mut t = 0;
    while !blocks.iter().all(|b| sleeping(app, *b)) {
        steps(app, 10);
        t += 10;
        assert!(t < 1200);
    }
    let before: Vec<Stress> = welds.iter().map(|w| stress_of(app, *w).unwrap()).collect();
    keep_awake(app, blocks[57]);
    call(app, "physics.set_velocity", json!({"entity": blocks[57], "linvel": [0.0, 0.0], "angvel": 1.0}));
    steps(app, 20);
    let after: Vec<Stress> = welds.iter().map(|w| stress_of(app, *w).unwrap()).collect();
    let changed: Vec<usize> = (0..200).filter(|i| before[*i] != after[*i]).collect();
    assert_eq!(changed, [57], "only the weld the solver worked on");
}

// ------------------------------------------------------------------------------------ (2) old images

/// Old data: a snapshot written before the stage (the layout of `build.Fastener` with three
/// kinds) is refused by name and changes nothing; the same world as JSON (kinds by name) is
/// read and gives the same state.
#[test]
fn images_from_before_the_stage_are_refused_or_read_never_misread() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (p, rod) = beam_at(app, 0.0, 0.3, 1);
    make(app, json!({"kind": "weld", "a": p, "b": rod, "at": [0.0, 0.3]}));
    let hung = spawn(app, "rod_11", [0.095 + HALF, 0.3], 2);
    make(app, json!({"kind": "screw", "a": rod, "b": hung, "at": [0.1, 0.3]}));
    call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.3, 0.2], "layer": 1}));
    steps(app, 10);
    assert!(app.world.store::<Stress>().is_empty());
    let bytes = app.snapshot().unwrap();
    let hash = app.state_hash_hex();
    // The bytes as the build before the stage wrote them: its fingerprint of the column.
    let key = b"\x0ebuild.Fastener\x01";
    let varint = |mut v: u64| {
        let mut out = Vec::new();
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    };
    let now = gv_core::registry::type_fingerprint::<Fastener>();
    let needle: Vec<u8> = key.iter().copied().chain(varint(now)).collect();
    let at = bytes.windows(needle.len()).position(|w| w == needle.as_slice()).expect("the column");
    let mut old = bytes[..at].to_vec();
    old.extend(key);
    old.extend(varint(0xc7b5_a661_5bb5_e7b0));
    old.extend(&bytes[at + needle.len()..]);
    let err = app.restore(&old).expect_err("a snapshot of the old layout is refused");
    let msg = err.to_string();
    eprintln!("STATE old binary image: {msg}");
    assert!(msg.contains("build.Fastener"), "{msg}");
    assert_eq!(app.state_hash_hex(), hash, "a refused image changes nothing");
    let data = base64_encode(&old);
    let r = app.call("snapshot.import", json!({"format": "postcard", "data": data}));
    let err = r.expect_err("refused through the API too");
    assert!(err.data["hint"].as_str().is_some_and(|h| !h.is_empty()) || err.message.contains("re-export"), "{err:?}");
    assert_eq!(app.state_hash_hex(), hash);
    // JSON: kinds by name. The same world comes back.
    let json_image = call(app, "snapshot.export", json!({"format": "json", "full": true}));
    let text = json_image.to_string();
    assert!(text.contains("\"screw\"") && text.contains("\"weld\"") && text.contains("\"link\""), "kinds by name");
    steps(app, 5);
    let later = app.state_hash_hex();
    call(app, "snapshot.import", json!({"format": "json", "data": json_image}));
    assert_eq!(app.state_hash_hex(), hash, "the JSON image is the world it was");
    steps(app, 5);
    assert_eq!(app.state_hash_hex(), later);
}

fn base64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ------------------------------------------------------------------------------------ (5) hostile input

/// The call answers with a structured error and a hint and changes nothing, or succeeds.
/// Returns the error's message when it failed.
fn hostile(app: &mut App, m: &str, p: Value) -> Option<String> {
    let before = app.state_hash_hex();
    match app.call(m, p.clone()) {
        Ok(_) => None,
        Err(e) => {
            let shown: String = p.to_string().chars().take(160).collect();
            assert!(
                e.data["hint"].as_str().is_some_and(|h| !h.is_empty()),
                "{m} {shown}: no hint: {}",
                &e.message[..e.message.len().min(300)]
            );
            assert_eq!(app.state_hash_hex(), before, "{m} {shown}: refused, and changed the state");
            Some(e.message)
        }
    }
}

/// Nothing non-finite is stored in any Stress, nothing panicked, and `tidy` finds nothing to
/// drop: no connector was left half removed.
fn sound(app: &mut App, what: &str) {
    assert_eq!(app.last_panic, None, "{what}: a system panicked");
    for (c, s) in app.world.store::<Stress>().iter() {
        let all = [s.load.force, s.load.torque, s.peak.force, s.peak.torque, s.bent, s.bend_rate];
        assert!(all.iter().all(|x| x.is_finite()), "{what}: {c}: {s:?}");
        assert!([s.break_force, s.break_torque, s.yield_torque, s.max_bend].iter().flatten().all(|x| x.is_finite()), "{what}: {c}: {s:?}");
    }
    for (j, joint) in app.world.store::<Joint>().iter() {
        if let JointKind::Fixed { angle, .. } = joint.kind {
            assert!(angle.is_finite(), "{what}: {j}");
        }
    }
    let (hash, count) = (app.state_hash_hex(), app.world.entity_count());
    build::tidy(app);
    assert_eq!((app.state_hash_hex(), app.world.entity_count()), (hash, count), "{what}: tidy found something to drop");
}

/// (5) Hostile input on every new parameter of the joint methods: NaN (JSON cannot, so 1e39,
/// which is infinity as f32), infinities, negatives, zero, 1e38, 1e-30, 1e30, wrong types and
/// megabyte strings. Each is a structured error with a hint and changes nothing.
#[test]
fn hostile_parameters_of_the_joint_methods() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (p, rod) = beam_at(app, 0.0, 0.3, 1);
    let weld = make(app, json!({"kind": "weld", "a": p, "b": rod, "at": [0.0, 0.3], "strength": 1.0}));
    let roped = spawn(app, "weight", [0.3, 0.25], 1);
    let rope = make(app, json!({"kind": "rope", "a": roped, "at": [0.3, 0.258], "at_b": [0.3, 0.35]}));
    call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.3, 0.2], "layer": 1}));
    let link = build::fasteners(&app.world).into_iter().find(|f| f.1 == FastenerKind::Link).unwrap().0;
    let free = spawn(app, "rod_11", [0.6, 0.1], 1);
    let bare_pin = ent(&call(app, "build.axle", json!({"at": [0.6, 0.1], "part": free}))["pin"]);
    call(app, "build.delete", json!({"entity": free}));
    steps(app, 5);
    let mb = "x".repeat(1 << 20);
    let dead = {
        let d = spawn(app, "block", [0.8, 0.8], 1);
        call(app, "build.delete", json!({"entity": d}));
        d
    };
    floor(app, -0.95, 0.95, 0.0);
    let b1 = spawn(app, "block", [-0.6, 0.012], 1);
    let b2 = spawn(app, "block", [-0.6 + 0.0245, 0.012], 1);
    steps(app, 2);
    let base = app.snapshot().unwrap();
    let mut long = Vec::new();
    let weld_p = |extra: Value| {
        let mut p0 = json!({"kind": "weld", "a": b1, "b": b2, "at": [-0.6 + 0.01225, 0.012]});
        for (k, v) in extra.as_object().unwrap() {
            p0[k] = v.clone();
        }
        p0
    };
    let calls: Vec<(&str, Value)> = vec![
        ("joint.make", weld_p(json!({"at": [1e39, 0.0]}))),
        ("joint.make", weld_p(json!({"at": [-1e38, 1e38]}))),
        ("joint.make", weld_p(json!({"strength": 1e38}))),
        ("joint.make", weld_p(json!({"strength": 1e39}))),
        ("joint.make", weld_p(json!({"strength": -1.0}))),
        ("joint.make", weld_p(json!({"strength": 0.0}))),
        ("joint.make", weld_p(json!({"strength": 1e-30}))),
        ("joint.make", weld_p(json!({"strength": "strong"}))),
        ("joint.make", weld_p(json!({"stress": {"break_force": 1e30}}))),
        ("joint.make", weld_p(json!({"stress": {"break_force": 1e-30}}))),
        ("joint.make", weld_p(json!({"stress": {"break_torque": -0.0}}))),
        ("joint.make", weld_p(json!({"stress": {"hold": 0}}))),
        ("joint.make", weld_p(json!({"stress": {"hold": 4000000000u64}}))),
        ("joint.make", weld_p(json!({"stress": {"hold": -1}}))),
        ("joint.make", weld_p(json!({"stress": {"quiet": 70000}}))),
        ("joint.make", weld_p(json!({"stress": {"effect": mb.clone()}}))),
        ("joint.make", weld_p(json!({"stress": {"effect": ""}}))),
        ("joint.make", weld_p(json!({"stress": {"yield_torque": 1e39}}))),
        ("joint.make", weld_p(json!({"stress": {"yield_torque": 1e-4, "bend_rate": 1e38}}))),
        ("joint.make", weld_p(json!({"stress": {"yield_torque": 1e-4, "max_bend": -1.0}}))),
        ("joint.make", weld_p(json!({"stress": [1, 2]}))),
        ("joint.make", weld_p(json!({"stress": {"break_force": 1.0}, "strength": 1.0}))),
        ("joint.make", weld_p(json!({"kind": mb.clone()}))),
        ("joint.make", weld_p(json!({"a": mb.clone()}))),
        ("joint.make", weld_p(json!({"a": dead}))),
        ("joint.make", weld_p(json!({"b": p}))),
        (
            "joint.make",
            json!({"kind": "rope", "a": roped, "at": [0.3, 0.258], "at_b": [0.3, 0.35], "via": vec![json!({"at": [0.3, 0.3]}); 100000]}),
        ),
        ("joint.make", json!({"kind": "rope", "a": roped, "at": [0.3, 0.258], "at_b": [0.3, 0.35], "strength": 1.0})),
        ("joint.make", json!({"kind": "slide", "a": roped, "at": [0.3, 0.25], "axis": [1e-30, 0.0], "travel": [-0.01, 0.01]})),
        ("joint.make", json!({"kind": "slide", "a": roped, "at": [0.3, 0.25], "axis": [1.0, 0.0], "travel": [-1e38, 1e38]})),
        ("joint.make", json!({"kind": "spring", "a": roped, "at": [0.3, 0.25], "at_b": [0.3, 0.3], "stiffness": 1e38})),
        ("joint.make", json!({"kind": "spring", "a": roped, "at": [0.3, 0.25], "at_b": [0.3, 0.3], "stiffness": 1.0, "rest_length": -1.0})),
        ("joint.make", json!({"kind": "hinge", "a": roped, "at": [0.3, 0.25], "motor": true, "speed": 1e39})),
        ("joint.make", json!({"kind": "hinge", "a": roped, "at": [0.3, 0.25], "stress": {"break_torque": 1.0}})),
        ("joint.set", json!({"joint": weld, "bent": 1e39})),
        ("joint.set", json!({"joint": weld, "bent": -1e38})),
        ("joint.set", json!({"joint": weld, "strength": 1e-30})),
        ("joint.set", json!({"joint": weld, "stress": {"hold": 0}})),
        ("joint.set", json!({"joint": weld, "stress": {"break_force": 1e30}})),
        ("joint.set", json!({"joint": weld, "stress": {"effect": mb.clone()}})),
        ("joint.set", json!({"joint": weld, "reset_peak": "yes"})),
        ("joint.set", json!({"joint": weld})),
        ("joint.set", json!({"joint": dead, "strength": 1.0})),
        ("joint.set", json!({"joint": rod, "strength": 1.0})),
        ("joint.set", json!({"joint": rope, "strength": 1.0})),
        ("joint.set", json!({"joint": link, "strength": 1.0})),
        ("joint.set", json!({"joint": rope, "stress": null})),
        ("joint.set", json!({"joint": mb.clone(), "strength": 1.0})),
        ("joint.break", json!({"joint": dead})),
        ("joint.break", json!({"joint": rod})),
        ("joint.break", json!({"joint": rope})),
        ("joint.break", json!({"joint": link})),
        ("joint.break", json!({"joint": bare_pin})),
        ("joint.break", json!({"joint": 7})),
        ("joint.break", json!({"joint": mb.clone()})),
        ("joint.info", json!({"joint": dead})),
        ("joint.info", json!({"joint": mb.clone()})),
        ("joint.list", json!({"entity": dead})),
        ("joint.list", json!({"entity": 1.5})),
        ("joint.connected", json!({"entity": rod, "rule": "glued"})),
        ("joint.connected", json!({"entity": dead, "rule": "tied"})),
        ("joint.connected", json!({"entity": rod, "rule": mb.clone()})),
    ];
    // A plain weld of the two blocks is taken: what is refused below is refused for its value.
    call(app, "joint.make", weld_p(json!({"strength": 1.0})));
    for (m, p0) in calls {
        app.restore(&base).unwrap();
        let shown: String = p0.to_string().chars().take(120).collect();
        if let Some(msg) = hostile(app, m, p0) {
            if msg.len() > 2000 {
                long.push(format!("{m} {shown}: {} bytes of error", msg.len()));
            } else {
                eprintln!("STATE hostile: refused: {m} {shown}: {msg}");
            }
        } else {
            eprintln!("STATE hostile: taken: {m} {shown}");
            steps(app, 20);
            sound(app, &format!("{m} {shown} taken, 20 ticks on"));
        }
    }
    app.restore(&base).unwrap();
    // Info, list and connected answer the hostile shapes they are given, finitely.
    for c in [weld, rope, link, bare_pin] {
        let i = call(app, "joint.info", json!({"joint": c}));
        assert!(!i.to_string().contains("NaN") && !i.to_string().contains("inf"), "{i}");
    }
    steps(app, 10);
    sound(app, "after the hostile parameters");
    // Every method of the engine echoes a bad entity or name whole (entity.get, build.spawn,
    // body.info do it too): not this stage's; noted, not asserted.
    eprintln!("STATE hostile: errors that echo a megabyte back: {}", long.len());
}

/// (5) Hostile data: `joint.Stress` and `build.Fastener` written by entity.spawn, entity.set
/// and entity.patch with numbers out of range, on what is no connector (a part, a rope, a
/// rope's link, a hand's grip, a pin with no part), a Fastener whose kind does not fit its
/// joint, a `build.BoardPoint` on a part and on the bench; `joint.break` on a dead entity,
/// twice, on one that is already breaking, in the tick its body is destroyed. Nothing panics,
/// nothing non-finite is stored, nothing is left half removed.
#[test]
fn hostile_data_and_breaks() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let (p, rod) = beam_at(app, 0.0, 0.3, 1);
    let weld = make(app, json!({"kind": "weld", "a": p, "b": rod, "at": [0.0, 0.3], "strength": 5.0}));
    let roped = spawn(app, "weight", [0.3, 0.25], 1);
    let rope = make(app, json!({"kind": "rope", "a": roped, "at": [0.3, 0.258], "at_b": [0.3, 0.35]}));
    call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.3, 0.2], "layer": 1}));
    let link = build::fasteners(&app.world).into_iter().find(|f| f.1 == FastenerKind::Link).unwrap().0;
    let free = spawn(app, "rod_11", [0.6, 0.1], 1);
    let bare_pin = ent(&call(app, "build.axle", json!({"at": [0.6, 0.1], "part": free}))["pin"]);
    call(app, "build.delete", json!({"entity": free}));
    let lone = spawn(app, "block", [-0.6, 0.012], 1);
    steps(app, 5);
    let mb = "y".repeat(1 << 20);
    for v in [
        json!({"break_force": 1e-30}),
        json!({"break_force": 1e30}),
        json!({"break_torque": 1e39}),
        json!({"hold": 0}),
        json!({"hold": 4000000000u64}),
        json!({"over": 601}),
        json!({"quiet": 65535}),
        json!({"effect": mb.clone()}),
        json!({"load": {"force": -1.0}}),
        json!({"peak": {"torque": 1e39}}),
        json!({"bend_rate": 1e38}),
        json!({"max_bend": 0.0}),
        json!({"bent": 1e30}),
        json!({"joint": 12}),
        json!({"glue": 1}),
    ] {
        let shown: String = v.to_string().chars().take(80).collect();
        let before = app.state_hash_hex();
        let r = app.call("entity.set", json!({"entity": weld, "components": {"joint.Stress": v}}));
        assert!(r.is_err(), "entity.set joint.Stress {shown} was taken");
        assert_eq!(app.state_hash_hex(), before, "{shown}");
    }
    for (pointer, v) in [("/hold", json!(0)), ("/bent", json!(1e39)), ("/load/force", json!(-1.0)), ("/effect", json!(mb.clone()))] {
        let before = app.state_hash_hex();
        let r = app.call("entity.patch", json!({"entity": weld, "component": "joint.Stress", "pointer": pointer, "value": v}));
        assert!(r.is_err(), "entity.patch {pointer} was taken");
        assert_eq!(app.state_hash_hex(), before);
    }
    // On what is no connector, due to break now: state that nothing reads.
    let grip_holder = spawn(app, "block", [0.85, 0.7], 1);
    let due = json!({"break_force": 1e-9, "hold": 1, "over": 1, "quiet": 0});
    let grip = {
        // Where the block is: the joint holds it there (a post's centre is 10.5 mm left of x).
        let j = json!({"a": p, "b": grip_holder, "kind": {"revolute": {"anchor_a": [0.8605, 0.4], "anchor_b": [0.0, 0.0]}}});
        ent(&call(app, "entity.spawn", json!({"name": "grip", "components": {"physics.Joint": j}}))["entity"])
    };
    let early = ear(app);
    // A dock, as data (nothing makes one yet): two blocks on a floor held by it.
    floor(app, -0.95, -0.7, 0.0);
    let (d1, d2) = (spawn(app, "block", [-0.9, 0.012], 1), spawn(app, "block", [-0.9 + 0.0245, 0.012], 1));
    let dj = json!({"a": d1, "b": d2, "kind": {"fixed": {"anchor_a": [0.01225, 0.0], "anchor_b": [-0.01225, 0.0]}}});
    let dock = ent(&call(
        app,
        "entity.spawn",
        json!({"name": "dock", "components": {"physics.Joint": dj, "build.Fastener": {"kind": "dock"}}}),
    )["entity"]);
    let r = app.call("joint.break", json!({"joint": dock}));
    eprintln!("STATE hostile: joint.break of a dock: {:?}", r.as_ref().map_err(|e| &e.message));
    call(app, "entity.set", json!({"entity": dock, "components": {"joint.Stress": due}}));
    for target in [lone, rope, link, grip, bare_pin] {
        call(app, "entity.set", json!({"entity": target, "components": {"joint.Stress": due}}));
    }
    // A Fastener whose kind does not fit its joint, and one on a part without a joint.
    let (p2, rod2) = beam_at(app, -0.3, 0.5, 1);
    let misfit = make(app, json!({"kind": "weld", "a": p2, "b": rod2, "at": [-0.3, 0.5], "strength": 5.0}));
    call(app, "entity.set", json!({"entity": misfit, "components": {"build.Fastener": {"kind": "slide"}}}));
    let r = app.call("entity.set", json!({"entity": misfit, "components": {"build.Fastener": {"kind": "glue"}}}));
    assert!(r.is_err());
    steps(app, 2);
    sound(app, "after the data");
    let said: Vec<String> = early.borrow().iter().map(|h| format!("{} {}", h.1, h.2)).collect();
    eprintln!("STATE hostile: a dock given a Stress due to break: alive {}; said {said:?}", alive(app, dock));
    assert!(alive(app, weld) && alive(app, grip), "the weld and the grip are kept: {said:?}");
    assert!(!alive(app, misfit), "the misfit fastener is removed");
    for target in [lone, rope, link, bare_pin] {
        assert!(alive(app, target), "{target}: nothing broke it");
    }
    // joint.break: dead, twice, already breaking, in the tick its body is destroyed.
    let (p3, rod3) = beam_at(app, 0.3, 0.5, 1);
    let w3 = make(app, json!({"kind": "weld", "a": p3, "b": rod3, "at": [0.3, 0.5], "strength": 5.0}));
    let (p4, rod4) = beam_at(app, 0.6, 0.5, 1);
    let w4 = make(app, json!({"kind": "weld", "a": p4, "b": rod4, "at": [0.6, 0.5]}));
    let hung = spawn_turned(app, "rod_11", [-0.6, 0.3], 1, -std::f32::consts::FRAC_PI_2);
    let pin = make(app, json!({"kind": "hinge", "a": hung, "at": [-0.6, 0.35]}));
    steps(app, 3);
    let heard = ear(app);
    call(app, "joint.break", json!({"joint": w3}));
    call(app, "joint.break", json!({"joint": w3}));
    call(app, "joint.break", json!({"joint": w4}));
    call(app, "body.destroy", json!({"entity": rod4}));
    call(app, "joint.break", json!({"joint": pin}));
    call(app, "body.destroy", json!({"entity": hung}));
    let d = app.call("joint.break", json!({"joint": weld})).map(|_| ());
    assert!(d.is_ok(), "{d:?}");
    steps(app, 1);
    sound(app, "after the breaks");
    assert!(!alive(app, w3) && !alive(app, w4) && !alive(app, rod4) && !alive(app, hung) && !alive(app, weld), "all went");
    let said: Vec<String> = heard.borrow().iter().map(|h| format!("{} {}", h.1, h.2["joint"])).collect();
    eprintln!("STATE hostile breaks said: {said:?}");
    let e2 = app.call("joint.break", json!({"joint": w3})).expect_err("a broken weld is gone");
    assert_eq!(e2.code, codes::NOT_FOUND);
    steps(app, 3);
    sound(app, "three ticks on");
}

/// (5) A `build.BoardPoint` written on a part, or on the bench, as data (`entity.set`, or in
/// a scene file): the part is kept (or refused, or removed with a warning that says so), as a
/// Fastener that does not fit its joint is. Two ways: a part nothing holds, at the next tick;
/// a part a weld holds, when the weld breaks.
#[test]
fn a_board_point_written_on_a_part_does_not_silently_delete_it() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let bench = floor(app, -0.5, 0.5, 0.0);
    let part = spawn(app, "block", [0.0, 0.012], 1);
    let (post, rod) = beam_at(app, 0.2, 0.3, 1);
    let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": [0.2, 0.3]}));
    steps(app, 2);
    let heard = ear(app);
    let cursor = call(app, "log.tail", json!({"limit": 1}))["cursor"].clone();
    let r1 = app.call("entity.set", json!({"entity": part, "components": {"build.BoardPoint": {}}}));
    let r2 = app.call("entity.set", json!({"entity": bench, "components": {"build.BoardPoint": {}}}));
    let r3 = app.call("entity.set", json!({"entity": rod, "components": {"build.BoardPoint": {}}}));
    steps(app, 1);
    let rod_kept_while_held = alive(app, rod);
    call(app, "joint.break", json!({"joint": weld}));
    steps(app, 1);
    let warned = call(app, "log.tail", json!({"after": cursor, "level": "warn", "limit": 100}));
    let said = warned.to_string();
    let broke: Vec<String> = heard.borrow().iter().map(|h| format!("to {}: a {} b {}", h.1, h.2["a"], h.2["b"])).collect();
    eprintln!(
        "STATE board point as data: entity.set taken {:?}; part alive {}, bench alive {}, the welded rod alive while held {rod_kept_while_held} and after its weld broke {}; joint_broke {broke:?}; warnings {said}",
        [r1.is_ok(), r2.is_ok(), r3.is_ok()],
        alive(app, part),
        alive(app, bench),
        alive(app, rod)
    );
    let mut lost = Vec::new();
    for (what, e0, r) in [("a part nothing holds", part, r1), ("the bench", bench, r2), ("a part whose weld broke", rod, r3)] {
        if !(r.is_err() || alive(app, e0) || said.contains(&e0.to_string())) {
            lost.push(format!("{what} ({e0})"));
        }
    }
    assert!(lost.is_empty(), "given a build.BoardPoint as data, deleted without a word: {lost:?}");
}

/// (5) `joint.break` on every connector of a world at the limit (1 024 welds) in one tick:
/// every one breaks, both bodies hear it, nothing is left half removed; what the tick cost.
#[test]
fn joint_break_on_1024_connectors_in_one_tick() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let mut welds = Vec::new();
    for row in 0..8 {
        let y = 1.5 - 0.1 * row as f32;
        let bar = json!({
            "core.Transform2D": {"pos": [0.0, y + 0.005]},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [3.0, 0.005]}}},
        });
        let bar = ent(&call(app, "entity.spawn", json!({"name": "bar", "components": bar}))["entity"]);
        for col in 0..64 {
            let x = -2.9 + 0.09 * col as f32;
            let body = json!({
                "core.Transform2D": {"pos": [x, y - 0.0125]},
                "physics.RigidBody": {"kind": "dynamic"},
                "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.03, 0.012]}}, "density": 1000.0},
                "physics.DepthLayer": {"index": 1},
            });
            let b = ent(&call(app, "entity.spawn", json!({"name": "slab", "components": body}))["entity"]);
            for dx in [-0.02f32, 0.02] {
                welds.push(make(app, json!({"kind": "weld", "a": bar, "b": b, "at": [x + dx, y - 0.00025], "stress": {}})));
            }
        }
    }
    assert_eq!(build::connectors(&app.world), 1024);
    steps(app, 10);
    let heard = ear(app);
    for w in &welds {
        call(app, "joint.break", json!({"joint": w}));
    }
    app.perf.reset();
    steps(app, 1);
    let ms = app.perf.systems.get("joint.stress").map_or(0.0, |s| s.total_ms);
    let tick = app.perf.tick.total_ms;
    sound(app, "after 1 024 breaks");
    assert!(welds.iter().all(|w| !alive(app, *w)), "every one broke");
    assert_eq!(build::connectors(&app.world), 0);
    assert_eq!(heard.borrow().len(), 2048, "both bodies of each hear it");
    eprintln!("STATE 1024 breaks in one tick: joint.stress {ms:.2} ms of a {tick:.2} ms tick");
}

/// (5) Hostile files: kind files whose `joint.Stress` is out of range (or on a part that is no
/// tool), and scene files with a Stress out of range, a Stress on a part, a Fastener whose kind
/// does not fit its joint and a BoardPoint on a part. Each is refused with a structured error
/// or loads clean; nothing panics; nothing non-finite is stored; tidy finds nothing after.
#[test]
fn hostile_kind_files_and_scene_files() {
    let rig = Rig::Workshop;
    // The scene a beam saves.
    let mut a = engine(rig);
    let b = beam(&mut a.app, rig, 0.1, json!({"strength": 1.0}));
    steps(&mut a.app, 5);
    let saved = call(&mut a.app, "scene.save", json!({"path": "core:/scenes/beam.scene.json", "dry_run": true}))["scene"].clone();
    let names: Vec<(Entity, String)> = [b.post, b.rod, b.weld]
        .iter()
        .map(|e| (*e, call(&mut a.app, "entity.get", json!({"entity": e}))["name"].as_str().unwrap_or("").to_string()))
        .collect();
    eprintln!("STATE files: the beam's names {names:?}");
    let with = |f: &dyn Fn(&mut Value)| {
        let mut s = saved.clone();
        for ent in s["entities"].as_array_mut().unwrap() {
            f(ent);
        }
        s.to_string()
    };
    let is_weld = |e: &Value| e["components"].get("build.Fastener").is_some();
    let is_rod =
        |e: &Value| e["components"].get("build.Part").is_some() && e["components"]["physics.RigidBody"]["kind"] == json!("dynamic");
    let scenes: Vec<(&str, String)> = vec![
        (
            "hold 0",
            with(&|e| {
                if is_weld(e) {
                    e["components"]["joint.Stress"] = json!({"break_force": 1.0, "hold": 0})
                }
            }),
        ),
        (
            "break_force 1e39",
            with(&|e| {
                if is_weld(e) {
                    e["components"]["joint.Stress"] = json!({"break_force": 1e39})
                }
            }),
        ),
        (
            "a load of -1",
            with(&|e| {
                if is_weld(e) {
                    e["components"]["joint.Stress"] = json!({"break_force": 1.0, "load": {"force": -1.0, "torque": 0.0}})
                }
            }),
        ),
        (
            "bent 1e30",
            with(&|e| {
                if is_weld(e) {
                    e["components"]["joint.Stress"] = json!({"break_force": 1.0, "bent": 1e30})
                }
            }),
        ),
        (
            "a Stress on the rod",
            with(&|e| {
                if is_rod(e) {
                    e["components"]["joint.Stress"] = json!({"break_force": 1e-9, "hold": 1, "over": 1})
                }
            }),
        ),
        (
            "a weld that says slide",
            with(&|e| {
                if is_weld(e) {
                    e["components"]["build.Fastener"] = json!({"kind": "slide"})
                }
            }),
        ),
        (
            "a weld of no kind",
            with(&|e| {
                if is_weld(e) {
                    e["components"]["build.Fastener"] = json!({"kind": "glue"})
                }
            }),
        ),
        (
            "a BoardPoint on the rod",
            with(&|e| {
                if is_rod(e) {
                    e["components"]["build.BoardPoint"] = json!({})
                }
            }),
        ),
        (
            "a Stress joint to nothing",
            with(&|e| {
                if is_weld(e) {
                    e["components"]["joint.Stress"]["joint"] = json!("@nobody")
                }
            }),
        ),
    ];
    // Kind files: a screw whose Stress holds 0 ticks, an anchor item whose limit is infinite, a
    // block with a Stress. (Until stage 7 a screw item and a welder item: the screw is a
    // consumable now, a part like the block.)
    let root = tmp("joint_state_files");
    let kind = |k: &str, stress: Value| {
        let mut file = kind_file(k);
        file["components"]["joint.Stress"] = stress;
        file.to_string()
    };
    let mut files: Vec<(String, String)> = vec![
        ("prefabs/kinds/screw.prefab.json".into(), kind("screw", json!({"break_force": 1.0, "hold": 0}))),
        ("prefabs/kinds/anchor.prefab.json".into(), kind("anchor", json!({"break_force": 1e39}))),
        ("prefabs/kinds/block.prefab.json".into(), kind("block", json!({"break_force": 1e-9, "hold": 1, "over": 1}))),
    ];
    for (i, (_, s)) in scenes.iter().enumerate() {
        files.push((format!("scenes/s{i}.scene.json"), s.clone()));
    }
    let refs: Vec<(&str, String)> = files.iter().map(|(p, s)| (p.as_str(), s.clone())).collect();
    package(&root, "hostile", &refs);
    let mut e = engine_over(rig, &[&root]);
    let app = &mut e.app;
    assert_eq!(app.last_panic, None);
    let mut outcomes = Vec::new();
    for (i, (what, _)) in scenes.iter().enumerate() {
        let r = app.call("scene.load", json!({"path": format!("hostile:/scenes/s{i}.scene.json"), "clear": true}));
        let got = match &r {
            Ok(_) => {
                steps(app, 10);
                sound(app, what);
                let list = call(app, "joint.list", json!({}));
                let parts = app.world.store::<build::Part>().len();
                format!("loaded: {} connectors, {parts} parts", list["count"])
            }
            Err(e) => {
                assert!(e.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{what}: {e}");
                format!("refused: {}", &e.message[..e.message.len().min(200)])
            }
        };
        outcomes.push(format!("scene, {what}: {got}"));
    }
    // The kind files.
    for k in ["screw", "anchor", "block"] {
        let r = app.call("build.spawn", json!({"kind": k, "pos": [0.5, 0.5], "layer": 3, "force": true}));
        let got = match r {
            Ok(v) => {
                let item = ent(&v["entity"]);
                format!("spawned, with a Stress: {}", app.world.has::<Stress>(item))
            }
            Err(e) => format!("refused: {}", &e.message[..e.message.len().min(200)]),
        };
        outcomes.push(format!("kind {k}: {got}"));
    }
    steps(app, 5);
    sound(app, "the kinds");
    for o in &outcomes {
        eprintln!("STATE files: {o}");
    }
}

// ------------------------------------------------------------------------------------ (4) on every scene

/// Every root of `world` by every rule against the rules as written, and the bodies against
/// the old functions: (roots, sets of more than one body).
fn compare_all(app: &App, what: &str) -> (usize, usize) {
    let w = &app.world;
    let roots: Vec<Entity> = w.store::<Transform2D>().iter().map(|(e, _)| e).collect();
    let (mut n, mut big) = (0, 0);
    for root in roots {
        for rule in [Rule::Fastened, Rule::Carried, Rule::Bound, Rule::Tied] {
            let got = build::connected_set(w, root, rule);
            assert!(!got.cut);
            assert_eq!((got.bodies.clone(), got.connectors.clone()), reference(w, root, rule), "{what}: {root} by {rule:?}");
        }
        let connector = w.has::<Fastener>(root) || w.has::<Cable>(root) || w.has::<Anchor>(root);
        if !connector {
            assert_eq!(build::connected_set(w, root, Rule::Fastened).bodies, old_group_of(w, root), "{what}: fastened of {root}");
            let old = old_rigid_set(w, root);
            assert_eq!(build::connected_set(w, root, Rule::Tied).bodies_and_pins(w), old, "{what}: tied of {root}");
            big += usize::from(old.len() > 1);
        }
        n += 1;
    }
    (n, big)
}

/// (4) `connected_set` on every shipped scene and on the session's world at four ticks,
/// against the functions it replaced and the rules as written.
#[test]
fn connected_set_on_every_scene() {
    let mut e = engine(Rig::Workshop);
    call(&mut e.app, "assets.enable_package", json!({"id": "test_mod", "enabled": true}));
    for _ in 0..50 {
        e.frame(DT);
    }
    for scene in ["core:/scenes/workshop.scene.json", "core:/scenes/sandbox.scene.json", "test_mod:/scenes/mod_demo.scene.json"] {
        call(&mut e.app, "scene.load", json!({"path": scene, "clear": true}));
        steps(&mut e.app, 30);
        let (n, big) = compare_all(&e.app, scene);
        eprintln!("STATE connected_set, {scene}: {n} roots, {big} sets of more than one body");
    }
    let scripts = script_package("scenes");
    let mut e = engine_with(Rig::Workshop, &[packages(), scripts], "off");
    let plan = session(&mut e.app, Rig::Workshop);
    for to in [1u64, 40, 115, 200] {
        run_plan(&mut e, &plan, to, false, |_| {});
        let (n, big) = compare_all(&e.app, &format!("the session at tick {to}"));
        eprintln!("STATE connected_set, the session at tick {to}: {n} roots, {big} sets of more than one body");
    }
}

// ------------------------------------------------------------------------------------ (6) cost

fn system_ms(app: &App, name: &str) -> f64 {
    app.perf.systems.get(name).map_or(0.0, |s| s.total_ms)
}

/// Per tick over `ticks`: (joint.stress, build.prepare, build.follow, the tick) in ms, the
/// best of three runs.
fn per_tick(e: &mut Engine, ticks: u64) -> [f64; 4] {
    let mut best = [f64::MAX; 4];
    for _ in 0..3 {
        e.app.perf.reset();
        steps(&mut e.app, ticks);
        let t = ticks as f64;
        let now = [
            system_ms(&e.app, "joint.stress") / t,
            system_ms(&e.app, "build.prepare") / t,
            system_ms(&e.app, "build.follow") / t,
            e.app.perf.tick.total_ms / t,
        ];
        for i in 0..4 {
            best[i] = best[i].min(now[i]);
        }
    }
    best
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn time_ms(reps: usize, mut f: impl FnMut()) -> f64 {
    median(
        (0..reps)
            .map(|_| {
                let t = std::time::Instant::now();
                f();
                t.elapsed().as_secs_f64() * 1e3
            })
            .collect(),
    )
}

/// A paused engine with the workshop's start scene (tests/perf.rs `engine(None)`).
fn workshop_engine() -> Engine {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=error", &format!("--packages={}", packages().display())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2
            && !e.app.world.find_by_name("bench").is_empty()
            && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0)
        {
            break;
        }
    }
    e
}

/// (6) What the stage costs, by the per-system clock: `joint.stress` with no Stress (the
/// rover and the rope scenes of tests/perf.rs) and with 500 stressed welds awake and asleep,
/// against the bounds of docs/systems/joint.md; `connected_set` on a chain of 1 024 and a
/// star; a layer change of a 200-part assembly, and the functions it replaced on it; 100
/// connectors breaking in one tick.
#[test]
fn what_the_stage_costs() {
    let mut out = Vec::new();
    // The rover on the marble pile.
    {
        let mut e = workshop_engine();
        let app = &mut e.app;
        steps(app, 90);
        for row in 0..3 {
            for i in 0..29 - (row % 2) {
                let at = [-0.238 + 0.0165 * i as f32 + (row % 2) as f32 * 0.00825, 0.012 + 0.02 * row as f32];
                spawn(app, "marble", at, 3);
            }
        }
        steps(app, 150);
        let at = [-0.12, 0.085];
        spawn(app, "rod_11", at, 2);
        let mut pins = Vec::new();
        for dx in [-0.05, 0.05] {
            let axle = [at[0] + dx, at[1]];
            let item = spawn(app, "motor", axle, 3);
            let wheel = spawn(app, "wheel", axle, 4);
            let pin = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
            call(app, "build.snap", json!({"entity": wheel, "delta": -1}));
            pins.push(pin);
        }
        steps(app, 60);
        for pin in pins {
            call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": -5.0, "max_torque": 0.02}));
        }
        let r = per_tick(&mut e, 60);
        out.push(format!(
            "rover (no Stress): joint.stress {:.4} ms, build.prepare {:.4} ms, build.follow {:.4} ms of a {:.3} ms tick",
            r[0], r[1], r[2], r[3]
        ));
        assert!(r[0] < 0.02, "joint.stress with no Stress in the rover scene: {:.4} ms", r[0]);
    }
    // 85 ropes.
    {
        let mut e = engine(Rig::Workshop);
        let app = &mut e.app;
        let path = packages().join("core/scenes/workshop.scene.json");
        let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        call(app, "physics.settings", scene["resources"]["physics.Settings"].clone());
        floor(app, -0.5, 0.5, 0.0);
        for i in 0..85 {
            let (col, layer, row) = (i % 7, (i / 7) % 8, i / 56);
            let at = [-0.36 + 0.12 * col as f32, 0.01 + 0.012 * row as f32];
            call(app, "build.spawn", json!({"kind": "rope", "pos": at, "layer": layer}));
        }
        steps(app, 1);
        // The fastener passes of `tidy` before the stage and now (what differs between them;
        // the cables and the pins are looked at the same way in both).
        let w = &app.world;
        let before = time_ms(50, || {
            let dead: Vec<Entity> = build::fasteners(w).into_iter().filter(|f| !w.is_alive(f.2) || !w.is_alive(f.3)).map(|f| f.0).collect();
            let no_joint: Vec<Entity> = w.store::<Fastener>().iter().map(|(e, _)| e).filter(|e| !w.has::<Joint>(*e)).collect();
            assert!(dead.is_empty() && no_joint.is_empty());
        });
        let now = time_ms(50, || {
            let joints = w.store::<Joint>();
            let (mut broken, mut gone) = (Vec::new(), Vec::new());
            for (j, f) in w.store::<Fastener>().iter() {
                match joints.get(j) {
                    Some(joint) if joint.a != joint.b && f.kind.fits(&joint.kind) => {
                        if !w.is_alive(joint.a) || !w.is_alive(joint.b) {
                            gone.push(j);
                        }
                    }
                    _ => broken.push(j),
                }
            }
            assert!(broken.is_empty() && gone.is_empty());
        });
        out.push(format!("85 ropes: tidy's fastener passes, as before the stage {before:.4} ms, now {now:.4} ms"));
        let r = per_tick(&mut e, 30);
        out.push(format!(
            "85 ropes (no Stress): joint.stress {:.4} ms, build.prepare {:.4} ms, build.follow {:.4} ms of a {:.3} ms tick",
            r[0], r[1], r[2], r[3]
        ));
        assert!(r[0] < 0.02, "joint.stress with no Stress in the rope scene: {:.4} ms", r[0]);
    }
    // 500 stressed welds, awake and asleep.
    {
        let mut e = engine(Rig::Workshop);
        let (_, blocks) = hanging(&mut e.app, 500, json!({"strength": 10.0}));
        let mut t = 0;
        while !blocks.iter().all(|b| sleeping(&e.app, *b)) {
            steps(&mut e.app, 10);
            t += 10;
            assert!(t < 2000);
        }
        let asleep = per_tick(&mut e, 60);
        for b in &blocks {
            keep_awake(&mut e.app, *b);
        }
        steps(&mut e.app, 5);
        let awake = per_tick(&mut e, 60);
        out.push(format!("500 stressed welds asleep: joint.stress {:.4} ms of a {:.3} ms tick (bound 0.6 ms)", asleep[0], asleep[3]));
        out.push(format!("500 stressed welds awake: joint.stress {:.4} ms of a {:.3} ms tick (bound 1.0 ms and 15 %)", awake[0], awake[3]));
        assert!(asleep[0] < 0.6 && awake[0] < 1.0 && awake[0] < 0.15 * awake[3], "{out:#?}");
    }
    // connected_set on a chain of 1 024 connectors and on a star of 1 024.
    {
        let mut e = engine(Rig::Workshop);
        let app = &mut e.app;
        let chain: Vec<Entity> = (0..1025).map(|_| raw_body(app, true)).collect();
        for w in chain.windows(2) {
            raw_fastener(app, FastenerKind::Weld, w[0], w[1]);
        }
        let w = &app.world;
        let ms = time_ms(20, || drop(build::connected_set(w, chain[0], Rule::Tied)));
        let old = time_ms(5, || drop((old_group_of(w, chain[0]), old_rigid_set(w, chain[0]))));
        out.push(format!("connected_set, a chain of 1 025 bodies and 1 024 welds: {ms:.2} ms (group_of + rigid_set on it: {old:.2} ms)"));
        let mut e = engine(Rig::Workshop);
        let app = &mut e.app;
        let hub = raw_body(app, true);
        let leaves: Vec<Entity> = (0..1024).map(|_| raw_body(app, true)).collect();
        for l in &leaves {
            raw_fastener(app, FastenerKind::Bolt, hub, *l);
        }
        let w = &app.world;
        let ms = time_ms(20, || drop(build::connected_set(w, hub, Rule::Tied)));
        let leaf = time_ms(20, || drop(build::connected_set(w, leaves[500], Rule::Tied)));
        let old = time_ms(5, || drop((old_group_of(w, hub), old_rigid_set(w, hub))));
        out.push(format!(
            "connected_set, a star of 1 024 bolts: from the hub {ms:.2} ms, from a leaf {leaf:.2} ms (group_of + rigid_set: {old:.2} ms)"
        ));
    }
    // A layer change of a 200-part assembly: 200 blocks welded in a row.
    {
        let mut e = engine(Rig::Workshop);
        let app = &mut e.app;
        floor(app, -2.6, 2.6, 0.0);
        let blocks: Vec<Entity> = (0..200).map(|i| spawn(app, "block", [-2.44 + 0.0245 * i as f32, 0.012], 1)).collect();
        for (i, w) in blocks.windows(2).enumerate() {
            make(app, json!({"kind": "weld", "a": w[0], "b": w[1], "at": [-2.44 + 0.0245 * i as f32 + 0.01225, 0.012]}));
        }
        steps(app, 5);
        let wr = &app.world;
        let set = time_ms(20, || drop(build::connected_set(wr, blocks[0], Rule::Carried)));
        let old = time_ms(10, || drop((old_group_of(wr, blocks[0]), old_rigid_set(wr, blocks[0]))));
        let mut snaps = Vec::new();
        for i in 0..6 {
            let t = std::time::Instant::now();
            let r = call(app, "build.snap", json!({"entity": blocks[0], "delta": if i % 2 == 0 { 1 } else { -1 }}));
            snaps.push(t.elapsed().as_secs_f64() * 1e3);
            assert!(r.to_string().contains(&blocks[199].to_string()), "the whole row moves");
        }
        out.push(format!(
            "a layer change of 200 welded blocks: build.snap {:.2} ms; connected_set (carried) {set:.3} ms, group_of + rigid_set {old:.3} ms",
            median(snaps)
        ));
    }
    // 100 connectors breaking in one tick.
    {
        let mut e = engine(Rig::Workshop);
        let (welds, blocks) = hanging(&mut e.app, 100, json!({"strength": 10.0}));
        for b in &blocks {
            keep_awake(&mut e.app, *b);
        }
        steps(&mut e.app, 10);
        let calm = per_tick(&mut e, 10);
        for w in &welds {
            call(&mut e.app, "joint.break", json!({"joint": w}));
        }
        e.app.perf.reset();
        steps(&mut e.app, 1);
        let (ms, tick) = (system_ms(&e.app, "joint.stress"), e.app.perf.tick.total_ms);
        sound(&mut e.app, "100 breaks");
        out.push(format!(
            "100 welds broken in one tick: joint.stress {ms:.2} ms of a {tick:.2} ms tick (a tick before: joint.stress {:.3} of {:.2} ms)",
            calm[0], calm[3]
        ));
    }
    for o in &out {
        eprintln!("STATE cost: {o}");
    }
}
