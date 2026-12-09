//! What a player sees and hears of the effects in the workshop (docs/systems/effect.md): where
//! the particles of a hit are drawn, a glow that stays on the part it burns on and is steady,
//! frames at any rate, streams on parts that turn, the levels of loops against hits, pause and
//! resume; and, on headless Metal (macOS), the pictures: layers in front of and behind each
//! other, the workshop's own camera, two runs that draw the same pixels.
//!
//! Most tests print the numbers the document quotes (`--nocapture`). With `GV_LOOK_DIR` set
//! the picture tests also write what they judged there.
use gravivarg::effect::particles;
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_render::{Sprite, SpriteBlend, SpriteShape};
use std::path::PathBuf;

/// A frame of a paused engine.
const DT: f64 = 1.0 / 60.0;
/// The length of a tick as the world has it (an f32): a frame of exactly this runs one tick.
const TICK: f64 = (1.0f32 / 60.0) as f64;
const RATE: usize = 48_000;
const FRAME: usize = RATE / 60;

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a count: {v}"))
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}"))
}

/// A paused engine with the workshop loaded and settled (120 ticks), as the game sets it up.
fn workshop_in(mode: &str) -> Engine {
    let args: Vec<String> =
        [&format!("--mode={mode}"), "--audio=off", "--paused", "--log=off", &format!("--packages={}", packages().display())]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    #[cfg(target_os = "macos")]
    if mode == "headless" {
        e.start_headless_gpu();
        assert!(e.gfx.is_some(), "headless Metal");
    }
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0);
    step(&mut e.app, 120);
    e
}

fn workshop() -> Engine {
    workshop_in("nogpu")
}

fn spawn(app: &mut App, kind: &str, pos: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": pos, "layer": layer}))["entity"])
}

fn throw(app: &mut App, e: Entity, linvel: [f32; 2]) {
    call(app, "entity.set", json!({"entity": e, "components": {"physics.Velocity": {"linvel": linvel, "angvel": 0.0}}}));
}

#[allow(dead_code)]
fn fix(app: &mut App, e: Entity) {
    call(app, "entity.patch", json!({"entity": e, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
}

/// A thing that only has a place, a depth layer and a stream.
fn streamer(app: &mut App, name: &str, pos: [f32; 2], layer: i32, stream: Value) -> Entity {
    let c = json!({"core.Transform2D": {"pos": pos, "rot": 0.0}, "physics.DepthLayer": {"index": layer}, "effect.Stream": stream});
    ent(&call(app, "entity.spawn", json!({"name": name, "components": c}))["entity"])
}

fn pos_of(app: &mut App, e: Entity) -> [f32; 2] {
    let t = call(app, "entity.get", json!({"entity": e}))["components"]["core.Transform2D"].clone();
    [f(&t["pos"][0]), f(&t["pos"][1])]
}

fn rot_of(app: &mut App, e: Entity) -> f32 {
    f(&call(app, "entity.get", json!({"entity": e}))["components"]["core.Transform2D"]["rot"])
}

/// The bursts `effect.recent` lists after `after`.
fn bursts_after(app: &mut App, after: u64) -> Vec<Value> {
    call(app, "effect.recent", json!({"limit": 256, "after": after}))["bursts"].as_array().unwrap().clone()
}

fn next_burst(app: &mut App) -> u64 {
    u(&call(app, "effect.recent", json!({"limit": 1}))["next"])
}

/// The arc's core: its small white-blue puff, far over 1 (the smoke is grey, the sparks are
/// sparks).
fn is_core(sp: &Sprite) -> bool {
    sp.shape == SpriteShape::Puff && sp.blend == SpriteBlend::Add && sp.color[2] > 2.0
}

/// The arc's halo: its wide blue puff.
fn is_halo(sp: &Sprite) -> bool {
    sp.shape == SpriteShape::Puff && sp.color[2] > 0.9 && sp.color[2] < 2.0 && sp.color[0] < 0.5 && sp.half_width > 0.008
}

// ------------------------------------------------------------------------------------ findings: where things are drawn

/// A hit on the bench is two bursts at one contact, and both are on the depth layer of the
/// part that hit: the bench has no `physics.DepthLayer` of its own, and its dust (all a soft
/// hit shows) is not left behind on layer 0. Every sprite of the hit is on that layer: half a
/// layer in front of its plane, or as far behind it (the dust and the sparks, which come out
/// from behind the part).
#[test]
fn the_dust_of_the_bench_is_on_the_layer_of_the_hit() {
    let mut e = workshop();
    let app = &mut e.app;
    let mut wrong = Vec::new();
    for layer in [1, 2, 3] {
        let before = next_burst(app);
        let part = spawn(app, "weight", [-0.2 + 0.03 * layer as f32, 0.05], layer);
        throw(app, part, [0.0, -0.6]);
        let mut hit = Vec::new();
        for _ in 0..30 {
            step(app, 1);
            hit = bursts_after(app, before).into_iter().filter(|b| b["source"] == "impact").collect();
            if !hit.is_empty() {
                break;
            }
        }
        assert_eq!(hit.len(), 2, "the weight hits the bench once: two bursts: {hit:?}");
        for b in &hit {
            eprintln!(
                "part on layer {layer}: {} of {} on layer {} ({} particles)",
                s(&b["effect"]),
                b["entity"],
                b["layer"],
                b["particles"]
            );
            if b["layer"].as_i64() != Some(i64::from(layer)) {
                wrong.push(format!("{} of a hit on layer {layer} is drawn on layer {}", s(&b["effect"]), b["layer"]));
            }
        }
        // and the sprites of the hit: all of them half a layer from the plane of the hit's
        // layer, and the dust behind it
        let z = gravivarg::build::layer_z(layer);
        let x = -0.2 + 0.03 * layer as f32;
        let sprites: Vec<Sprite> = particles::sprites(app).into_iter().filter(|sp| (sp.pos[0] - x).abs() < 0.012).collect();
        assert!(sprites.len() >= 4, "the hit is seen: {}", sprites.len());
        let off: Vec<f32> =
            sprites.iter().filter(|sp| ((sp.pos[2] - z).abs() - particles::Z_OFFSET).abs() > 1e-5).map(|sp| sp.pos[2]).collect();
        if !off.is_empty() {
            wrong.push(format!("{} sprites of the hit on layer {layer} (z {z:.3}) are at z {:.3}", off.len(), off[0]));
        }
        let dust = sprites.iter().filter(|sp| sp.shape == SpriteShape::Puff);
        assert!(dust.clone().count() >= 2 && dust.clone().all(|sp| sp.pos[2] < z), "the dust is behind the part that hit");
    }
    assert!(wrong.is_empty(), "what a hit on the bench throws up belongs to the layer of the hit:\n  {}", wrong.join("\n  "));
}

/// The glow of an arc is on the part it burns on in every frame, between two ticks too: its
/// stream holds it where the frame draws the entity (the pose `render.extract` draws the part
/// at), not where the entity was at the end of a tick. (As particles of the emissions it
/// trailed a part at 0.3 m/s by up to 5 mm and jumped at every tick.)
#[test]
fn the_glow_of_an_arc_stays_on_a_part_that_moves() {
    let mut e = workshop();
    let app = &mut e.app;
    const SPEED: f32 = 0.3;
    let part = spawn(app, "weight", [-0.2, 0.2], 2);
    call(app, "entity.patch", json!({"entity": part, "component": "physics.RigidBody", "pointer": "/gravity_scale", "value": 0.0}));
    throw(app, part, [SPEED, 0.0]);
    call(app, "entity.set", json!({"entity": part, "components": {"effect.Stream": {"effect": "arc", "on": true, "rate": 60.0}}}));
    call(app, "sim.resume", json!({}));
    let (mut prev, mut cur) = (pos_of(&mut e.app, part), pos_of(&mut e.app, part));
    let mut tick = e.app.world.tick;
    // (alpha, how far the nearest core is behind the part as the frame draws it, mm)
    let mut seen: Vec<(f32, f32)> = Vec::new();
    for i in 0..4 * 50 {
        assert_eq!(e.frame(TICK / 4.0), Step::Continue);
        if e.app.world.tick != tick {
            assert_eq!(e.app.world.tick, tick + 1);
            tick = e.app.world.tick;
            prev = cur;
            cur = pos_of(&mut e.app, part);
        }
        if i < 4 * 12 {
            continue;
        }
        let alpha = e.app.alpha();
        let drawn = prev[0] + (cur[0] - prev[0]) * alpha;
        let cores: Vec<f32> = particles::sprites(&e.app).iter().filter(|sp| is_core(sp)).map(|sp| sp.pos[0]).collect();
        assert!(!cores.is_empty(), "an arc at 60 a second has a core in every frame (alpha {alpha})");
        let behind = cores.iter().map(|x| drawn - x).fold(f32::MAX, |m, d| if d.abs() < m.abs() { d } else { m });
        seen.push((alpha, behind * 1000.0));
    }
    let way = (cur[0] - prev[0]) * 1000.0;
    assert!((way - SPEED / 60.0 * 1000.0).abs() < 0.05, "the part moves {way} mm a tick");
    for q in 0..4 {
        let at: Vec<f32> = seen.iter().filter(|(a, _)| ((a * 4.0).round() as i32).rem_euclid(4) == q).map(|(_, d)| *d).collect();
        let (lo, hi) = at.iter().fold((f32::MAX, f32::MIN), |(lo, hi), d| (lo.min(*d), hi.max(*d)));
        eprintln!("frames near alpha {:.2}: the glow is {lo:.2}..{hi:.2} mm behind the part ({} frames)", q as f32 / 4.0, at.len());
    }
    let (least, most) = seen.iter().fold((f32::MAX, f32::MIN), |(lo, hi), (_, d)| (lo.min(*d), hi.max(*d)));
    eprintln!("the part moves {way:.2} mm a tick at {SPEED} m/s; the glow's core is 8 mm across; it trails by {least:.2}..{most:.2} mm");
    // On the part: within a hundredth of a millimetre in every frame.
    assert!(
        most.abs() <= 0.01 && least.abs() <= 0.01,
        "the glow of an arc on a part moving at {SPEED} m/s trails it by {least:.2}..{most:.2} mm, changing with the phase of the frame \
         (a tick moves the part {way:.2} mm)"
    );
}

/// The glow of an arc is steady: what its stream holds is the same in every frame, paused and
/// running, at every phase of a tick, and at any `rate` (the rate is how often it throws
/// sparks and smoke; a stream at rate 0 glows too). Off, it is gone in the next frame.
#[test]
fn the_glow_of_an_arc_is_steady() {
    let mut e = workshop();
    let rates = [60.0f32, 20.0, 1.0, 0.0];
    let welds: Vec<Entity> = rates
        .iter()
        .enumerate()
        .map(|(i, rate)| streamer(&mut e.app, "weld", [-0.1 + 0.07 * i as f32, 0.2], 1, json!({"effect": "arc", "on": true, "rate": rate})))
        .collect();
    // The light of each glow in a frame: (its halo sprites, their alphas added up, its cores).
    let light = |app: &App| -> Vec<(usize, f32, usize)> {
        let sprites = particles::sprites(app);
        (0..rates.len())
            .map(|i| {
                let here = |sp: &&Sprite| (sp.pos[0] - (-0.1 + 0.07 * i as f32)).abs() < 1e-4 && (sp.pos[1] - 0.2).abs() < 1e-4;
                let halo: Vec<&Sprite> = sprites.iter().filter(|sp| is_halo(sp)).filter(here).collect();
                (halo.len(), halo.iter().map(|sp| sp.color[3]).sum(), sprites.iter().filter(|sp| is_core(sp)).filter(here).count())
            })
            .collect()
    };
    // Before any tick: a stream that is on glows in the first frame.
    let first = light(&e.app);
    assert!(first.iter().all(|l| *l == first[0]) && first[0].0 == 2 && first[0].1 > 0.5 && first[0].2 == 1, "{first:?}");
    // paused: the pictures an agent steps through (alpha 1)
    for _ in 0..60 {
        step(&mut e.app, 1);
        assert_eq!(light(&e.app), first, "tick {}", e.app.world.tick);
    }
    // running: frames at four phases of a tick
    call(&mut e.app, "sim.resume", json!({}));
    for _ in 0..4 * 60 {
        assert_eq!(e.frame(TICK / 4.0), Step::Continue);
        assert_eq!(light(&e.app), first, "alpha {}", e.app.alpha());
    }
    eprintln!(
        "the glow of an arc at rates {rates:?}: {} halo sprites (alpha {:.2} together) and {} core in every frame",
        first[0].0, first[0].1, first[0].2
    );
    // Off: gone in the next frame, whatever the simulation does.
    call(&mut e.app, "entity.patch", json!({"entity": welds[0], "component": "effect.Stream", "pointer": "/on", "value": false}));
    let after = light(&e.app);
    assert_eq!((after[0], after[1]), ((0, 0.0, 0), first[1]), "{after:?}");
    // What the emissions of a stream throw is the sparks and the smoke, never the glow; the
    // frames count what is held.
    let st = call(&mut e.app, "effect.stats", json!({}));
    assert!(particles::live(&e.app).iter().all(|r| r.streamed && r.made == 3), "an emission: a puff of smoke and two sparks");
    assert_eq!(st["particles"]["held"], 0, "no renderer: no frame fed anything: {st}");
}

// ------------------------------------------------------------------------------------ checks: time

/// A spark appears in the frame that shows the part at the surface, not before and not a
/// frame late: frames at four phases of a tick around a marble's hit.
#[test]
fn a_spark_appears_with_the_visible_contact() {
    let mut e = workshop();
    let app = &mut e.app;
    let marble = spawn(app, "marble", [-0.2, 0.04], 2);
    throw(app, marble, [0.0, -1.2]);
    call(app, "sim.resume", json!({}));
    let (mut prev, mut cur) = (pos_of(&mut e.app, marble), pos_of(&mut e.app, marble));
    let mut tick = e.app.world.tick;
    // (alpha, how far the drawn marble's lowest point is above the bench, mm; sprites of the hit)
    let mut frames: Vec<(f32, f32, usize)> = Vec::new();
    for _ in 0..4 * 12 {
        assert_eq!(e.frame(TICK / 4.0), Step::Continue);
        if e.app.world.tick != tick {
            tick = e.app.world.tick;
            prev = cur;
            cur = pos_of(&mut e.app, marble);
        }
        let alpha = e.app.alpha();
        let y = prev[1] + (cur[1] - prev[1]) * alpha;
        let n = particles::sprites(&e.app).iter().filter(|sp| (sp.pos[0] + 0.2).abs() < 0.04 && sp.pos[1] < 0.05).count();
        frames.push((alpha, (y - 0.008) * 1000.0, n));
    }
    for (alpha, gap, n) in &frames {
        eprintln!("alpha {alpha:.2}: the marble is drawn {gap:6.2} mm above the bench, {n} sprites of the hit");
    }
    let first = frames.iter().position(|(_, _, n)| *n > 0).expect("the hit is seen");
    assert!(frames[first].1 < 0.5, "the first frame with a spark shows the marble on the bench: {:?}", frames[first]);
    assert!(frames[first - 1].1 > 0.5, "and the frame before it showed the marble still in the air: {:?}", frames[first - 1]);
    assert!(frames[..first].iter().all(|(_, _, n)| *n == 0));
}

/// The motion of what is seen does not depend on how often it is looked at: frames at 15, 30,
/// 60 and 144 a second draw every particle where a paused engine at the same tick and alpha
/// puts it.
#[test]
fn frames_at_any_rate_show_the_same_motion() {
    let session = |e: &mut Engine| {
        let app = &mut e.app;
        streamer(app, "weld", [0.1, 0.1], 1, json!({"effect": "arc", "on": true, "rate": 60.0, "dir": [0.4, 1.0]}));
        let marble = spawn(app, "marble", [-0.1, 0.05], 2);
        throw(app, marble, [0.0, -1.4]);
        let victim = spawn(app, "block", [0.0, 0.1], 1);
        call(app, "body.destroy", json!({"entity": victim}));
    };
    // the reference: stepped while paused, a list for every tick
    let mut reference = workshop();
    session(&mut reference);
    let bits = |sprites: &[Sprite]| -> Vec<[u32; 8]> {
        sprites
            .iter()
            .map(|sp| {
                [
                    sp.pos[0].to_bits(),
                    sp.pos[1].to_bits(),
                    sp.pos[2].to_bits(),
                    sp.half_length.to_bits(),
                    sp.half_width.to_bits(),
                    sp.color[3].to_bits(),
                    sp.color[0].to_bits(),
                    sp.axis.map_or(0, |a| a[0].to_bits() ^ a[1].to_bits().rotate_left(7)),
                ]
            })
            .collect()
    };
    for fps in [15.0f64, 30.0, 60.0, 144.0] {
        let mut e = workshop();
        session(&mut e);
        let mut r = workshop();
        session(&mut r);
        call(&mut e.app, "sim.resume", json!({}));
        let (mut compared, mut sprites) = (0, 0);
        for _ in 0..(fps as usize) {
            assert_eq!(e.frame(1.0 / fps), Step::Continue);
            let (tick, alpha) = (e.app.world.tick, e.app.alpha());
            while r.app.world.tick < tick {
                step(&mut r.app, 1);
            }
            assert_eq!(r.app.world.tick, tick, "frames of {fps} a second never run more ticks than the reference can follow");
            let clock = particles::Clock { time: tick as f64 - 1.0 + f64::from(alpha), ..particles::clock(&r.app) };
            let (live, paused) = (particles::sprites(&e.app), particles::sprites_at(&r.app, &clock));
            assert_eq!(bits(&live), bits(&paused), "{fps} frames a second, tick {tick}, alpha {alpha}");
            compared += 1;
            sprites += live.len();
        }
        assert_eq!(e.app.state_hash_hex(), {
            while r.app.world.tick < e.app.world.tick {
                step(&mut r.app, 1);
            }
            r.app.state_hash_hex()
        });
        eprintln!(
            "{fps} frames a second: {compared} frames, {sprites} sprites, each where the paused engine has it; tick {}",
            e.app.world.tick
        );
        assert!(sprites > 500);
    }
}

// ------------------------------------------------------------------------------------ checks: streams

/// An arc on a part that turns: every emission is at the part's pose, its direction turned
/// with the part; the sparks leave within the recipe's spread of that direction; the smoke
/// rises. Switched off and on from the API and from Luau.
#[test]
fn an_arc_on_a_part_that_turns_and_is_switched() {
    let mut e = workshop();
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.0, 0.2], 2);
    call(app, "entity.patch", json!({"entity": gear, "component": "physics.RigidBody", "pointer": "/gravity_scale", "value": 0.0}));
    call(app, "entity.set", json!({"entity": gear, "components": {"physics.Velocity": {"linvel": [0.0, 0.0], "angvel": 3.0}}}));
    let stream = json!({"effect": "arc", "on": true, "rate": 60.0, "offset": [0.015, 0.0], "dir": [1.0, 0.0]});
    call(app, "entity.set", json!({"entity": gear, "components": {"effect.Stream": stream}}));
    let mut worst_place = 0.0f32;
    let mut worst_dir = 0.0f32;
    for _ in 0..40 {
        step(app, 1);
        let (p, rot) = (pos_of(app, gear), rot_of(app, gear));
        let (sin, cos) = rot.sin_cos();
        let live = particles::live(app);
        let newest = live.iter().filter(|r| r.streamed).max_by_key(|r| r.born).expect("a record a tick");
        assert_eq!(newest.born, app.world.tick);
        let want = [p[0] + 0.015 * cos, p[1] + 0.015 * sin];
        worst_place = worst_place.max((newest.pos[0] - want[0]).hypot(newest.pos[1] - want[1]));
        worst_dir = worst_dir.max((newest.dir[0] - cos).hypot(newest.dir[1] - sin));
        assert_eq!(newest.layer, 2);
        // the sparks (spread 1.3 rad) leave within 0.65 rad of the direction
        let (index, sparks) = newest.particles.iter().enumerate().find(|(_, p)| p.shape == gravivarg::effect::Shape::Spark).unwrap();
        for i in 0..2 {
            let l = particles::launch(sparks, index, newest.seed, i, newest.dir);
            let along = (l.v0[0] * newest.dir[0] + l.v0[1] * newest.dir[1]) / l.v0[0].hypot(l.v0[1]);
            assert!(along >= (0.65f32).cos() - 1e-4, "a spark leaves {:.2} rad off the stream's direction", along.acos());
        }
    }
    eprintln!(
        "40 ticks of a gear at 3 rad/s: the emission is within {:.4} mm of the offset point, its direction within {worst_dir:.5}",
        worst_place * 1000.0
    );
    assert!(worst_place < 1e-5 && worst_dir < 1e-4);
    assert!((rot_of(app, gear) - 3.0 * 40.0 / 60.0).abs() < 0.02, "the gear turned");
    // The smoke rises: the oldest smoke puffs (grey, alpha blended) are above the newest.
    let smoke: Vec<Sprite> =
        particles::sprites(app).into_iter().filter(|sp| sp.blend == SpriteBlend::Alpha && sp.shape == SpriteShape::Puff).collect();
    let (old, new): (Vec<&Sprite>, Vec<&Sprite>) = smoke.iter().partition(|sp| sp.half_length > 0.006);
    let mean = |v: &[&Sprite]| v.iter().map(|sp| sp.pos[1]).sum::<f32>() / v.len().max(1) as f32;
    eprintln!("smoke: {} puffs; the grown ones are at y {:.4}, the new ones at {:.4}", smoke.len(), mean(&old), mean(&new));
    assert!(old.len() > 5 && new.len() > 5 && mean(&old) > mean(&new) + 0.004, "the smoke rises");

    // Off from the API: no more emissions; on from Luau: they come back.
    let emissions = |app: &mut App| u(&call(app, "effect.streams", json!({"entity": gear}))["streams"][0]["emissions"]);
    call(app, "entity.patch", json!({"entity": gear, "component": "effect.Stream", "pointer": "/on", "value": false}));
    let n0 = emissions(app);
    step(app, 30);
    assert_eq!(emissions(app), n0, "off: nothing is emitted");
    let glow = |app: &App| particles::sprites(app).iter().filter(|sp| is_core(sp)).count();
    assert_eq!(glow(app), 0, "and the glow is gone");
    let lua = |on: bool| {
        format!("gv.call('entity.patch', {{entity = '{gear}', component = 'effect.Stream', pointer = '/on', value = {on}}})\nreturn true")
    };
    let r = call(app, "script.eval", json!({"code": lua(true)}));
    eprintln!("switched on from Luau: {r}");
    assert_eq!(glow(app), 1, "the glow is back in the frame that sees the stream on");
    step(app, 30);
    assert_eq!(emissions(app), n0 + 30, "on again from Luau");
    assert_eq!(glow(app), 1);
    call(app, "script.eval", json!({"code": lua(false)}));
    step(app, 30);
    assert_eq!((emissions(app), glow(app)), (n0 + 30, 0), "and off from Luau");
}

/// Rates from 1 to 60: how many emissions; and the glow, which the stream holds, is lit in
/// every picture at every rate (as particles of the emissions it was a strobe under 30 a
/// second: lit in 80 of 120 pictures at 20, in 4 at 1).
#[test]
fn rates_from_1_to_60() {
    let mut e = workshop();
    let app = &mut e.app;
    let rates = [1.0f32, 5.0, 10.0, 20.0, 30.0, 45.0, 60.0];
    let ents: Vec<Entity> = rates
        .iter()
        .enumerate()
        .map(|(i, r)| streamer(app, "s", [-0.21 + 0.07 * i as f32, 0.2], 1, json!({"effect": "arc", "on": true, "rate": r})))
        .collect();
    let mut lit = vec![0u32; rates.len()];
    step(app, 60);
    for _ in 0..120 {
        step(app, 1);
        let sprites = particles::sprites(app);
        for (i, n) in lit.iter_mut().enumerate() {
            let x = -0.21 + 0.07 * i as f32;
            *n += u32::from(sprites.iter().any(|sp| is_core(sp) && (sp.pos[0] - x).abs() < 0.01));
        }
    }
    for (i, r) in rates.iter().enumerate() {
        let n = u(&call(app, "effect.streams", json!({"entity": ents[i]}))["streams"][0]["emissions"]);
        eprintln!("rate {r:>4}: {n} emissions in 180 ticks (3 s); the core is lit in {} of 120 paused pictures", lit[i]);
        assert!((n as f32 - r * 3.0).abs() <= 1.0, "rate {r}: {n}");
    }
    assert_eq!(lit, vec![120; rates.len()], "the core is lit in every picture at every rate");
}

/// What a hit throws stays on the open side of the surface it hit, for as long as it is seen:
/// above the bench for six parts thrown at it, inside the left board for a weight thrown at it.
#[test]
fn what_a_hit_throws_stays_on_its_side_of_the_surface() {
    let mut e = workshop();
    let app = &mut e.app;
    let before = next_burst(app);
    for (i, kind) in ["weight", "anchor", "gear_12", "wheel", "block", "marble"].iter().enumerate() {
        let p = spawn(app, kind, [-0.1 + 0.04 * i as f32, 0.05], 2);
        throw(app, p, [0.0, -1.6]);
    }
    let side = spawn(app, "weight", [-0.2, 0.22], 3);
    call(app, "entity.patch", json!({"entity": side, "component": "physics.RigidBody", "pointer": "/gravity_scale", "value": 0.0}));
    throw(app, side, [-1.6, 0.0]);
    let (mut wall, mut seen_bench, mut seen_wall, mut lowest, mut leftmost) = (None, 0usize, 0usize, f32::MAX, f32::MAX);
    for _ in 0..80 {
        step(app, 1);
        if wall.is_none() {
            wall = bursts_after(app, before)
                .into_iter()
                .find(|b| b["source"] == "impact" && f(&b["pos"][1]) > 0.15)
                .map(|b| (f(&b["pos"][0]), [f(&b["dir"][0]), f(&b["dir"][1])]));
        }
        for sp in particles::sprites(app) {
            if sp.pos[1] > 0.15 && sp.pos[0] < -0.15 {
                seen_wall += 1;
                leftmost = leftmost.min(sp.pos[0]);
            } else if sp.pos[1] < 0.12 {
                seen_bench += 1;
                lowest = lowest.min(sp.pos[1]);
            }
        }
    }
    let (wall_x, wall_dir) = wall.expect("the weight hits the left board");
    eprintln!(
        "{seen_bench} sprites of six hits on the bench over 80 ticks: the lowest centre is at y {:.3} mm; {seen_wall} of a hit on the left board (at x {wall_x:.4}, direction {wall_dir:?}): the leftmost is {:.3} mm inside it",
        lowest * 1000.0,
        (leftmost - wall_x) * 1000.0
    );
    assert!(seen_bench > 500 && seen_wall > 50);
    assert!(wall_dir[0] > 0.99, "out of the board: {wall_dir:?}");
    assert!(lowest >= -1e-5, "a particle of a hit on the bench is {lowest} m under it");
    assert!(leftmost >= wall_x - 1e-5, "a particle of a hit on the board is {} m inside the board", wall_x - leftmost);
}

// ------------------------------------------------------------------------------------ checks: floods

/// A heap of 30 parts dropped at once and 20 bodies destroyed in one tick: what the caps drop.
#[test]
fn thirty_parts_dropped_and_twenty_destroyed() {
    let mut e = workshop();
    let app = &mut e.app;
    let stats0 = call(app, "effect.stats", json!({}));
    let kinds = ["weight", "anchor", "gear_12", "block", "marble"];
    for i in 0..30usize {
        let (col, row) = (i % 10, i / 10);
        let p = spawn(app, kinds[i % 5], [-0.18 + 0.04 * col as f32, 0.04 + 0.035 * row as f32], 1 + (i % 3) as i32);
        throw(app, p, [0.0, -1.0]);
    }
    let (mut most_sprites, mut most_bursts, mut tick_of_most) = (0usize, 0u64, 0u64);
    let mut emitted = u(&stats0["total"]["emitted"]);
    for _ in 0..120 {
        step(app, 1);
        let st = call(app, "effect.stats", json!({}));
        let now = u(&st["total"]["emitted"]);
        if now - emitted > most_bursts {
            (most_bursts, tick_of_most) = (now - emitted, app.world.tick);
        }
        emitted = now;
        most_sprites = most_sprites.max(particles::sprites(app).len());
    }
    let st = call(app, "effect.stats", json!({}));
    let d = |k: &str| u(&st["total"][k]) - u(&stats0["total"][k]);
    let p = &st["particles"];
    eprintln!(
        "30 parts dropped at once: {} bursts ({} dropped by the tick's cap, at most {most_bursts} in one tick, tick {tick_of_most}), {} particles in {} records \
         ({} records given way), at most {most_sprites} sprites in a picture",
        d("emitted"),
        d("dropped"),
        d("particles"),
        u(&p["records_made"]) - u(&stats0["particles"]["records_made"]),
        u(&p["records_dropped"]),
    );
    assert_eq!((d("dropped"), u(&p["records_dropped"])), (0, 0), "nothing of a heap of 30 is dropped");
    assert!(most_sprites < particles::MAX_DRAWN);

    // twenty marbles in the air, destroyed in one tick
    let before = call(app, "effect.stats", json!({}));
    let victims: Vec<Entity> = (0..20).map(|i| spawn(app, "marble", [-0.19 + 0.02 * i as f32, 0.25], 3)).collect();
    for v in &victims {
        call(app, "body.destroy", json!({"entity": v}));
    }
    step(app, 1);
    let st = call(app, "effect.stats", json!({}));
    let d = |k: &str| u(&st["total"][k]) - u(&before["total"][k]);
    let shards = particles::sprites(app).iter().filter(|sp| sp.pos[1] > 0.2).count();
    eprintln!(
        "20 marbles destroyed in one tick: {} bursts, {} dropped, {} particles, {shards} sprites in the first picture, records given way {}",
        d("emitted"),
        d("dropped"),
        d("particles"),
        u(&st["particles"]["records_dropped"])
    );
    assert!(d("emitted") >= 20 && d("dropped") == 0 && d("particles") >= 20 * 41);
    assert_eq!(shards, 20 * 41, "every piece of every marble is drawn");
    // none pops: every sprite that is there one tick is there the next unless its alpha was under a fifth
    let mut last: Vec<Sprite> = particles::sprites(app);
    let mut worst = 0.0f32;
    for _ in 0..70 {
        step(app, 1);
        let now = particles::sprites(app);
        // particles of a record keep their order; a list that got shorter lost its faintest
        let gone = last.len().saturating_sub(now.len());
        if gone > 0 {
            let mut alphas: Vec<f32> = last.iter().map(|sp| sp.color[3]).collect();
            alphas.sort_by(|a, b| a.total_cmp(b));
            worst = worst.max(alphas[gone - 1]);
        }
        last = now;
    }
    eprintln!("the pieces go out at an alpha of {worst:.3} at most (of 1)");
    assert!(worst < 0.25, "a piece went out at alpha {worst}");
}

// ------------------------------------------------------------------------------------ the ear

fn base64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0);
    for v in s.bytes().filter_map(val) {
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// What the mixer plays in the next `seconds`: (left, right).
fn render2(app: &mut App, seconds: f64) -> (Vec<f32>, Vec<f32>, Value) {
    let r = call(app, "audio.render_offline", json!({"seconds": seconds, "channels": 2, "wav": true}));
    let wav = gv_audio::sound::decode_wav(&base64(s(&r["wav_base64"]))).unwrap();
    assert_eq!(wav.channels, 2);
    let side = |c: usize| wav.samples.iter().skip(c).step_by(2).copied().collect::<Vec<f32>>();
    (side(0), side(1), r)
}

/// The workshop, settled and silent, with its simulation running: a frame of [`TICK`] is a tick.
fn sounding() -> Engine {
    let mut e = workshop();
    assert_eq!(e.frame(DT), Step::Continue);
    call(&mut e.app, "audio.stop", json!({"all": true}));
    call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
    call(&mut e.app, "sim.resume", json!({}));
    let (l, r) = run(&mut e, 3);
    assert_eq!(peak_of(&l).max(peak_of(&r)), 0.0, "the settled workshop is silent");
    e
}

/// `frames` frames of the engine, 1/60 s of the mixer after each: (left, right).
fn run(e: &mut Engine, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (Vec::with_capacity(frames * FRAME), Vec::with_capacity(frames * FRAME));
    for _ in 0..frames {
        assert_eq!(e.frame(TICK), Step::Continue);
        let (l, r, _) = render2(&mut e.app, 1.0 / 60.0);
        assert_eq!(l.len(), FRAME);
        left.extend(l);
        right.extend(r);
    }
    (left, right)
}

fn peak_of(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn rms_of(x: &[f32]) -> f64 {
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

/// The loudest window of `len` samples of `x` (looked at every 1 ms): its rms.
fn loudest(x: &[f32], len: usize) -> f64 {
    (0..x.len().saturating_sub(len)).step_by(48).map(|s| rms_of(&x[s..s + len])).fold(0.0, f64::max)
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.max(1e-12).log10()
}

fn power_spectrum(x: &[f32]) -> (Vec<f64>, f64) {
    let n = x.len().next_power_of_two().max(2);
    let mut re: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    re.resize(n, 0.0);
    let mut im = vec![0.0f64; n];
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            re.swap(i, j);
        }
    }
    let twiddle: Vec<(f64, f64)> = (0..n / 2)
        .map(|k| {
            let t = k as f32 / n as f32;
            (gv_audio::dmath::cos_turns(t) as f64, -gv_audio::dmath::sin_turns(t) as f64)
        })
        .collect();
    let mut len = 2;
    while len <= n {
        let stride = n / len;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (wr, wi) = twiddle[k * stride];
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len *= 2;
    }
    ((0..=n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect(), RATE as f64 / n as f64)
}

/// The frequency of the strongest line of `x`, Hz.
fn line_of(x: &[f32]) -> f64 {
    let (p, hz) = power_spectrum(x);
    p.iter().enumerate().skip(1).max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(k, _)| k) as f64 * hz
}

/// The power of `x` between `lo` and `hi` Hz, as an rms.
fn band_rms(x: &[f32], lo: f64, hi: f64) -> f64 {
    let (p, hz) = power_spectrum(x);
    let n = (p.len() - 1) * 2;
    let sum: f64 = p.iter().enumerate().filter(|(k, _)| (lo..hi).contains(&(*k as f64 * hz))).map(|(_, v)| v).sum();
    // Parseval for a one-sided spectrum of a zero-padded signal of x.len() samples
    (2.0 * sum / (n as f64 * x.len() as f64)).sqrt()
}

/// A running loop does not drown a hit: against the rms of each shipped loop at full strength
/// at the same place, the loudest 50 ms of every impact effect at full strength is at least
/// 6 dB over it and at strength 0.45 not under it; and under a running arc a full-strength hit
/// raises the level of the loudest 50 ms by 3 dB or more. Printed: the table of the document.
/// (With the arc's loop at volume 0.5 the arc was as loud as the hits: glass and plastic rose
/// 1.7 and 1.8 dB under it.)
#[test]
fn a_running_loop_does_not_drown_a_hit() {
    const AT: [f32; 2] = [0.0, 0.12];
    let effects = ["impact_metal", "impact_metal_bright", "impact_plastic", "impact_rubber", "impact_wood", "impact_glass"];
    // the arc alone
    let mut e = sounding();
    streamer(&mut e.app, "weld", AT, 0, json!({"effect": "arc", "on": true}));
    run(&mut e, 30);
    let (arc, _) = run(&mut e, 180);
    let (arc_rms, arc_peak) = (rms_of(&arc), peak_of(&arc));
    let arc_loud = loudest(&arc, 2400);
    let arc_pop = loudest(&arc, 480);
    eprintln!(
        "arc alone (3 s at the listener): rms {arc_rms:.4}, peak {arc_peak:.3}, its loudest 50 ms {arc_loud:.4}, its loudest 10 ms (a pop of its crackle) {arc_pop:.4}"
    );
    // the hum alone, at full strength and undriven
    let mut e = sounding();
    streamer(&mut e.app, "motor", AT, 0, json!({"effect": "motor_hum", "on": true}));
    run(&mut e, 30);
    let hum_rms = rms_of(&run(&mut e, 180).0);
    eprintln!("motor_hum alone: rms {hum_rms:.4}");
    assert!(
        arc_rms > 0.01 && hum_rms > 0.01 && (hum_rms / arc_rms - 1.0).abs() < 0.1,
        "the two loops are about as loud: {arc_rms} {hum_rms}"
    );
    let loop_rms = arc_rms.max(hum_rms);
    let mut drowned = Vec::new();
    for name in effects {
        for strength in [1.0f32, 0.45, 0.25] {
            // the hit alone
            let mut alone = sounding();
            call(&mut alone.app, "effect.emit", json!({"effect": name, "pos": AT, "strength": strength}));
            let (hit, _) = run(&mut alone, 30);
            let (hit_loud, hit_peak) = (loudest(&hit, 2400), peak_of(&hit));
            let hit_pop = loudest(&hit, 480);
            // where its power is: the band that holds most of it, an octave wide around its strongest line
            let line = line_of(&hit);
            let (lo, hi) = (line / 1.5, line * 1.5);
            let in_band = db(band_rms(&hit[..9600.min(hit.len())], lo, hi) / band_rms(&arc[..9600], lo, hi));
            // the same hit under the arc
            let mut both = sounding();
            streamer(&mut both.app, "weld", AT, 0, json!({"effect": "arc", "on": true}));
            run(&mut both, 60);
            let (before, _) = run(&mut both, 30);
            call(&mut both.app, "effect.emit", json!({"effect": name, "pos": AT, "strength": strength}));
            let (with, _) = run(&mut both, 30);
            let rise = db(loudest(&with, 2400) / loudest(&before, 2400));
            eprintln!(
                "{name:<20} strength {strength:.2}: alone peak {hit_peak:.3} ({:.2} of the arc's), loudest 50 ms {hit_loud:.4} = {:+.1} dB against the arc's rms, \
                 loudest 10 ms {hit_pop:.4} = {:+.1} dB against the arc's loudest 10 ms; under the arc the loudest 50 ms rises by {rise:+.1} dB; \
                 in its own band ({lo:.0}..{hi:.0} Hz) it is {in_band:+.1} dB against the arc",
                hit_peak / arc_peak,
                db(hit_loud / arc_rms),
                db(hit_pop / arc_pop)
            );
            let over = db(hit_loud / loop_rms);
            if strength == 1.0 && (rise < 3.0 || over < 6.0) {
                drowned.push(format!(
                    "{name} at full strength raises the level of a running arc by {rise:.1} dB and is {over:+.1} dB against a loop"
                ));
            }
            if strength == 0.45 && over < 0.0 {
                drowned.push(format!("{name} at strength 0.45 is {over:+.1} dB against a loop: under it"));
            }
        }
    }
    assert!(drowned.is_empty(), "a hit is not heard over a running loop at the same place:\n  {}", drowned.join("\n  "));
}

/// A driven `motor_hum` rises in pitch with speed: a gear that spins freely at five speeds.
#[test]
fn a_driven_hum_rises_with_speed() {
    let mut e = sounding();
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.0, 0.2], 2);
    call(app, "entity.patch", json!({"entity": gear, "component": "physics.RigidBody", "pointer": "/gravity_scale", "value": 0.0}));
    let drive = json!({"component": "physics.Velocity", "pointer": "/angvel", "scale": 0.1, "pitch": [0.6, 1.6], "volume": [0.5, 1.0]});
    call(app, "entity.set", json!({"entity": gear, "components": {"effect.Stream": {"effect": "motor_hum", "on": true, "drive": drive}}}));
    let mut last = (0.0, 0.0);
    for speed in [2.0f32, 4.0, 6.0, 8.0, 10.0] {
        call(
            &mut e.app,
            "entity.set",
            json!({"entity": gear, "components": {"physics.Velocity": {"linvel": [0.0, 0.0], "angvel": speed}}}),
        );
        run(&mut e, 30);
        let (x, _) = run(&mut e, 60);
        let (line, rms) = (line_of(&x), rms_of(&x));
        let row = call(&mut e.app, "effect.streams", json!({"entity": gear}))["streams"][0].clone();
        let want = 100.0 * (0.6 + f64::from(speed) / 10.0);
        eprintln!(
            "gear at {speed:>4} rad/s: strongest line {line:6.1} Hz (100 Hz x (0.6 + speed / 10) = {want:.0}), rms {rms:.4}; effect.streams: level {}, pitch {}, {}",
            row["drive"]["level"], row["loop"]["pitch"], row["loop"]["state"]
        );
        assert!(row["drive"]["fault"].is_null(), "{row}");
        assert!((line - want).abs() < 3.0, "at {speed} rad/s the hum is at {line} Hz, not {want}");
        assert!(line > last.0 + 15.0 && rms > last.1, "higher and louder than at the speed before");
        last = (line, rms);
    }
}

/// The pan follows a stream carried across the bench, without a step.
#[test]
fn the_pan_follows_a_stream_across_the_bench() {
    let mut e = sounding();
    let weld = streamer(&mut e.app, "hum", [-0.24, 0.05], 1, json!({"effect": "motor_hum", "on": true}));
    run(&mut e, 30);
    let mut pans = Vec::new();
    let mut worst_step = 0.0f32;
    let mut levels = Vec::new();
    for i in 0..=96 {
        let x = -0.24 + 0.005 * i as f32;
        call(&mut e.app, "entity.patch", json!({"entity": weld, "component": "core.Transform2D", "pointer": "/pos", "value": [x, 0.05]}));
        let (l, r) = run(&mut e, 2);
        let (a, b) = (rms_of(&l), rms_of(&r));
        pans.push((x, (b - a) / (a + b).max(1e-9)));
        levels.push((a * a + b * b).sqrt());
        worst_step = worst_step.max(max_step(&l)).max(max_step(&r));
    }
    for (x, pan) in pans.iter().step_by(12) {
        eprintln!("x {x:+.2} m: (right - left) / (right + left) = {pan:+.2}");
    }
    let (lo, hi) = levels.iter().fold((f64::MAX, 0.0f64), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    eprintln!("level (both channels) {lo:.4}..{hi:.4}; the largest step between two samples {worst_step:.4}");
    // the listener's pan_width is 0.5 m: a pan of 0.48 at the end of the bench, which the mixer's
    // balance (the far side at 1 - pan) turns into 0.48 / 1.52 = 0.32
    assert!(
        pans[0].1 < -0.28 && pans[96].1 > 0.28 && pans[48].1.abs() < 0.05,
        "left, middle, right: {:?} {:?} {:?}",
        pans[0],
        pans[48],
        pans[96]
    );
    assert!(pans.windows(2).all(|w| w[1].1 >= w[0].1 - 0.08), "the pan moves one way");
    assert!(pans.windows(2).all(|w| (w[1].1 - w[0].1).abs() < 0.2), "and without a jump");
    // a hum of 100 Hz at 0.3 x 0.5 has steps of about 0.006; a click would be many times that
    assert!(worst_step < 0.03, "{worst_step}");
}

/// Pause fades and resume comes back without a click; a stream that is switched off stops.
#[test]
fn pause_fades_and_resume_comes_back_without_a_click() {
    let mut e = sounding();
    let hum = streamer(&mut e.app, "hum", [0.0, 0.12], 1, json!({"effect": "motor_hum", "on": true}));
    run(&mut e, 30);
    let (steady, _) = run(&mut e, 60);
    let (level, own_step) = (rms_of(&steady), max_step(&steady));
    call(&mut e.app, "sim.pause", json!({}));
    let (fading, _) = run(&mut e, 30);
    let silent_from = fading.iter().rposition(|v| *v != 0.0).map_or(0, |i| i + 1);
    call(&mut e.app, "sim.resume", json!({}));
    let (rising, _) = run(&mut e, 30);
    let (back, _) = run(&mut e, 60);
    eprintln!(
        "motor_hum: level {level:.4}, its own largest step {own_step:.5}; paused: silent after {:.3} s, largest step {:.5}; resumed: largest step {:.5}, level {:.4} after half a second",
        silent_from as f64 / RATE as f64,
        max_step(&fading),
        max_step(&rising),
        rms_of(&back)
    );
    // its level: the hum's loop at volume 0.096 (about 0.015 rms at the listener; 0.0157 over
    // this second of its beat)
    assert!(level > 0.012 && level < 0.02, "{level}");
    assert!(
        silent_from > 0 && silent_from as f64 / RATE as f64 <= 0.25 + 2.0 / 60.0,
        "it fades out over its fade_out (0.25 s) after the pause"
    );
    assert!(max_step(&fading) <= 1.5 * own_step && max_step(&rising) <= 1.5 * own_step, "no click");
    assert!((rms_of(&back) / level - 1.0).abs() < 0.15, "it comes back at its level");
    // the first sample after the resume starts from nothing
    let first = rising.iter().position(|v| *v != 0.0).unwrap();
    assert!(rising[first].abs() < 0.002, "it comes in from silence: {}", rising[first]);
    // switched off, it stops within its fade_out and stays off
    call(&mut e.app, "entity.patch", json!({"entity": hum, "component": "effect.Stream", "pointer": "/on", "value": false}));
    let (off, _) = run(&mut e, 30);
    let (after, _) = run(&mut e, 30);
    assert!(max_step(&off) <= 1.5 * own_step && peak_of(&after) == 0.0, "off: faded and silent");
    // an arc: heard while on, silent 0.12 s after it is switched off
    let arc = streamer(&mut e.app, "weld", [0.0, 0.12], 1, json!({"effect": "arc", "on": true, "rate": 60.0}));
    run(&mut e, 30);
    let (on, _) = run(&mut e, 60);
    call(&mut e.app, "entity.patch", json!({"entity": arc, "component": "effect.Stream", "pointer": "/on", "value": false}));
    let (tail, _) = run(&mut e, 30);
    let end = tail.iter().rposition(|v| *v != 0.0).map_or(0, |i| i + 1);
    eprintln!("arc: rms {:.4} while on, silent {:.3} s after it is switched off", rms_of(&on), end as f64 / RATE as f64);
    assert!(rms_of(&on) > 0.012 && end as f64 / RATE as f64 <= 0.12 + 2.0 / 60.0);
}

/// Twenty streams and a few hits on top stay under the knee of the
/// limiter (0.75): twenty arcs around the listener, six parts thrown at the bench in one tick
/// and three marbles destroyed in the next frames.
#[test]
fn twenty_streams_and_a_few_hits_stay_under_the_knee() {
    let scene = |streams: usize, hits: bool| -> (f32, f64, u64) {
        let mut e = sounding();
        for i in 0..streams {
            let x = -0.05 + 0.005 * i as f32;
            let effect = if i % 4 == 3 { "motor_hum" } else { "arc" };
            streamer(&mut e.app, "s", [x, 0.12], 1, json!({"effect": effect, "on": true}));
        }
        run(&mut e, 60);
        let mut victims = Vec::new();
        if hits {
            for (i, kind) in ["weight", "anchor", "gear_12", "wheel", "block", "marble"].iter().enumerate() {
                let p = spawn(&mut e.app, kind, [-0.125 + 0.05 * i as f32, 0.05], 2);
                throw(&mut e.app, p, [0.0, -1.6]);
            }
            victims = (0..3).map(|i| spawn(&mut e.app, "marble", [-0.02 + 0.02 * i as f32, 0.2], 3)).collect();
        }
        let (mut peak, mut energy, mut clipped) = (0.0f32, 0.0f64, 0u64);
        for frame in 0..90 {
            if frame == 2 {
                for v in &victims {
                    call(&mut e.app, "body.destroy", json!({"entity": v}));
                }
            }
            assert_eq!(e.frame(TICK), Step::Continue);
            let r = call(&mut e.app, "audio.render_offline", json!({"seconds": 1.0 / 60.0, "channels": 2}));
            peak = peak.max(f(&r["peak"]));
            energy += f64::from(f(&r["rms"])).powi(2);
            clipped += u(&r["clipped"]);
        }
        (peak, (energy / 90.0).sqrt(), clipped)
    };
    let (loops, loops_rms, _) = scene(20, false);
    let (hits, hits_rms, _) = scene(0, true);
    let (both, both_rms, clipped) = scene(20, true);
    eprintln!("twenty streams alone: peak {loops:.3}, rms {loops_rms:.4}");
    eprintln!("six parts thrown at the bench in one tick and three marbles destroyed, alone: peak {hits:.3}, rms {hits_rms:.4}");
    eprintln!("both: peak {both:.3}, rms {both_rms:.4}, {clipped} samples over full scale (the knee of the limiter is 0.75)");
    assert_eq!(clipped, 0);
    assert!(
        both < 0.75,
        "twenty streams with six hits and three destroyed marbles on top peak at {both:.3}: over the knee of the limiter (0.75)"
    );
}

// ------------------------------------------------------------------------------------ pictures (macOS, headless Metal)

#[cfg(target_os = "macos")]
mod pictures {
    use super::*;
    use gv_gfx::Image;
    use std::sync::Mutex;

    /// sokol is global, single-threaded state: one GPU test at a time.
    static GPU: Mutex<()> = Mutex::new(());

    /// Where the pictures a test judged go: `GV_LOOK_DIR`, when it is set.
    fn out() -> Option<PathBuf> {
        let dir = PathBuf::from(std::env::var("GV_LOOK_DIR").ok()?);
        std::fs::create_dir_all(&dir).unwrap();
        Some(dir)
    }

    fn save(img: &Image, name: &str) {
        if let Some(dir) = out() {
            let path = dir.join(name);
            img.save_png(&path).unwrap();
            eprintln!("picture: {}", path.display());
        }
    }

    /// A frame of the paused engine, drawn.
    fn picture(e: &mut Engine, width: u32, height: u32) -> Image {
        for _ in 0..2 {
            assert_eq!(e.frame(DT), Step::Continue);
            let _ = e.gfx.as_mut().unwrap().render_offscreen(&mut e.app, width, height);
        }
        assert_eq!(e.frame(DT), Step::Continue);
        e.gfx.as_mut().unwrap().render_offscreen(&mut e.app, width, height).unwrap_or_else(|why| panic!("render: {why}"))
    }

    /// The picture now, and the same world with nothing of its effects in it: the streams
    /// are turned off (what they hold is drawn for as long as they are on) and a snapshot
    /// loaded over itself empties the pool. No part moves: the engine is paused.
    fn with_and_without(e: &mut Engine, width: u32, height: u32) -> (Image, Image) {
        let with = picture(e, width, height);
        let streams = call(&mut e.app, "world.query", json!({"with": ["effect.Stream"], "include": ["effect.Stream"], "limit": 1000}));
        for row in streams["entities"].as_array().unwrap() {
            let mut stream = row["components"]["effect.Stream"].clone();
            stream["on"] = json!(false);
            call(&mut e.app, "entity.set", json!({"entity": row["entity"], "components": {"effect.Stream": stream}}));
        }
        let hash = e.app.state_hash_hex();
        call(&mut e.app, "snapshot.save", json!({"slot": "without"}));
        call(&mut e.app, "snapshot.load", json!({"slot": "without"}));
        assert_eq!(e.app.state_hash_hex(), hash);
        assert!(particles::sprites(&e.app).is_empty(), "a restore empties the pool, and no stream is on");
        let without = picture(e, width, height);
        (with, without)
    }

    fn hide_panels(app: &mut App) {
        let panels = call(app, "ui.list", json!({}))["panels"].as_array().unwrap().clone();
        for p in panels {
            call(app, "ui.show", json!({"name": p["name"], "shown": false}));
        }
    }

    fn camera(app: &mut App) -> Entity {
        app.world.find_by_name("camera")[0]
    }

    /// Look straight at `at` (world x, y) on `layer` from `distance` metres.
    fn look(app: &mut App, at: [f32; 2], layer: i32, distance: f32) {
        let cam = camera(app);
        let z = gravivarg::build::layer_z(layer);
        let mut c = call(app, "entity.get", json!({"entity": cam}))["components"]["render.Camera"].clone();
        c["position"] = json!([at[0], at[1], z + distance]);
        c["target"] = json!([at[0], at[1], z]);
        call(app, "entity.set", json!({"entity": cam, "components": {"render.Camera": c}}));
    }

    /// The pixel of a world point in a picture of `width` x `height`.
    fn pixel(app: &mut App, p: [f32; 3], width: u32, height: u32) -> [f32; 2] {
        let r = call(app, "render.project", json!({"points": [p], "width": width, "height": height}));
        [f(&r["points"][0]["pixel"][0]), f(&r["points"][0]["pixel"][1])]
    }

    /// Largest difference of a channel between two pictures at a pixel.
    fn delta(a: &Image, b: &Image, x: u32, y: u32) -> u8 {
        let (p, q) = (a.pixel(x, y).unwrap(), b.pixel(x, y).unwrap());
        (0..3).map(|c| p[c].abs_diff(q[c])).max().unwrap()
    }

    /// The mean difference of the blue channel over the pixels of a rectangle.
    fn mean_blue(a: &Image, b: &Image, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
        let (mut sum, mut n) = (0.0f32, 0u32);
        for y in y0.min(y1).round() as u32..=y0.max(y1).round() as u32 {
            for x in x0.min(x1).round() as u32..=x0.max(x1).round() as u32 {
                let (p, q) = (a.pixel(x, y).unwrap(), b.pixel(x, y).unwrap());
                sum += f32::from(p[2]) - f32::from(q[2]);
                n += 1;
            }
        }
        sum / n.max(1) as f32
    }

    /// The pixels of a rectangle that the particles changed by more than `over`.
    fn changed(a: &Image, b: &Image, x0: f32, y0: f32, x1: f32, y1: f32, over: u8) -> u32 {
        let mut n = 0;
        for y in y0.min(y1).round() as u32..=y0.max(y1).round() as u32 {
            for x in x0.min(x1).round() as u32..=x0.max(x1).round() as u32 {
                n += u32::from(delta(a, b, x, y) > over);
            }
        }
        n
    }

    fn crop(img: &Image, x0: u32, y0: u32, w: u32, h: u32, scale: u32) -> Image {
        let mut out = Image::new(w * scale, h * scale, [0, 0, 0, 255]);
        for y in 0..h * scale {
            for x in 0..w * scale {
                if let Some(p) = img.pixel(x0 + x / scale, y0 + y / scale) {
                    let d = ((y * w * scale + x) * 4) as usize;
                    out.rgba[d..d + 4].copy_from_slice(&p);
                }
            }
        }
        out
    }

    /// A soft hit in front shows its dust. A marble thrown at the bench on layer 3, in front
    /// of a rod that lies on layer 1: the dust of the bench is on layer 3 with the marble (on
    /// layer 0 it was hidden behind the rod but for a pale spot through one of its holes). The
    /// reference is the same session with the same dust emitted once more through the API on
    /// the layer of the hit: the hit alone shows at least half of what the two show.
    #[test]
    fn a_soft_hit_in_front_shows_its_dust() {
        let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
        // away from the kits of the start scene
        const X: f32 = -0.02;
        // the pixels the particles change around the hit, and the puffs of dust of the hit
        let session = |reference: bool, shop: bool| -> (u32, u64) {
            let mut e = workshop_in("headless");
            hide_panels(&mut e.app);
            let app = &mut e.app;
            let rod = spawn(app, "rod_11", [X, 0.2], 1);
            step(app, 150);
            let p = pos_of(app, rod);
            assert!(p[1] < 0.02 && (p[0] - X).abs() < 0.02, "the rod lies on the bench: {p:?}");
            let before = next_burst(app);
            let marble = spawn(app, "marble", [p[0], 0.03], 3);
            throw(app, marble, [0.0, -0.6]);
            let mut hit = Vec::new();
            for _ in 0..20 {
                step(app, 1);
                hit = bursts_after(app, before).into_iter().filter(|b| b["source"] == "impact").collect();
                if !hit.is_empty() {
                    break;
                }
            }
            assert_eq!(hit.len(), 2, "{hit:?}");
            let wood = hit.iter().find(|b| b["effect"] == "impact_wood").expect("the bench's half").clone();
            let (dust, at) = (u(&wood["particles"]), [f(&wood["pos"][0]), f(&wood["pos"][1])]);
            assert!(dust >= 2 && f(&wood["strength"]) < 0.5, "a soft hit: {dust} puffs of dust, strength {}", wood["strength"]);
            if reference {
                // the same dust on the layer of the hit (emitted a tick later: stepped a tick more)
                let emit = json!({"effect": "impact_wood", "pos": at, "layer": 3, "strength": wood["strength"], "dir": wood["dir"]});
                call(app, "effect.emit", emit);
                step(app, 1);
            }
            step(app, 6);
            if !shop {
                look(app, [at[0], 0.012], 3, 0.14);
            }
            let (w, h) = (1280, if shop { 720 } else { 560 });
            let (with, without) = with_and_without(&mut e, w, h);
            // around the hit: 25 mm to each side, from the bench up to 20 mm
            let z = gravivarg::build::layer_z(3) + particles::Z_OFFSET;
            let (a, b) = (pixel(&mut e.app, [at[0] - 0.025, 0.02, z], w, h), pixel(&mut e.app, [at[0] + 0.025, 0.0005, z], w, h));
            let seen = changed(&with, &without, a[0], a[1], b[0], b[1], 6);
            let name = format!(
                "soft_hit_layer3_{}_{}",
                if shop { "shop_camera" } else { "close" },
                if reference { "with_the_dust_emitted_again" } else { "as_it_is" }
            );
            let scale = if shop { 6 } else { 2 };
            let margin = if shop { 20 } else { 40 };
            let (cw, ch) = ((b[0] - a[0]) as u32 + 2 * margin, (b[1] - a[1]) as u32 + 2 * margin);
            save(&crop(&with, a[0] as u32 - margin, a[1] as u32 - margin, cw, ch, scale), &format!("{name}_x{scale}.png"));
            if !reference {
                eprintln!("the marble hit the bench at {at:?} with strength {}: {dust} puffs of dust", wood["strength"]);
            }
            (seen, dust)
        };
        let mut hidden = Vec::new();
        for shop in [false, true] {
            let (is, dust) = session(false, shop);
            let (should, _) = session(true, shop);
            let camera = if shop { "the workshop's camera" } else { "a close camera" };
            eprintln!(
                "{camera}: the {dust} puffs of the hit change {is} pixels around it; the same dust on the layer of the hit changes {should}"
            );
            assert!(should > 100, "the reference shows its dust: {should}");
            if 2 * is < should {
                hidden.push(format!("{camera}: {is} changed pixels where the same dust on its own layer shows {should}"));
            }
        }
        assert!(
            hidden.is_empty(),
            "a soft hit on layer 3 in front of a rod on layer 1 hides its dust behind the rod:\n  {}",
            hidden.join("\n  ")
        );
    }

    /// The glow of an arc on a part is whole at the workshop's own camera. A particle is drawn
    /// 4 mm in front of its layer's plane, 0.5 mm in front of the face of a 7 mm part; the
    /// camera looks 5 degrees down, and a camera-facing puff of 14 mm radius tilts back into
    /// that face 5.8 mm above its centre. The sprite's depth is that of the plane it stands
    /// for (gv_gfx), so the halo is as bright above the arc as below it (it was cut off flat:
    /// 4.7 of 255 above against 79 below).
    #[test]
    fn the_glow_of_an_arc_on_a_part_is_whole_at_the_workshop_s_camera() {
        let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let mut e = workshop_in("headless");
        hide_panels(&mut e.app);
        let app = &mut e.app;
        const AT: [f32; 2] = [0.0, 0.12];
        let block = spawn(app, "block", AT, 1);
        fix(app, block);
        // the sparks go to the right, the measurement is taken left of the middle
        call(
            app,
            "entity.set",
            json!({"entity": block, "components": {"effect.Stream": {"effect": "arc", "on": true, "rate": 60.0, "dir": [1.0, 0.0]}}}),
        );
        step(app, 40);
        let cam = camera(app);
        let cam = call(app, "entity.get", json!({"entity": cam}))["components"]["render.Camera"].clone();
        assert_eq!(
            (cam["position"].clone(), cam["target"].clone()),
            (json!([0.0, 0.17000000178813934, 0.5199999809265137]), json!([0.0, 0.125, 0.0])),
            "the workshop's own camera"
        );
        let (w, h) = (1280, 720);
        let (with, without) = with_and_without(&mut e, w, h);
        let z = gravivarg::build::layer_z(1) + particles::Z_OFFSET;
        let px = |e: &mut Engine, dx: f32, dy: f32| pixel(&mut e.app, [AT[0] + dx, AT[1] + dy, z], w, h);
        // the same patch of the halo above and below the arc: 1 to 4 mm left of it, 7 to 8.5 mm away
        let (a0, a1) = (px(&mut e, -0.004, 0.0085), px(&mut e, -0.001, 0.007));
        let (b0, b1) = (px(&mut e, -0.004, -0.007), px(&mut e, -0.001, -0.0085));
        let above = mean_blue(&with, &without, a0[0], a0[1], a1[0], a1[1]);
        let below = mean_blue(&with, &without, b0[0], b0[1], b1[0], b1[1]);
        let c = px(&mut e, 0.0, 0.0);
        save(&crop(&with, c[0] as u32 - 60, c[1] as u32 - 60, 120, 120, 6), "arc_on_block_shop_camera_x6.png");
        save(&with.diff_image(&without, 4), "arc_on_block_shop_camera_diff.png");
        eprintln!("the halo of an arc on a block, 7 to 8.5 mm from its middle: {above:.1} of 255 blue added above it, {below:.1} below it");
        assert!(below > 40.0, "the halo is there below the arc: {below}");
        assert!(
            above >= 0.6 * below,
            "the halo is cut above the arc by the face of the block it burns on: {above:.1} above, {below:.1} below"
        );
    }

    /// A hit on layer 2 is hidden by a part on layer 3 in front of it and seen in front of a
    /// part on layer 1 behind it, at the workshop's camera and straight on.
    #[test]
    fn a_hit_on_layer_2_is_behind_layer_3_and_in_front_of_layer_1() {
        let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
        for straight in [false, true] {
            for wall_layer in [3, 1] {
                let mut e = workshop_in("headless");
                hide_panels(&mut e.app);
                let app = &mut e.app;
                const AT: [f32; 2] = [0.0, 0.15];
                let wall = spawn(app, "block", AT, wall_layer);
                fix(app, wall);
                step(app, 2);
                call(app, "effect.emit", json!({"effect": "destroy_metal", "pos": AT, "layer": 2, "strength": 1.0}));
                step(app, 2);
                if straight {
                    look(app, AT, 2, 0.3);
                }
                let (w, h) = (1280, 720);
                let (with, without) = with_and_without(&mut e, w, h);
                // the face of the block, a millimetre in from its edges (24 mm across)
                let z = gravivarg::build::layer_z(wall_layer) + 0.0035;
                let (a, b) = (
                    pixel(&mut e.app, [AT[0] - 0.0105, AT[1] + 0.0105, z], w, h),
                    pixel(&mut e.app, [AT[0] + 0.0105, AT[1] - 0.0105, z], w, h),
                );
                let on_face = changed(&with, &without, a[0], a[1], b[0], b[1], 6);
                let around = changed(&with, &without, a[0] - 60.0, a[1] - 60.0, b[0] + 60.0, b[1] + 60.0, 6);
                eprintln!(
                    "{} camera, block on layer {wall_layer}: the pieces of a burst on layer 2 change {on_face} pixels of its face, {around} around",
                    if straight { "straight" } else { "workshop's" }
                );
                if !straight {
                    save(
                        &crop(&with, a[0] as u32 - 60, a[1] as u32 - 60, 180, 180, 4),
                        &format!("layer2_burst_block_on_layer{wall_layer}_x4.png"),
                    );
                }
                if wall_layer == 3 {
                    assert_eq!(on_face, 0, "a burst on layer 2 shows through a part on layer 3");
                    assert!(around > 20, "and is seen past it: {around}");
                } else {
                    assert!(on_face > 40, "a burst on layer 2 is in front of a part on layer 1: {on_face}");
                }
            }
        }
    }

    /// The picture is frozen while paused, and the same session gives the same picture twice
    /// (the files are compared).
    #[test]
    fn paused_is_frozen_and_the_same_session_is_the_same_picture() {
        let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let session = || {
            let mut e = workshop_in("headless");
            hide_panels(&mut e.app);
            let app = &mut e.app;
            let block = spawn(app, "block", [0.1, 0.012], 2);
            call(
                app,
                "entity.set",
                json!({"entity": block, "components": {"effect.Stream": {"effect": "arc", "on": true, "rate": 60.0, "dir": [-0.4, 1.0]}}}),
            );
            step(app, 30);
            for (i, kind) in ["weight", "anchor", "gear_12", "wheel", "block", "marble"].iter().enumerate() {
                let p = spawn(app, kind, [-0.2 + 0.04 * i as f32, 0.05], 2);
                throw(app, p, [0.0, -1.6]);
            }
            let victim = spawn(app, "marble", [0.0, 0.2], 1);
            call(app, "body.destroy", json!({"entity": victim}));
            step(app, 5);
            e
        };
        let mut e = session();
        let first = picture(&mut e, 1280, 720);
        for _ in 0..7 {
            assert_eq!(e.frame(DT), Step::Continue);
        }
        let later = picture(&mut e, 1280, 720);
        let d = first.compare(&later, 0).unwrap();
        assert_eq!(d.mismatched, 0, "ten paused frames later the picture is the same: {d:?}");
        let mut other = session();
        let again = picture(&mut other, 1280, 720);
        let d = first.compare(&again, 0).unwrap();
        assert_eq!(d.mismatched, 0, "the same session, the same picture: {d:?}");
        assert_eq!(e.app.state_hash_hex(), other.app.state_hash_hex());
        let drawn = u(&call(&mut e.app, "effect.stats", json!({}))["particles"]["drawn"]);
        assert!(drawn > 80, "with {drawn} particles in it");
        if let Some(dir) = out() {
            let (a, b) = (dir.join("session_run1_t155.png"), dir.join("session_run2_t155.png"));
            first.save_png(&a).unwrap();
            again.save_png(&b).unwrap();
            assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap(), "the two files are the same bytes");
            eprintln!(
                "pictures: {} and {} ({} bytes each, equal), {drawn} particles",
                a.display(),
                b.display(),
                std::fs::metadata(&a).unwrap().len()
            );
        }
        // and a step moves it
        step(&mut e.app, 1);
        let moved = picture(&mut e, 1280, 720);
        assert!(first.compare(&moved, 0).unwrap().mismatched > 100);
    }

    /// The picture of a glow on a part that moves: an arc on a weight that glides at 0.6 m/s
    /// (10 mm a tick), in frames at ten phases of a tick, with a camera that rides along. The
    /// glow stays where it is on the weight (as particles of the emissions it slid back over
    /// the weight and jumped forward at every tick).
    #[test]
    fn the_glow_stays_on_a_moving_part_between_ticks() {
        let _g = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let mut e = workshop_in("headless");
        hide_panels(&mut e.app);
        const SPEED: f32 = 0.6;
        let part = spawn(&mut e.app, "weight", [-0.2, 0.2], 2);
        call(
            &mut e.app,
            "entity.patch",
            json!({"entity": part, "component": "physics.RigidBody", "pointer": "/gravity_scale", "value": 0.0}),
        );
        throw(&mut e.app, part, [SPEED, 0.0]);
        // the sparks leave upwards, out of the rows that are measured
        call(
            &mut e.app,
            "entity.set",
            json!({"entity": part, "components": {"effect.Stream": {"effect": "arc", "on": true, "rate": 60.0, "dir": [0.0, 1.0]}}}),
        );
        // the camera rides along: the weight stays in the middle of the picture
        let cam = camera(&mut e.app);
        let mut c = call(&mut e.app, "entity.get", json!({"entity": cam}))["components"]["render.Camera"].clone();
        c["follow"] = json!(part);
        c["position"] = json!([0.0, 0.0, gravivarg::build::layer_z(2) + 0.12]);
        c["target"] = json!([0.0, 0.0, gravivarg::build::layer_z(2)]);
        call(&mut e.app, "entity.set", json!({"entity": cam, "components": {"render.Camera": c}}));
        call(&mut e.app, "sim.resume", json!({}));
        let (w, h) = (640u32, 360u32);
        // warm up (meshes), then frames of a tenth of a tick
        for _ in 0..200 {
            assert_eq!(e.frame(TICK / 10.0), Step::Continue);
            let _ = e.gfx.as_mut().unwrap().render_offscreen(&mut e.app, w, h);
        }
        // Where the glow ends towards the front of the weight: the rightmost column of the
        // picture in which the core has burnt out the rows around the weight's middle (the
        // core is 8 mm across and white over its inner half: on the weight's middle that
        // ends some 2 mm ahead of it).
        let px_per_mm = h as f32 / (2.0 * (0.12 - particles::Z_OFFSET) * (0.3f32).tan()) / 1000.0;
        let front = |img: &Image| -> Option<f32> {
            (0..w)
                .rev()
                .find(|&x| (h / 2 - 12..h / 2 + 12).filter(|&y| img.pixel(x, y).unwrap()[..3].iter().all(|c| *c > 235)).count() >= 20)
                .map(|x| (x as f32 - w as f32 / 2.0) / px_per_mm)
        };
        let mut seen: Vec<(f32, f32)> = Vec::new();
        let mut kept = [false; 2];
        for _ in 0..60 {
            assert_eq!(e.frame(TICK / 10.0), Step::Continue);
            let alpha = e.app.alpha();
            let img = e.gfx.as_mut().unwrap().render_offscreen(&mut e.app, w, h).unwrap();
            let at = front(&img).expect("the core is in the picture");
            seen.push((alpha, at));
            for (i, (lo, hi)) in [(0.05f32, 0.15f32), (0.85, 0.95)].iter().enumerate() {
                if !kept[i] && alpha > *lo && alpha < *hi {
                    kept[i] = true;
                    save(&crop(&img, w / 2 - 110, h / 2 - 70, 220, 140, 4), &format!("glow_on_moving_weight_alpha_{alpha:.1}_x4.png"));
                }
            }
        }
        seen.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (alpha, at) in seen.iter().step_by(6) {
            eprintln!("alpha {alpha:.2}: the glow's core ends {at:+.2} mm from the middle of the weight (the weight is 20 mm long)");
        }
        let (lo, hi) = seen.iter().fold((f32::MAX, f32::MIN), |(lo, hi), (_, o)| (lo.min(*o), hi.max(*o)));
        eprintln!(
            "the weight moves {:.1} mm a tick; the front of the glow is {lo:+.2}..{hi:+.2} mm from the weight's middle across the phases of a frame",
            SPEED / 60.0 * 1000.0
        );
        assert!(hi - lo <= 1.5, "the glow moves {:.2} mm on the part it burns on between the frames of one tick", hi - lo);
    }
}
