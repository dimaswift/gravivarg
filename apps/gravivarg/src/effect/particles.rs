//! Particles: what a burst looks like (docs/systems/effect.md, "Particles").
//!
//! They are presentation, runtime, never state:
//!
//! - **In a tick nothing is done per particle.** A burst whose recipe has particles leaves one
//!   [`Record`] in the pool: the recipe, where, which depth layer, the direction, the strength,
//!   when, and a seed from (tick, place in the tick), never `core.Rng`.
//! - **A frame draws.** `effect.particles` (Frame [`ORDER_PARTICLES`], before `render.extract`)
//!   turns the live records into sprites for gv_render. Every particle is a closed form of its
//!   record and its age: how it starts ([`launch`]) comes from a hash of (seed, recipe, index),
//!   where it is from the solution of dv/dt = g - k v ([`flight`]).
//! - **The clock is the picture's**: the world's tick and the alpha `render.extract` draws the
//!   parts at (1 while paused). So paused is frozen, the same tick gives the same sprites, and
//!   a spark appears in the frame in which the interpolated part reaches the surface.
//! - **Bounds**: [`MAX_RECORDS`] live records of the bursts of streams and as many of all
//!   other bursts (in each half the oldest gives way), and [`MAX_DRAWN`] particles in a frame
//!   (every record is thinned by the same factor).
//!
//! Without a renderer no frame computes anything per particle, and what the ticks count
//! (`effect.recent`, `effect.stats`) is the same in every mode.
use super::{Blend, Burst, ParticleDef, Pool, Recipe, Shape, Source, Surface, Table, mix, pool_now};
use crate::build::{LAYER_SPACING, layer_z};
use crate::results::ParticleStats;
use gv_core::App;
use gv_physics::PhysicsState;
use gv_render::{RendererStatus, Sprite, SpriteBlend, SpriteShape, Sprites};
use std::collections::VecDeque;
use std::sync::Arc;

/// Records alive at once at most in each half of the pool: this many of the bursts of
/// streams, and this many of all other bursts (hits, destructions, `effect.emit`). A new one
/// makes the oldest of its half give way. Two halves, so that streams which fill theirs (an
/// arc at 60 a second keeps 79 records alive: seven arcs do) never take the sparks of a hit,
/// and a flood of bursts never takes the streams'.
pub const MAX_RECORDS: usize = 512;
/// Particles a frame draws at most. When more are alive, every record draws the same share of
/// its particles (the first ones of each recipe), so a flood thins evenly instead of losing
/// its oldest bursts.
pub const MAX_DRAWN: usize = 4096;
/// How far in front of its depth layer's plane a particle is drawn, metres: half the spacing
/// of the layers (4 mm). The parts of the catalog are 7 mm deep about their layer's plane, so
/// this is in front of the faces of the layer's own parts (+3.5 mm) and behind the backs of the
/// next layer's (+4.5 mm).
pub const Z_OFFSET: f32 = 0.5 * LAYER_SPACING;
/// Frame: the sprites are fed before `render.extract` (0), after the sounds and the loops.
pub const ORDER_PARTICLES: i32 = -10;
/// The name the sprites are fed under (`render.stats`: `stats.sprites.feeders`).
pub const FEEDER: &str = "effect";
/// A particle starts at 1 - this .. 1 times the recipe's speed.
pub const SPEED_VARIES: f32 = 0.5;
/// A particle lives 1 - this .. 1 times the recipe's life.
pub const LIFE_VARIES: f32 = 0.4;
/// A particle is 1 - this .. 1 times the recipe's size.
pub const SIZE_VARIES: f32 = 0.25;
/// Whatever its colours say, a particle fades to nothing over this last part of its life, so
/// none pops out.
pub const FADE_OUT: f32 = 0.2;
/// Depth layers beyond this are drawn at this one's plane (an emit may name any layer).
const MAX_DRAWN_LAYER: i32 = 1000;

/// The particles of one burst: everything a frame needs to draw them at any age.
#[derive(Clone, Debug)]
pub(crate) struct Record {
    recipe: Arc<Recipe>,
    pos: [f32; 2],
    layer: i32,
    /// A unit vector, or [0, 0]: none.
    dir: [f32; 2],
    strength: f32,
    /// The tick the world is at when the picture shows it at age 0: the tick after the one
    /// that emitted it, or the tick it was emitted before.
    born: u64,
    seed: u64,
    /// The first tick at which no frame can draw any of it any more.
    until: u64,
    made: u32,
}

/// The live records and the counters (a part of the pool: runtime, never state).
#[derive(Default)]
pub(crate) struct Particles {
    /// The records of the bursts of streams, in the order they were made.
    streamed: VecDeque<Record>,
    /// The records of all other bursts, in the order they were made.
    bursts: VecDeque<Record>,
    /// The lowest `until` of them all (nothing is looked at before).
    soonest: u64,
    made: u64,
    records_made: u64,
    records_dropped: u64,
    drawn: usize,
    thinned: usize,
    frames: u64,
}

/// How many particles a recipe makes for a burst of `strength`: none under its `from`, else
/// count × strength, rounded up.
pub fn count_of(p: &ParticleDef, strength: f32) -> u32 {
    if strength >= p.from { (p.count as f32 * strength).ceil().clamp(0.0, 256.0) as u32 } else { 0 }
}

impl Particles {
    /// The record of a burst that is kept, if its recipe makes particles at its strength.
    /// Returns how many it made. `born`: the tick the picture shows it at age 0.
    pub(super) fn of_burst(&mut self, table: &Table, b: &Burst, born: u64, seed: u64, dt: f32) -> u32 {
        if !b.known {
            return 0;
        }
        let Some(recipe) = table.effects.get(&b.effect).filter(|r| !r.def.particles.is_empty()) else { return 0 };
        let (mut made, mut life) = (0u32, 0.0f32);
        for p in &recipe.def.particles {
            let n = count_of(p, b.strength);
            if n > 0 {
                made += n;
                life = life.max(p.life);
            }
        }
        if made == 0 {
            return 0;
        }
        self.expire(born);
        // A frame at tick W shows the picture between W - 1 and W: nothing of it is left once
        // W - 1 is a life after `born`.
        let ticks = (f64::from(life) / f64::from(dt)).ceil().clamp(1.0, 1.0e9) as u64;
        let until = born.saturating_add(1).saturating_add(ticks);
        self.soonest = if self.is_empty() { until } else { self.soonest.min(until) };
        let half = if matches!(b.source, Source::Stream(_)) { &mut self.streamed } else { &mut self.bursts };
        if half.len() >= MAX_RECORDS {
            // The oldest of its half gives way.
            half.pop_front();
            self.records_dropped += 1;
        }
        half.push_back(Record {
            recipe: recipe.clone(),
            pos: b.pos,
            layer: b.layer,
            dir: b.dir,
            strength: b.strength,
            born,
            seed,
            until,
            made,
        });
        self.made += u64::from(made);
        self.records_made += 1;
        made
    }

    /// The world is at `now`: the records no frame can draw any more go.
    pub(super) fn expire(&mut self, now: u64) {
        if self.is_empty() || now < self.soonest {
            return;
        }
        self.streamed.retain(|r| r.until > now);
        self.bursts.retain(|r| r.until > now);
        self.soonest = self.all().map(|r| r.until).min().unwrap_or(u64::MAX);
    }

    fn is_empty(&self) -> bool {
        self.streamed.is_empty() && self.bursts.is_empty()
    }

    /// Every record in drawing order: the streams' first, the other bursts' over them, each
    /// half as it was made.
    fn all(&self) -> impl Iterator<Item = &Record> {
        self.streamed.iter().chain(self.bursts.iter())
    }

    /// The world was restored or replaced: nothing of the one before is drawn. The counters stay.
    pub(super) fn clear(&mut self) {
        self.streamed.clear();
        self.bursts.clear();
        self.soonest = u64::MAX;
        self.drawn = 0;
        self.thinned = 0;
    }

    pub(super) fn stats(&self, tick: u64) -> ParticleStats {
        ParticleStats {
            records: self.all().filter(|r| r.until > tick).count(),
            stream_records: self.streamed.iter().filter(|r| r.until > tick).count(),
            max_records: MAX_RECORDS,
            made: self.made,
            records_made: self.records_made,
            records_dropped: self.records_dropped,
            drawn: self.drawn,
            thinned: self.thinned,
            max_drawn: MAX_DRAWN,
            frames: self.frames,
        }
    }
}

// ------------------------------------------------------------------------------------ closed forms

/// How one particle starts: drawn from a hash of (seed, recipe, index), the same in every run
/// and on every platform (integer mixing and `libm`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Launch {
    /// Its velocity at age 0, m/s.
    pub v0: [f32; 2],
    /// How long it lives, seconds.
    pub life: f32,
    /// Its size as a part of the recipe's.
    pub size: f32,
}

/// How particle `i` of recipe number `recipe` of a record with `seed` starts, for a burst
/// pointing along `dir` (a unit vector; [0, 0]: none, which counts as up): its direction
/// within `spread` around `dir`, its speed, its life and its size. With `surface: slide` and a
/// direction, a start into the surface is mirrored to the open side.
pub fn launch(p: &ParticleDef, recipe: usize, seed: u64, i: u32, dir: [f32; 2]) -> Launch {
    let h = mix(seed ^ (recipe as u64 + 1).wrapping_mul(0xD6E8_FEB8_6659_FD93), i);
    // four numbers in 0..1, 16 bits each
    let u = |shift: u32| ((h >> shift) & 0xFFFF) as f32 / 65_536.0;
    let aimed = dir != [0.0, 0.0];
    let base = if aimed { dir } else { [0.0, 1.0] };
    let angle = p.spread * (u(0) - 0.5);
    let (sin, cos) = (libm::sinf(angle), libm::cosf(angle));
    let speed = p.speed * (1.0 - SPEED_VARIES * u(16));
    let mut v0 = [(base[0] * cos - base[1] * sin) * speed, (base[0] * sin + base[1] * cos) * speed];
    if aimed && p.surface == Surface::Slide {
        let into = v0[0] * dir[0] + v0[1] * dir[1];
        if into < 0.0 {
            v0 = [v0[0] - 2.0 * into * dir[0], v0[1] - 2.0 * into * dir[1]];
        }
    }
    Launch { v0, life: p.life * (1.0 - LIFE_VARIES * u(32)), size: 1.0 - SIZE_VARIES * u(48) }
}

/// The solution of dv/dt = g - k v at time `t`, for any starting velocity v0:
/// position = v0 × `reach` + `fall`, velocity = v0 × `keep` + `gain`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    pub reach: f32,
    pub fall: [f32; 2],
    pub keep: f32,
    pub gain: [f32; 2],
}

/// [`Flight`] for drag `k` (1/s, 0 or more), acceleration `g` (m/s²) and age `t` (s).
///
/// With x = k t: v = v0 e^-x + g t (1 - e^-x)/x and p = v0 t (1 - e^-x)/x + g t² (x - 1 +
/// e^-x)/x². Without drag that is the parabola v0 t + g t²/2, which the two quotients tend to;
/// for a small x they are summed as series, so no drag at all and hardly any drag give the same
/// flight. Computed in f64 with `libm::exp`: the same bits natively and in wasm.
pub fn flight(k: f32, g: [f32; 2], t: f32) -> Flight {
    let (k, t) = (f64::from(k.max(0.0)), f64::from(t));
    let x = k * t;
    let (e, e1, e2) = if x < 1.0e-3 {
        (1.0 - x + x * x / 2.0, 1.0 - x / 2.0 + x * x / 6.0, 0.5 - x / 6.0 + x * x / 24.0)
    } else {
        let e = libm::exp(-x);
        (e, (1.0 - e) / x, (x - 1.0 + e) / (x * x))
    };
    let (reach, drop, pull) = (t * e1, t * t * e2, t * e1);
    Flight {
        reach: reach as f32,
        fall: [(f64::from(g[0]) * drop) as f32, (f64::from(g[1]) * drop) as f32],
        keep: e as f32,
        gain: [(f64::from(g[0]) * pull) as f32, (f64::from(g[1]) * pull) as f32],
    }
}

/// When the picture is and what pulls: what a frame draws the particles with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    /// The picture's time in ticks: the world's tick - 1 + the alpha `render.extract` draws
    /// the parts at (1 while paused: the world as its last tick left it).
    pub time: f64,
    /// Seconds a tick.
    pub dt: f32,
    /// The world's gravity, m/s².
    pub gravity: [f32; 2],
}

/// The clock of a frame now.
pub fn clock(app: &App) -> Clock {
    let alpha = if app.control.paused { 1.0 } else { f64::from(app.alpha()) };
    Clock {
        time: app.world.tick as f64 - 1.0 + alpha,
        dt: super::tick_seconds(&app.world),
        gravity: app.world.try_resource::<PhysicsState>().map_or([0.0, 0.0], |st| st.gravity()),
    }
}

fn lerp(a: f32, b: f32, u: f32) -> f32 {
    a + (b - a) * u
}

/// The sprites of `take` particles of one recipe of a record at `age` seconds.
fn draw_recipe(r: &Record, index: usize, p: &ParticleDef, take: u32, age: f32, gravity: [f32; 2], out: &mut Vec<Sprite>) {
    let fl = flight(p.drag, [gravity[0] * p.gravity, gravity[1] * p.gravity], age);
    let z = layer_z(r.layer.clamp(-MAX_DRAWN_LAYER, MAX_DRAWN_LAYER)) + Z_OFFSET;
    let slides = p.surface == Surface::Slide && r.dir != [0.0, 0.0];
    let (blend, shape) = (
        match p.blend {
            Blend::Add => SpriteBlend::Add,
            Blend::Alpha => SpriteBlend::Alpha,
        },
        match p.shape {
            Shape::Spark => SpriteShape::Spark,
            Shape::Puff => SpriteShape::Puff,
            Shape::Dot => SpriteShape::Dot,
        },
    );
    for i in 0..take {
        let l = launch(p, index, r.seed, i, r.dir);
        if age >= l.life {
            continue;
        }
        let u = age / l.life;
        let size = lerp(p.size[0], p.size[1], u) * l.size;
        let fade = ((1.0 - u) / FADE_OUT).min(1.0);
        let mut color = [0.0f32; 4];
        for (c, (from, to)) in color.iter_mut().zip(p.color[0].iter().zip(p.color[1].iter())) {
            *c = lerp(*from, *to, u);
        }
        color[3] = color[3].min(1.0) * fade;
        if !(size > 0.0 && color[3] > 0.0) {
            continue;
        }
        // where it is, relative to the burst's place, and how it moves
        let mut at = [l.v0[0] * fl.reach + fl.fall[0], l.v0[1] * fl.reach + fl.fall[1]];
        let mut vel = [l.v0[0] * fl.keep + fl.gain[0], l.v0[1] * fl.keep + fl.gain[1]];
        if slides {
            // The surface: it never shows beyond it. One that came back to it stays on it and
            // goes on along it (the flight is linear, so its parts across and along the surface
            // do not depend on each other).
            let depth = at[0] * r.dir[0] + at[1] * r.dir[1];
            if depth < 0.0 {
                at = [at[0] - depth * r.dir[0], at[1] - depth * r.dir[1]];
                let into = vel[0] * r.dir[0] + vel[1] * r.dir[1];
                if into < 0.0 {
                    vel = [vel[0] - into * r.dir[0], vel[1] - into * r.dir[1]];
                }
            }
        }
        let half = 0.5 * size;
        let (mut pos, mut half_length, mut axis) = ([r.pos[0] + at[0], r.pos[1] + at[1]], half, None);
        if p.stretch > 0.0 {
            let speed = (vel[0] * vel[0] + vel[1] * vel[1]).sqrt();
            if speed > 1.0e-6 {
                // Drawn out along its velocity by speed × stretch hundredths of a second (a
                // spark is a streak, a dot a chip or a splinter that flies end on), and never
                // by more than the way it has come: its tail does not reach back behind the
                // place it started from. The particle is the head.
                let along = [vel[0] / speed, vel[1] / speed];
                half_length = 0.5 * speed * (0.01 * p.stretch).min(age);
                if slides {
                    // Its tail stays on the open side too, however it is pulled away.
                    let away = along[0] * r.dir[0] + along[1] * r.dir[1];
                    if away > 0.0 {
                        let depth = at[0] * r.dir[0] + at[1] * r.dir[1];
                        half_length = half_length.min(0.5 * (depth.max(0.0) / away + half));
                    }
                }
                half_length = half_length.max(half);
                let back = half_length - half;
                pos = [pos[0] - along[0] * back, pos[1] - along[1] * back];
                axis = Some(along);
            }
        }
        if !(pos[0].is_finite() && pos[1].is_finite()) {
            continue;
        }
        out.push(Sprite { pos: [pos[0], pos[1], z], half_length, half_width: half, axis, shape, color, blend, layer: 0 });
    }
}

/// The sprites of `records` at `clock`, in drawing order (the records as they come, the
/// recipes of each in their order), and how many particles were left out to stay within
/// [`MAX_DRAWN`].
fn draw<'a>(records: impl Iterator<Item = &'a Record>, clock: &Clock) -> (Vec<Sprite>, usize) {
    // What is alive: (record, recipe, particles, age).
    let mut alive: Vec<(&Record, usize, u32, f32)> = Vec::new();
    let mut total: u64 = 0;
    for r in records {
        let age = ((clock.time - r.born as f64) * f64::from(clock.dt)) as f32;
        // The picture is not there yet (the part still closes on the surface), or NaN.
        if age.is_nan() || age < 0.0 {
            continue;
        }
        for (index, p) in r.recipe.def.particles.iter().enumerate() {
            let n = count_of(p, r.strength);
            if n > 0 && age < p.life {
                alive.push((r, index, n, age));
                total += u64::from(n);
            }
        }
    }
    let budget = MAX_DRAWN as u64;
    let mut out = Vec::with_capacity(total.min(budget) as usize);
    let mut thinned = 0usize;
    for (r, index, n, age) in alive {
        let take = if total <= budget { n } else { (u64::from(n) * budget / total) as u32 };
        thinned += (n - take) as usize;
        draw_recipe(r, index, &r.recipe.def.particles[index], take, age, clock.gravity, &mut out);
    }
    (out, thinned)
}

/// The sprites a frame would feed now: every live particle at the picture's clock. Reads only
/// (no counter moves): for tests and tools.
pub fn sprites(app: &App) -> Vec<Sprite> {
    sprites_at(app, &clock(app))
}

/// [`sprites`] at another clock.
pub fn sprites_at(app: &App, clock: &Clock) -> Vec<Sprite> {
    app.world.runtime::<Pool>().map_or_else(Vec::new, |pool| draw(pool.particles.all(), clock).0)
}

/// A live record, for tests and tools.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    /// The particle recipes of its effect.
    pub particles: Vec<ParticleDef>,
    pub pos: [f32; 2],
    pub layer: i32,
    pub dir: [f32; 2],
    pub strength: f32,
    /// The tick the world is at when the picture shows it at age 0.
    pub born: u64,
    pub seed: u64,
    /// The first tick at which nothing of it is drawn any more.
    pub until: u64,
    /// The particles it made.
    pub made: u32,
    /// It is a burst of a stream (the streams' half of the pool).
    pub streamed: bool,
}

/// The records the pool holds, in drawing order: the streams' as they were made, then those
/// of all other bursts as they were made.
pub fn live(app: &App) -> Vec<Live> {
    app.world.runtime::<Pool>().map_or_else(Vec::new, |pool| {
        let streamed = pool.particles.streamed.len();
        pool.particles
            .all()
            .enumerate()
            .map(|(i, r)| Live {
                streamed: i < streamed,
                particles: r.recipe.def.particles.clone(),
                pos: r.pos,
                layer: r.layer,
                dir: r.dir,
                strength: r.strength,
                born: r.born,
                seed: r.seed,
                until: r.until,
                made: r.made,
            })
            .collect()
    })
}

/// Frame [`ORDER_PARTICLES`]: the live records become the frame's sprites. Without a renderer
/// (nogpu) nothing is computed.
pub(crate) fn feed_system(app: &mut App) {
    let sprites = {
        let Some(mut pool) = pool_now(&app.world) else { return };
        if !app.world.runtime::<RendererStatus>().is_some_and(|s| s.active) {
            return;
        }
        let particles = &mut pool.particles;
        if particles.is_empty() {
            (particles.drawn, particles.thinned) = (0, 0);
            return;
        }
        let (sprites, thinned) = draw(particles.all(), &clock(app));
        (particles.drawn, particles.thinned) = (sprites.len(), thinned);
        particles.frames += 1;
        sprites
    };
    if sprites.is_empty() {
        return;
    }
    let mut frame = app.world.runtime_or_default::<Sprites>();
    let mut feed = frame.feed(FEEDER);
    let fed = feed.extend(sprites);
    drop(frame);
    if let Some(mut pool) = app.world.runtime_mut::<Pool>() {
        pool.particles.drawn = fed;
    }
}
