//! Bodies and materials: what a thing is made of (docs/systems/body.md).
//!
//! - `body.Body` on an entity names its material and, optionally, its volume and what it
//!   overrides of the material (friction, restitution, look).
//! - `body.Materials` is the table of materials: a resource, so simulation state, in snapshots
//!   and saves. A world without a table gets the built-in one: `tables/materials.json` of the
//!   mounted packages, in package order (a later package adds and replaces).
//! - [`apply`] is the one writer, for an entity with a `body.Body`, of
//!   `physics.Collider.friction` / `.restitution`, of `physics.MassProps` mass and inertia (when
//!   the body states a volume), of `render.Visual.material` (when it states a look) and of
//!   `physics.Collider.impact_threshold` (its own, else a multiple of a dynamic body's weight,
//!   else none: what makes physics report the hits the `effect` plugin turns into sound). It
//!   writes only what differs, so applying twice changes nothing.
//! - `body.destroy` marks a body (`body.Destroy`). The tick announces it (the `destroyed`
//!   signal), the scripts of that tick run, then it is removed through `build::delete`.
//!
//! The built-in table is a runtime registry like the part catalog: derived from the mounted
//! packages, not state. The table of a world is state: once a world has one, the packages'
//! files no longer change it. A world never gets its table inside a tick.
use crate::catalog::Skipped;
use crate::hand::Hand;
use crate::results;
use gv_assets::scene::{CaptureOptions, Dropped, Placement, capture_entities, spawn_resolved};
use gv_assets::{AssetId, AssetPath, Assets, LoadState, Priority};
use gv_core::{
    ApiError, App, Component, Deserialize, Entity, JsonSchema, Plugin, Resource, Serialize, Signal, Stage, Transform2D, Value, World, json,
    spec,
};
use gv_physics::{BodyKind, Collider, DepthLayer, MAX_IMPACT_THRESHOLD, MassMode, MassProps, RigidBody, sync_world};
use gv_render::Visual;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The materials table of a package: `<package>:/tables/materials.json`.
pub const TABLE_FILE: &str = "/tables/materials.json";
/// Most materials of a table.
pub const MAX_MATERIALS: usize = 256;
/// Longest name of a material, an effect, a tag or a property (bytes).
pub const MAX_NAME: usize = 64;
/// Longest look (a `render.Visual.material` key, bytes).
pub const MAX_LOOK: usize = 256;
/// Most effects, tags and properties of one material (each).
pub const MAX_ENTRIES: usize = 32;
/// Densities a material may have, kg/m³ (aerogel is 1, osmium 22 590).
pub const MIN_DENSITY: f32 = 1.0e-3;
pub const MAX_DENSITY: f32 = 1.0e6;
/// The highest friction coefficient (rubber on rubber is about 1.2).
pub const MAX_FRICTION: f32 = 10.0;
/// The largest volume of a body, m³ (a cube 100 m wide).
pub const MAX_VOLUME: f32 = 1.0e6;
/// A body's mass is left alone while it is within this of density × volume (relative).
pub const MASS_TOLERANCE: f64 = 1.0e-6;
/// The effect of a material that a destroyed body plays (`Material.effects`).
pub const DESTROY_EFFECT: &str = "destroy";
/// The effect of a material that a body plays when it hits something (`Material.effects`).
pub const IMPACT_EFFECT: &str = "impact";
/// A dynamic body reports a hit (`physics.Collider.impact_threshold`) when the force of a
/// contact rises above this many times its weight. Not a whole number on purpose: a stack of
/// n equal bodies presses with n weights, and a load that sits on the threshold would cross it
/// again with every tremble.
pub const IMPACT_WEIGHTS: f32 = 3.5;
/// The gravity a body's weight is taken at for its impact threshold, m/s²: Earth's, whatever
/// the world's gravity is set to (the threshold is state and must not follow a setting).
pub const IMPACT_GRAVITY: f32 = 9.81;
/// The lowest impact threshold a body is given, newtons: the lightest parts are not asked to
/// report forces the solver's own noise reaches.
pub const IMPACT_FLOOR: f32 = 0.05;
/// Tick order of the system that applies every body (after `build.prepare`, before the hands).
pub const ORDER_APPLY: i32 = 185;
/// PostTick order of the announcement of marked bodies (before `script.signals`, 900).
pub const ORDER_ANNOUNCE: i32 = 890;
/// PostTick order of the removal of announced bodies (after `script.signals`).
pub const ORDER_REMOVE: i32 = 910;

// ------------------------------------------------------------------------------------ validation

/// Checks of what a body or a material may say. The `de_*` functions are `deserialize_with`
/// adapters: a value that fails is refused wherever it comes from (entity.spawn / set / patch,
/// world.set_resource, scenes, snapshots, saves, API params), with a message naming the rule.
mod check {
    use super::*;
    use serde::{Deserializer, de::Error as _};

    /// The name of a material in a table.
    pub(super) fn name(s: &str) -> Result<(), String> {
        let ok = !s.is_empty()
            && s.len() <= MAX_NAME
            && s.as_bytes()[0].is_ascii_lowercase()
            && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'));
        if ok {
            Ok(())
        } else {
            Err(format!(
                "'{}' is not a material name: a lower-case letter, then lower-case letters, digits, '_', '-' or '.' ({MAX_NAME} at most)",
                clip(s)
            ))
        }
    }
    /// A key or a value of a material's open maps: not empty, short.
    pub(super) fn word(what: &str, s: &str) -> Result<(), String> {
        if !s.is_empty() && s.len() <= MAX_NAME { Ok(()) } else { Err(format!("{what} '{}' must be 1..={MAX_NAME} bytes long", clip(s))) }
    }
    /// A string for a message: what was sent, cut to a line.
    pub(super) fn clip(s: &str) -> String {
        if s.len() <= 80 { s.to_string() } else { format!("{}… ({} bytes)", s.chars().take(40).collect::<String>(), s.len()) }
    }
    /// The materials of a table file, each stated once. JSON lets a key be written twice and
    /// a map takes the last one without a word: in a long table that is a slip, so the file
    /// is refused and names the material.
    pub(super) fn stated_once<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Material>, D::Error> {
        struct Once;
        impl<'de> serde::de::Visitor<'de> for Once {
            type Value = BTreeMap<String, Material>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("the materials by name")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = BTreeMap::new();
                while let Some(name) = map.next_key::<String>()? {
                    if out.contains_key(&name) {
                        return Err(A::Error::custom(format!(
                            "material '{}' is stated twice in this file: state it once (a map keeps only the last one)",
                            clip(&name)
                        )));
                    }
                    let material: Material = map.next_value()?;
                    out.insert(name, material);
                }
                Ok(out)
            }
        }
        d.deserialize_map(Once)
    }
    pub(super) fn density(v: f32) -> Result<f32, String> {
        if v.is_finite() && (MIN_DENSITY..=MAX_DENSITY).contains(&v) {
            Ok(v)
        } else {
            Err(format!("density must be {MIN_DENSITY:e}..={MAX_DENSITY:e} kg/m³, got {v:e} (steel is 7850)"))
        }
    }
    pub(super) fn friction(v: f32) -> Result<f32, String> {
        if v.is_finite() && (0.0..=MAX_FRICTION).contains(&v) {
            Ok(v)
        } else {
            Err(format!("friction must be 0..={MAX_FRICTION}, got {v:e} (steel is about 0.5, rubber 1)"))
        }
    }
    pub(super) fn restitution(v: f32) -> Result<f32, String> {
        if v.is_finite() && (0.0..=1.0).contains(&v) { Ok(v) } else { Err(format!("restitution must be 0..=1, got {v:e}")) }
    }
    pub(super) fn volume(v: f32) -> Result<f32, String> {
        if v.is_finite() && v > 0.0 && v <= MAX_VOLUME {
            Ok(v)
        } else {
            Err(format!("volume must be > 0 and <= {MAX_VOLUME:e} m³, got {v:e} (a 20 mm cube is 8e-6)"))
        }
    }
    pub(super) fn impact_threshold(v: f32) -> Result<f32, String> {
        if v.is_finite() && v > 0.0 && v <= MAX_IMPACT_THRESHOLD {
            Ok(v)
        } else {
            Err(format!(
                "impact_threshold must be a force in newtons, > 0 and <= {MAX_IMPACT_THRESHOLD:e}, got {v:e} (a 40 g weight weighs 0.39 N; leave it out for {IMPACT_WEIGHTS} times the body's weight)"
            ))
        }
    }
    pub(super) fn look(s: &str) -> Result<(), String> {
        if s.len() <= MAX_LOOK {
            Ok(())
        } else {
            Err(format!(
                "look must be a render.Visual material key of at most {MAX_LOOK} bytes (\"pm/steel_brushed\"), got {} bytes",
                s.len()
            ))
        }
    }
    /// The material a body states: any short string (one the table lacks is the default material).
    pub(super) fn stated(s: &str) -> Result<(), String> {
        if s.len() <= MAX_NAME {
            Ok(())
        } else {
            Err(format!("material must be a name of at most {MAX_NAME} bytes, got {} bytes", s.len()))
        }
    }
    pub(super) fn count(what: &str, n: usize, max: usize) -> Result<(), String> {
        if n <= max { Ok(()) } else { Err(format!("{n} {what}, {max} at most")) }
    }
    pub(super) fn effects(m: &BTreeMap<String, String>) -> Result<(), String> {
        count("effects", m.len(), MAX_ENTRIES)?;
        m.iter().try_for_each(|(k, v)| word("the event", k).and_then(|()| word("the effect", v)))
    }
    pub(super) fn tags(s: &BTreeSet<String>) -> Result<(), String> {
        count("tags", s.len(), MAX_ENTRIES)?;
        s.iter().try_for_each(|t| word("the tag", t))
    }
    pub(super) fn props(m: &BTreeMap<String, f32>) -> Result<(), String> {
        count("props", m.len(), MAX_ENTRIES)?;
        m.iter().try_for_each(|(k, v)| {
            word("the property", k)?;
            if v.is_finite() { Ok(()) } else { Err(format!("the property '{k}' must be a finite number, got {v:e}")) }
        })
    }
    pub(super) fn table(m: &BTreeMap<String, Material>) -> Result<(), String> {
        count("materials", m.len(), MAX_MATERIALS)?;
        m.keys().try_for_each(|k| name(k))
    }

    pub fn de_density<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        density(f32::deserialize(d)?).map_err(D::Error::custom)
    }
    pub fn de_friction<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        friction(f32::deserialize(d)?).map_err(D::Error::custom)
    }
    pub fn de_restitution<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        restitution(f32::deserialize(d)?).map_err(D::Error::custom)
    }
    fn opt<'de, D: Deserializer<'de>>(d: D, f: fn(f32) -> Result<f32, String>) -> Result<Option<f32>, D::Error> {
        Option::<f32>::deserialize(d)?.map(f).transpose().map_err(D::Error::custom)
    }
    pub fn de_opt_volume<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        opt(d, volume)
    }
    pub fn de_opt_friction<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        opt(d, friction)
    }
    pub fn de_opt_restitution<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        opt(d, restitution)
    }
    pub fn de_opt_impact_threshold<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        opt(d, impact_threshold)
    }
    pub fn de_look<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        look(&s).map_err(D::Error::custom)?;
        Ok(s)
    }
    pub fn de_opt_look<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        s.as_deref().map_or(Ok(()), look).map_err(D::Error::custom)?;
        Ok(s)
    }
    pub fn de_stated<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        stated(&s).map_err(D::Error::custom)?;
        Ok(s)
    }
    pub fn de_opt_stated<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        s.as_deref().map_or(Ok(()), stated).map_err(D::Error::custom)?;
        Ok(s)
    }
    /// A material's name in a table (API params).
    pub fn de_name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        name(&s).map_err(D::Error::custom)?;
        Ok(s)
    }
    /// `body.Materials.default`: empty (no table yet) or a material name.
    pub fn de_default<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        if !s.is_empty() {
            name(&s).map_err(D::Error::custom)?;
        }
        Ok(s)
    }
    /// The name of an effect, when one is stated.
    pub fn de_opt_effect<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
        let s = Option::<String>::deserialize(d)?;
        s.as_deref().map_or(Ok(()), |e| word("the effect", e)).map_err(D::Error::custom)?;
        Ok(s)
    }
    pub fn de_effects<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
        let m = BTreeMap::<String, String>::deserialize(d)?;
        effects(&m).map_err(D::Error::custom)?;
        Ok(m)
    }
    pub fn de_tags<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeSet<String>, D::Error> {
        let s = BTreeSet::<String>::deserialize(d)?;
        tags(&s).map_err(D::Error::custom)?;
        Ok(s)
    }
    pub fn de_props<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, f32>, D::Error> {
        let m = BTreeMap::<String, f32>::deserialize(d)?;
        props(&m).map_err(D::Error::custom)?;
        Ok(m)
    }
    pub fn de_table<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Material>, D::Error> {
        let m = BTreeMap::<String, Material>::deserialize(d)?;
        table(&m).map_err(D::Error::custom)?;
        Ok(m)
    }
}

// ------------------------------------------------------------------------------------ state

/// `body.Body`: what the entity is made of. Minimal form: `{"material": "steel"}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Body {
    /// Its material: a name of `body.Materials` (`body.materials` lists them). A name the table
    /// does not have (or none) stands for the table's default material; `body.info` says so.
    #[serde(default, deserialize_with = "check::de_stated")]
    pub material: String,
    /// Its volume, m³ (> 0, at most 1e6). With one, its mass is the material's density × volume
    /// and its inertia follows the mass. Without one its `physics.MassProps` stand as written.
    #[serde(default, deserialize_with = "check::de_opt_volume")]
    pub volume: Option<f32>,
    /// Its friction (0..=10), instead of the material's.
    #[serde(default, deserialize_with = "check::de_opt_friction")]
    pub friction: Option<f32>,
    /// Its restitution (0..=1), instead of the material's.
    #[serde(default, deserialize_with = "check::de_opt_restitution")]
    pub restitution: Option<f32>,
    /// What it looks like: a `render.Visual.material` key ("pm/copper"). None or empty leaves
    /// the visual as it is (a cooked part keeps the materials baked into its mesh).
    #[serde(default, deserialize_with = "check::de_opt_look")]
    pub look: Option<String>,
    /// How hard a hit on it must be to be reported (and heard), newtons (> 0, at most 1e18):
    /// the `impact_threshold` of its collider. Without one a dynamic body whose mass is known
    /// gets 3.5 times its weight (at least 0.05 N), and any other body's collider is left as
    /// written.
    #[serde(default, deserialize_with = "check::de_opt_impact_threshold")]
    pub impact_threshold: Option<f32>,
}
impl Component for Body {
    const NAME: &'static str = "body.Body";
}

/// `body.Destroy`: the entity is to be destroyed (`body.destroy` writes it). The next tick
/// announces it and removes it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Destroy {
    /// The effect to play, instead of the `destroy` effect of its material.
    #[serde(default, deserialize_with = "check::de_opt_effect")]
    pub effect: Option<String>,
    /// The `destroyed` signal was sent: it is removed at the end of that tick. A note the
    /// tick writes for whoever reads the mark while the signal is delivered, not something a
    /// mark can claim: one that arrives saying `true` is announced like any other.
    #[serde(default)]
    pub announced: bool,
}
impl Component for Destroy {
    const NAME: &'static str = "body.Destroy";
}

/// A body whose `destroyed` signal this tick sent (`body.announce`): what `body.remove` goes
/// by. An event, so it is born and gone inside the tick and no input can stand in for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Announced(pub Entity);

/// One material of `body.Materials`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Material {
    /// Density, kg/m³ (1e-3..=1e6): a body with a volume weighs density × volume.
    #[serde(deserialize_with = "check::de_density")]
    pub density: f32,
    /// Coulomb friction coefficient (0..=10); two bodies in contact average theirs.
    #[serde(deserialize_with = "check::de_friction")]
    pub friction: f32,
    /// Bounciness, 0..=1 (default 0).
    #[serde(default, deserialize_with = "check::de_restitution")]
    pub restitution: f32,
    /// What it looks like: a `render.Visual.material` key ("pm/steel_brushed"); empty = none.
    /// `body.set {material}` gives a body this look.
    #[serde(default, deserialize_with = "check::de_look")]
    pub look: String,
    /// Event -> effect name (impact, scrape, destroy): what later features play.
    #[serde(default, deserialize_with = "check::de_effects")]
    pub effects: BTreeMap<String, String>,
    /// What it is (metal, weldable, conductive…): names later features ask for.
    #[serde(default, deserialize_with = "check::de_tags")]
    pub tags: BTreeSet<String>,
    /// Further numbers by name (finite): where later features put what they need.
    #[serde(default, deserialize_with = "check::de_props")]
    pub props: BTreeMap<String, f32>,
}

/// `body.Materials`: the materials of this world.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Materials {
    /// The material of a body that states none, or one the table does not have. Empty = this
    /// world has no table yet: it gets the packages' one before the next tick.
    #[serde(deserialize_with = "check::de_default")]
    pub default: String,
    /// The materials by name (256 at most).
    #[serde(deserialize_with = "check::de_table")]
    pub materials: BTreeMap<String, Material>,
}
impl Resource for Materials {
    const NAME: &'static str = "body.Materials";
    fn check_invariants(&self) -> Result<(), String> {
        check::table(&self.materials)?;
        if self.default.is_empty() || self.materials.contains_key(&self.default) {
            Ok(())
        } else {
            Err(format!(
                "default is '{}', which is not one of the materials ({}): name one of them, or leave it empty for the packages' table",
                check::clip(&self.default),
                self.materials.keys().take(12).cloned().collect::<Vec<_>>().join(", ")
            ))
        }
    }
}

/// The material a name stands for.
pub struct Resolved<'a> {
    /// Its name in the table.
    pub name: &'a str,
    pub material: &'a Material,
    /// The table has the stated name (false: this is the default material).
    pub known: bool,
}

impl Materials {
    /// Does this world have a table?
    pub fn filled(&self) -> bool {
        !self.default.is_empty()
    }
    /// The material `stated` stands for: that one, else the default. None without a table.
    pub fn resolve(&self, stated: &str) -> Option<Resolved<'_>> {
        if let Some((name, material)) = self.materials.get_key_value(stated) {
            return Some(Resolved { name, material, known: true });
        }
        let (name, material) = self.materials.get_key_value(self.default.as_str())?;
        Some(Resolved { name, material, known: false })
    }
    fn unknown(&self, method: &str, name: &str) -> ApiError {
        let names: Vec<&str> = self.materials.keys().map(String::as_str).collect();
        ApiError::invalid(format!("{method}: unknown material '{}'", check::clip(name)))
            .hint("body.materials lists the materials; body.define_material adds one")
            .with("similar", json!(gv_core::registry::similar(name, names.iter().copied())))
            .with("materials", json!(names))
    }
}

// ------------------------------------------------------------------------------------ built-in table

/// A `tables/materials.json`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableFile {
    /// For people.
    #[serde(default)]
    #[allow(dead_code)]
    doc: Option<String>,
    /// The default material from this package on.
    #[serde(default)]
    default: Option<String>,
    /// Materials this package adds or replaces, each stated once.
    #[serde(default, deserialize_with = "check::stated_once")]
    materials: BTreeMap<String, Material>,
}

/// The table when no package has one: one plain material, so that everything has a material.
fn fallback() -> Materials {
    let plain = Material {
        density: 1000.0,
        friction: 0.5,
        restitution: 0.0,
        look: String::new(),
        effects: BTreeMap::new(),
        tags: BTreeSet::new(),
        props: BTreeMap::new(),
    };
    Materials { default: "plain".into(), materials: BTreeMap::from([("plain".to_string(), plain)]) }
}

/// The built-in table as it was last read, and what it was read from.
pub(crate) struct Registry {
    table: Arc<Materials>,
    /// It was read from the mounted packages at least once.
    built: bool,
    /// `Assets::mount_generation` of `table`.
    mounted: Option<u64>,
    /// The table files with their `Assets::generation` then (one read again makes it stale).
    sources: Vec<(AssetId, u64)>,
    /// Table files that were left out, with why.
    skipped: Vec<Skipped>,
    /// What the last pass over every body left behind ([`apply_all`]), for the tick to know
    /// that nothing was written since.
    clean: Option<Clean>,
}

impl Default for Registry {
    fn default() -> Self {
        Registry { table: Arc::new(fallback()), built: false, mounted: None, sources: Vec::new(), skipped: Vec::new(), clean: None }
    }
}

pub(crate) fn in_tick(app: &App) -> bool {
    app.running_stage().is_some_and(|s| s != Stage::Frame)
}

/// The built-in table as the packages gave it last (the plain one before they were read).
pub fn builtin(world: &World) -> Arc<Materials> {
    world.runtime::<Registry>().map_or_else(|| Arc::new(fallback()), |r| r.table.clone())
}

fn up_to_date(reg: &Registry, assets: &Assets) -> bool {
    assets.is_mounted()
        && reg.built
        && reg.mounted == Some(assets.mount_generation())
        && reg.sources.iter().all(|(id, generation)| assets.generation(*id) == *generation)
}

/// Why a table file of a bundle is not read (`body.materials` lists the file with it).
pub const BUNDLE_TABLE_REASON: &str = "a bundle adds no materials (docs/systems/bundles.md): what things are made of is a package's to say; use body.define_material, or a scene's body.Materials resource";

/// The table files of the mounted packages, in package order, and those of imported bundles,
/// which add none, like kinds: what things are made of is not theirs to change. A bundle's
/// table file is listed as left out with that reason, so the rule is not something to guess.
fn table_files(assets: &Assets) -> (Vec<String>, Vec<Skipped>) {
    let (mut files, mut left_out) = (Vec::new(), Vec::new());
    for m in assets.vfs().mounts.iter().filter(|m| m.files.contains_key(TABLE_FILE)) {
        let file = format!("{}:{TABLE_FILE}", m.id);
        if m.is_bundle() {
            left_out.push(Skipped { file, reason: BUNDLE_TABLE_REASON.into() });
        } else {
            files.push(file);
        }
    }
    (files, left_out)
}

/// The bytes of a table file: read now where files can be read at once (native, node), else
/// requested with priority critical (`Ok(None)` while they load, so the loading gates hold).
pub(crate) fn read(app: &App, path: &str) -> Result<Option<Arc<[u8]>>, String> {
    let Some(mut assets) = app.world.runtime_mut::<Assets>() else { return Err("no assets".into()) };
    if assets.has_sync_io() && assets.is_mounted() {
        return match assets.load_now(path) {
            Ok(_) => Ok(assets.ready_bytes(path)),
            Err(e) => Err(e.message),
        };
    }
    let id = assets.request(path, Priority::Critical)?;
    if let LoadState::Failed(why) = assets.state(id) {
        return Err(why);
    }
    Ok(assets.ready_bytes(path))
}

/// `table` with the materials of one file on top, or why the file is left out.
fn merged(table: &Materials, bytes: &[u8]) -> Result<Materials, String> {
    let file: TableFile = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let mut next = table.clone();
    for (name, m) in file.materials {
        check::name(&name)?;
        next.materials.insert(name, m);
    }
    check::count("materials", next.materials.len(), MAX_MATERIALS)?;
    if let Some(d) = file.default {
        if !next.materials.contains_key(&d) {
            return Err(format!("default is '{}', which is not a material of this file or of a package below it", check::clip(&d)));
        }
        next.default = d;
    }
    Ok(next)
}

/// Bring the built-in table up to date with the mounted packages. True when it is the one they
/// give; false while packages are mounting or a table file is loading. Never reads inside a
/// tick: there the table is the one the tick started with.
pub(crate) fn refresh(app: &App) -> bool {
    let (mounted, (files, mut skipped), warned) = {
        let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
        if in_tick(app) {
            return reg.built;
        }
        let Some(assets) = app.world.runtime::<Assets>() else {
            // No packages at all: the plain table.
            reg.built = true;
            return true;
        };
        if up_to_date(&reg, &assets) {
            return true;
        }
        if !assets.is_mounted() {
            return false;
        }
        (assets.mount_generation(), table_files(&assets), reg.skipped.clone())
    };
    let (mut table, mut used) = (Materials::default(), 0);
    for path in &files {
        let next = match read(app, path) {
            Ok(Some(bytes)) => merged(&table, &bytes),
            Ok(None) => return false,
            Err(why) => Err(why),
        };
        match next {
            Ok(next) => {
                table = next;
                used += 1;
            }
            Err(reason) => skipped.push(Skipped { file: path.clone(), reason }),
        }
    }
    if table.materials.is_empty() {
        table = fallback();
    } else if table.default.is_empty() {
        // No file names a default: the first material by name.
        table.default = table.materials.keys().next().cloned().unwrap_or_default();
        log::warn!(target: "body", "no {TABLE_FILE} names a default material: '{}' is the default", table.default);
    }
    let generations: Vec<(AssetId, u64)> = {
        let Some(assets) = app.world.runtime::<Assets>() else { return false };
        if !assets.is_mounted() || assets.mount_generation() != mounted {
            return false;
        }
        let mut ids = BTreeSet::new();
        for path in &files {
            let Ok(p) = AssetPath::parse(path) else { continue };
            ids.insert(p.id());
            if let Ok(r) = assets.vfs().resolve(&p) {
                ids.insert(r.canonical.id());
            }
        }
        ids.into_iter().map(|id| (id, assets.generation(id))).collect()
    };
    for s in skipped.iter().filter(|s| !warned.contains(s)) {
        log::warn!(target: "body", "materials table {} left out: {}", s.file, s.reason);
    }
    log::info!(target: "body", "materials table: {} material(s) from {used} file(s), default '{}'", table.materials.len(), table.default);
    let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
    reg.table = Arc::new(table);
    reg.sources = generations;
    reg.skipped = skipped;
    reg.built = true;
    reg.mounted = Some(mounted);
    true
}

/// Does this world have a materials table?
pub fn has_table(world: &World) -> bool {
    world.try_resource::<Materials>().is_some_and(|t| t.filled())
}

/// The table a world without one is given: what its table already says stays (a scene may have
/// added materials before the packages' table arrived), the built-in materials go under it,
/// and the default is the built-in one. None while the packages' table is not known (they
/// are mounting, a table file is loading) and inside a tick. Stores nothing.
fn filled(app: &App) -> Option<Materials> {
    if in_tick(app) || !refresh(app) {
        return None;
    }
    let mut table = app.world.try_resource::<Materials>()?.clone();
    let built = builtin(&app.world);
    // The default first: it must be there whatever the limit leaves out.
    let first = built.materials.get_key_value(&built.default);
    for (name, m) in first.into_iter().chain(built.materials.iter()) {
        if table.materials.len() >= MAX_MATERIALS {
            break;
        }
        table.materials.entry(name.clone()).or_insert_with(|| m.clone());
    }
    if table.materials.contains_key(&built.default) {
        table.default = built.default.clone();
    } else if let Some(name) = table.materials.keys().next().cloned() {
        // A full table of other materials: one of them is the default.
        table.default = name;
    }
    table.filled().then_some(table)
}

/// Give this world the built-in table if it has none ([`filled`]). True when it has a table
/// afterwards. Never inside a tick.
pub(crate) fn fill(app: &App) -> bool {
    if has_table(&app.world) {
        return true;
    }
    let Some(next) = filled(app) else { return false };
    *app.world.resource_mut::<Materials>() = next;
    true
}

/// A new world: its table is the built-in one again (`project.new`). Returns the table it had,
/// for [`put_back`] when the new world does not come to be.
pub(crate) fn reset(app: &App) -> Materials {
    if !in_tick(app) {
        refresh(app);
    }
    let built = app.world.runtime::<Registry>().filter(|r| r.built).map(|r| r.table.clone());
    let next = built.map_or_else(Materials::default, |t| (*t).clone());
    std::mem::replace(&mut *app.world.resource_mut::<Materials>(), next)
}

/// Undo a [`reset`].
pub(crate) fn put_back(app: &App, table: Materials) {
    *app.world.resource_mut::<Materials>() = table;
}

fn still_loading(method: &str) -> ApiError {
    ApiError::bad_state(format!("{method}: the materials table is still loading ({TABLE_FILE} of the packages)"))
        .hint("call engine.wait_ready, then try again")
        .with("loading", json!({"body": 1}))
}

/// Ok when this world has its table (given now, when it had none), else the error that it is
/// still loading. For what changes the world; a read goes through [`reading`].
pub fn ready(app: &App, method: &str) -> Result<(), ApiError> {
    if fill(app) { Ok(()) } else { Err(still_loading(method)) }
}

/// Answer a read from this world's table. A world that has none yet (the frame before the
/// prefetch gave it one, or right after `world.set_resource` emptied it) is answered from the
/// table it is about to get, which is **not stored**: a read leaves the state as it is.
fn reading<R>(app: &App, method: &str, f: impl FnOnce(&Materials) -> R) -> Result<R, ApiError> {
    if has_table(&app.world) {
        return Ok(f(&app.world.resource::<Materials>()));
    }
    filled(app).map(|table| f(&table)).ok_or_else(|| still_loading(method))
}

// ------------------------------------------------------------------------------------ apply

/// What applying a body would write.
#[derive(Default)]
struct Plan {
    friction: Option<f32>,
    restitution: Option<f32>,
    /// The mass properties to store (mass and inertia of the body's volume).
    mass: Option<MassProps>,
    look: bool,
    /// The impact threshold to give its collider (`Some(None)`: none, where it holds one).
    threshold: Option<Option<f32>>,
    /// Why not all of it can be applied.
    problem: Option<String>,
}

impl Plan {
    fn writes(&self) -> bool {
        self.friction.is_some() || self.restitution.is_some() || self.mass.is_some() || self.look || self.threshold.is_some()
    }
}

/// The mass a body is known to have from its components: the one its `physics.MassProps`
/// state for the whole body. None when physics works it out from the collider.
fn known_mass(mass: Option<&MassProps>) -> Option<f32> {
    mass.filter(|m| m.mode == MassMode::Replace).map(|m| m.mass)
}

fn is_dynamic(rigid: Option<&RigidBody>) -> bool {
    rigid.is_some_and(|rb| rb.kind == BodyKind::Dynamic)
}

/// The impact threshold the collider of `body` is given: its own when it states one; else,
/// for a dynamic body of known mass, [`IMPACT_WEIGHTS`] times its weight at
/// [`IMPACT_GRAVITY`], at least [`IMPACT_FLOOR`]. None: it has none (a fixed or kinematic
/// body, a mass physics derives from the collider), and its collider is given none: a pair
/// takes the threshold of its dynamic body. So the threshold follows what the body is now,
/// not what it was (a part made fixed does not keep the weight it had).
fn threshold_of(body: &Body, dynamic: bool, mass: Option<f32>) -> Option<f32> {
    if body.impact_threshold.is_some() {
        return body.impact_threshold;
    }
    let mass = mass.filter(|m| dynamic && m.is_finite() && *m > 0.0)?;
    Some((IMPACT_WEIGHTS * IMPACT_GRAVITY * mass).clamp(IMPACT_FLOOR, MAX_IMPACT_THRESHOLD))
}

/// Is the mass a body has (`now`) the one its material and volume give (`target`), within
/// [`MASS_TOLERANCE`] of it? A target that is no number is not (the comparison is not negated).
fn mass_stands(target: f32, now: f32) -> bool {
    let (t, m) = (f64::from(target), f64::from(now));
    (t - m).abs() <= MASS_TOLERANCE * t
}

/// Could applying `body`, made of `m`, write something? The cheap half of [`plan`], on the
/// components at hand: false means that [`plan`] would write nothing (true: ask it).
fn differs(
    body: &Body,
    m: &Material,
    collider: Option<&Collider>,
    mass: Option<&MassProps>,
    rigid: Option<&RigidBody>,
    visual: Option<&Visual>,
) -> bool {
    if let Some(c) = collider {
        if c.friction != body.friction.unwrap_or(m.friction) || c.restitution != body.restitution.unwrap_or(m.restitution) {
            return true;
        }
        // The mass as stored: one that is not the volume's is caught below.
        if c.impact_threshold != threshold_of(body, is_dynamic(rigid), known_mass(mass)) {
            return true;
        }
    }
    if let Some(volume) = body.volume
        && !mass.is_some_and(|mp| mp.mode == MassMode::Replace && mass_stands(m.density * volume, mp.mass))
    {
        return true;
    }
    match (body.look.as_deref(), visual) {
        (Some(look), Some(v)) => !look.is_empty() && v.material != look,
        _ => false,
    }
}

/// The mass properties a body of `density` and `volume` gets, when they differ from the ones
/// it has: its mass becomes density × volume and its inertia is scaled with it; the centre is
/// never touched. `Ok(None)`: the mass it has is within [`MASS_TOLERANCE`] of that. `Err`: the
/// result is not something physics takes, so nothing is written.
///
/// The mass is the body's whole mass (`mode: replace`). Mass properties stated as an addition
/// to the colliders' own (`mode: add`) say what is added, not what the body weighs, so they
/// are replaced like missing ones: the mass, with centre and inertia left to physics (the
/// colliders' centroid and their shape inertia at that mass).
fn mass_for(world: &World, density: f32, volume: f32, now: Option<&MassProps>) -> Result<Option<MassProps>, String> {
    let target = density * volume;
    let next = match now {
        Some(mp) if mp.mode == MassMode::Replace => {
            if mass_stands(target, mp.mass) {
                return Ok(None);
            }
            let (t, m) = (f64::from(target), f64::from(mp.mass));
            MassProps { mass: target, inertia: mp.inertia.map(|i| (f64::from(i) * (t / m)) as f32), ..mp.clone() }
        }
        _ => MassProps { mass: target, center: None, inertia: None, mode: MassMode::Replace },
    };
    // What physics.MassProps itself refuses (a mass or an inertia outside its range, no number)
    // is never stored.
    let value = serde_json::to_value(&next).map_err(|e| e.to_string())?;
    match world.check_json(<MassProps as Component>::NAME, value) {
        Ok(()) => Ok(Some(next)),
        Err(e) => Err(format!("density {density} kg/m³ × volume {volume:e} m³ = {target:e} kg is not a mass a body can have: {e}")),
    }
}

/// Why the body `e` is not all its `body.Body` says (what `body.info` reports as `problem`).
pub(crate) fn problem(world: &World, e: Entity) -> Option<String> {
    let table = world.try_resource::<Materials>()?;
    let body = world.get::<Body>(e)?;
    plan(world, &table, e, &body).problem
}

fn plan(world: &World, table: &Materials, e: Entity, body: &Body) -> Plan {
    let mut p = Plan::default();
    let Some(r) = table.resolve(&body.material) else { return p };
    let m = r.material;
    let (friction, restitution) = (body.friction.unwrap_or(m.friction), body.restitution.unwrap_or(m.restitution));
    if let Some(c) = world.get::<Collider>(e) {
        p.friction = (c.friction != friction).then_some(friction);
        p.restitution = (c.restitution != restitution).then_some(restitution);
    }
    let stored = world.get::<MassProps>(e);
    if let Some(volume) = body.volume {
        match mass_for(world, m.density, volume, stored.as_deref()) {
            Ok(mass) => p.mass = mass,
            Err(why) => p.problem = Some(why),
        }
    }
    if let Some(look) = body.look.as_deref().filter(|l| !l.is_empty()) {
        p.look = world.get::<Visual>(e).is_some_and(|v| v.material != look);
    }
    // The threshold of the mass it has once this plan is carried out.
    if let Some(c) = world.get::<Collider>(e) {
        let mass = p.mass.as_ref().map(|mp| mp.mass).or_else(|| known_mass(stored.as_deref()));
        let dynamic = is_dynamic(world.get::<RigidBody>(e).as_deref());
        let threshold = threshold_of(body, dynamic, mass);
        p.threshold = (c.impact_threshold != threshold).then_some(threshold);
    }
    p
}

fn commit(world: &World, e: Entity, body: &Body, p: Plan) {
    if (p.friction.is_some() || p.restitution.is_some() || p.threshold.is_some())
        && let Some(mut c) = world.get_mut::<Collider>(e)
    {
        c.friction = p.friction.unwrap_or(c.friction);
        c.restitution = p.restitution.unwrap_or(c.restitution);
        if let Some(threshold) = p.threshold {
            c.impact_threshold = threshold;
        }
    }
    if let Some(mass) = p.mass {
        world.store_mut::<MassProps>().insert(e, mass);
    }
    if p.look
        && let (Some(look), Some(mut v)) = (body.look.as_deref(), world.get_mut::<Visual>(e))
    {
        v.material = look.to_string();
    }
}

/// [`apply`] with the table at hand. Returns whether a component was written.
fn apply_in(world: &World, table: &Materials, e: Entity) -> bool {
    let Some(body) = world.get::<Body>(e) else { return false };
    let p = plan(world, table, e, &body);
    let writes = p.writes();
    if writes {
        commit(world, e, &body, p);
    }
    writes
}

/// Make the components of `e` what its `body.Body` and the materials table say: friction and
/// restitution of its collider (its own, else the material's), mass and inertia of its
/// `physics.MassProps` when it states a volume (see [`mass_for`]), the material of its
/// `render.Visual` when it states a look, and the impact threshold of its collider (see
/// [`threshold_of`]). The one writer of these for an entity with a Body.
/// It writes a component only when a value differs and never stores a number physics refuses,
/// so applying again changes nothing. Returns whether something was written. An entity without
/// a Body, or a world without a table yet, is left alone.
pub fn apply(app: &mut App, e: Entity) -> bool {
    if !fill(app) {
        return false;
    }
    let world = &app.world;
    let Some(table) = world.try_resource::<Materials>() else { return false };
    apply_in(world, &table, e)
}

/// The write versions (`World::store_version`) of everything a body's application reads or
/// writes: while they are the same, nothing of it was written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Seen {
    bodies: u64,
    table: u64,
    colliders: u64,
    masses: u64,
    rigids: u64,
    visuals: u64,
}

impl Seen {
    fn of(world: &World) -> Seen {
        Seen {
            bodies: world.store_version::<Body>(),
            table: world.resource_version::<Materials>(),
            colliders: world.store_version::<Collider>(),
            masses: world.store_version::<MassProps>(),
            rigids: world.store_version::<RigidBody>(),
            visuals: world.store_version::<Visual>(),
        }
    }
}

/// The world right after a pass that left every body applied.
struct Clean {
    seen: Seen,
    /// The bodies that state a look, with it: the only ones the visuals matter to.
    looked: Vec<(Entity, String)>,
}

/// One pass over the columns: the bodies that are not what their `body.Body` and the table say
/// (none, as a rule) are applied, in the order of the `body.Body` column. Returns how many
/// changed and the bodies that state a look. None without a table.
fn pass(app: &App) -> Option<(usize, Vec<(Entity, String)>)> {
    if !fill(app) {
        return None;
    }
    let world = &app.world;
    let table = world.try_resource::<Materials>()?;
    let (mut off, mut looked) = (Vec::new(), Vec::new());
    {
        let (bodies, colliders, masses, rigids, visuals) = (
            world.store::<Body>(),
            world.store::<Collider>(),
            world.store::<MassProps>(),
            world.store::<RigidBody>(),
            world.store::<Visual>(),
        );
        // Bodies of one material tend to follow each other: the last one found is asked first.
        let mut last: Option<(&str, &Material)> = None;
        for (e, body) in bodies.iter() {
            let m = match last {
                Some((name, m)) if name == body.material => m,
                _ => {
                    let Some(r) = table.resolve(&body.material) else { continue };
                    last = Some((body.material.as_str(), r.material));
                    r.material
                }
            };
            let visual = match body.look.as_deref() {
                Some(look) if !look.is_empty() => {
                    looked.push((e, look.to_string()));
                    visuals.get(e)
                }
                _ => None,
            };
            if differs(body, m, colliders.get(e), masses.get(e), rigids.get(e), visual) {
                off.push(e);
            }
        }
    }
    Some((off.into_iter().filter(|e| apply_in(world, &table, *e)).count(), looked))
}

/// Everything is applied as of now: the versions are read after the pass's own writes.
fn mark_clean(world: &World, looked: Vec<(Entity, String)>) {
    let seen = Seen::of(world);
    if let Some(mut reg) = world.runtime_mut::<Registry>() {
        reg.clean = Some(Clean { seen, looked });
    }
}

/// [`apply`] every body, in the order of the `body.Body` column. Returns how many changed.
pub fn apply_all(app: &mut App) -> usize {
    let Some((changed, looked)) = pass(app) else { return 0 };
    mark_clean(&app.world, looked);
    changed
}

/// Tick 185: what was written raw (entity.set, a scene, a script) is applied before anything
/// of this tick looks at it. Applying writes only what differs, and what it reads cannot have
/// changed while its columns and the table have the write versions the last pass over every
/// body left, so then there is nothing to do: the same as a pass, without the pass. When only
/// visuals were written since (the parts' are, every tick: `build.follow` sets their depth),
/// the bodies that state a look are the only ones to ask.
fn apply_system(app: &mut App) {
    if app.world.store::<Body>().is_empty() {
        return;
    }
    let world = &app.world;
    let now = Seen::of(world);
    // The bodies whose visual is not their look, when visuals alone were written; None: a pass.
    let off: Option<Vec<Entity>> = {
        let mut reg = world.runtime_mut::<Registry>();
        match reg.as_mut().and_then(|r| r.clean.as_mut()) {
            Some(c) if c.seen == now => return,
            Some(c) if (Seen { visuals: now.visuals, ..c.seen }) == now => {
                let visuals = world.store::<Visual>();
                let off: Vec<Entity> =
                    c.looked.iter().filter(|(e, look)| visuals.get(*e).is_some_and(|v| v.material != *look)).map(|(e, _)| *e).collect();
                if off.is_empty() {
                    c.seen = now;
                    return;
                }
                Some(off)
            }
            _ => None,
        }
    };
    let Some(off) = off else {
        apply_all(app);
        return;
    };
    if let Some(table) = world.try_resource::<Materials>() {
        for e in off {
            apply_in(world, &table, e);
        }
    }
    let seen = Seen::of(world);
    if let Some(mut reg) = world.runtime_mut::<Registry>()
        && let Some(clean) = reg.clean.as_mut()
    {
        clean.seen = seen;
    }
}

// ------------------------------------------------------------------------------------ destroy

/// The effect a destroyed body plays: the one stated, else its material's `destroy` effect.
fn effect_of(table: &Materials, stated: Option<&str>, material: &str) -> Option<String> {
    stated.map(str::to_string).or_else(|| table.resolve(material).and_then(|r| r.material.effects.get(DESTROY_EFFECT).cloned()))
}

/// The effect the destruction of `e` plays: the one its mark states (`body.Destroy.effect`),
/// else the `destroy` effect of its material; None when neither names one. The one place that
/// decides it: the `destroyed` signal carries this name and the `effect` plugin plays it, so
/// what scripts are told and what is heard cannot differ.
pub fn destroy_effect(world: &World, e: Entity) -> Option<String> {
    let table = world.try_resource::<Materials>()?;
    let stated = world.get::<Destroy>(e).and_then(|d| d.effect.clone());
    let material = world.get::<Body>(e).map(|b| b.material.clone()).unwrap_or_default();
    effect_of(&table, stated.as_deref(), &material)
}

/// The effect the material of `e` names for `event` ("impact", "destroy"): its body's
/// material, or the default one for an entity without a `body.Body`. None without a table or
/// when the material names none.
pub fn material_effect<'a>(table: &'a Materials, body: Option<&Body>, event: &str) -> Option<&'a str> {
    let r = table.resolve(body.map_or("", |b| b.material.as_str()))?;
    r.material.effects.get(event).map(String::as_str)
}

/// PostTick 890: every marked body is announced, once: the `destroyed` signal {entity,
/// material, pos, layer, effect} goes to it, and the scripts of this tick (PostTick 900) see
/// it while it is still there. No mark outlives the tick that announced it (`remove` takes
/// the body with it), so a mark found here has not been announced, whatever its `announced`
/// says: one written raw with `announced: true` gets its signal like any other.
fn announce(app: &mut App) {
    let mut marked: Vec<Entity> = app.world.store::<Destroy>().entities().to_vec();
    if marked.is_empty() {
        return;
    }
    marked.sort();
    for e in marked {
        // What is no body (a pin, a machine's root or script entity: `machine.delete` marks
        // them with its bodies) goes with them at the end of the tick, without a signal.
        if !app.world.has::<Collider>(e) {
            app.send_event(Announced(e));
            if let Some(mut d) = app.world.get_mut::<Destroy>(e) {
                d.announced = true;
            }
            continue;
        }
        let data = {
            let world = &app.world;
            let table = world.resource::<Materials>();
            let material = world.get::<Body>(e).map(|b| b.material.clone()).unwrap_or_default();
            json!({
                "entity": e,
                "material": table.resolve(&material).map(|r| r.name.to_string()),
                "pos": world.get::<Transform2D>(e).map(|t| t.pos),
                "layer": world.get::<DepthLayer>(e).map(|l| l.index),
                "effect": destroy_effect(world, e),
            })
        };
        app.send_event(Signal { entity: e, name: "destroyed".into(), data });
        app.send_event(Announced(e));
        if let Some(mut d) = app.world.get_mut::<Destroy>(e) {
            d.announced = true;
        }
    }
}

/// PostTick 910: every body this tick announced is removed, with what hung on it
/// (`build::delete`); hands that held one let go. A body marked while the scripts ran (by one
/// of them) was not announced: it stays for the next tick. So does one whose mark a script
/// took off or wrote anew while it heard the signal.
fn remove(app: &mut App) {
    let mut announced: Vec<Entity> = {
        let marks = app.world.store::<Destroy>();
        app.events::<Announced>().iter().map(|a| a.0).filter(|e| marks.get(*e).is_some_and(|d| d.announced)).collect()
    };
    if announced.is_empty() {
        return;
    }
    announced.sort();
    for e in announced {
        // A rope goes with its first segment: the others are gone by their turn.
        if app.world.is_alive(e) {
            crate::build::delete(app, e);
        }
    }
    crate::hand::drop_lost_grips(app);
    // Nothing a tick removed is pending in the physics world between ticks.
    sync_world(&mut app.world);
}

// ------------------------------------------------------------------------------------ API

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DefineParams {
    /// Its name: a lower-case letter, then lower-case letters, digits, '_', '-' or '.' (64 at
    /// most). An existing material of that name is replaced.
    #[serde(deserialize_with = "check::de_name")]
    name: String,
    /// Density, kg/m³ (1e-3..=1e6; steel is 7850).
    #[serde(deserialize_with = "check::de_density")]
    density: f32,
    /// Friction coefficient, 0..=10.
    #[serde(deserialize_with = "check::de_friction")]
    friction: f32,
    /// Bounciness, 0..=1 (default 0).
    #[serde(default, deserialize_with = "check::de_restitution")]
    restitution: f32,
    /// What it looks like: a render.Visual material key, e.g. "pm/copper" (default: none).
    #[serde(default, deserialize_with = "check::de_look")]
    look: String,
    /// Event -> effect name, e.g. {"destroy": "shatter"} (32 at most).
    #[serde(default, deserialize_with = "check::de_effects")]
    effects: BTreeMap<String, String>,
    /// What it is, e.g. ["metal", "conductive"] (32 at most).
    #[serde(default, deserialize_with = "check::de_tags")]
    tags: BTreeSet<String>,
    /// Further numbers by name, e.g. {"melting_point": 1085.0} (32 at most).
    #[serde(default, deserialize_with = "check::de_props")]
    props: BTreeMap<String, f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EntityParams {
    /// A body: an entity with a physics.Collider.
    entity: Entity,
}

/// What a body may state itself, instead of taking it from its material.
#[derive(Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Override {
    Volume,
    Friction,
    Restitution,
    Look,
    ImpactThreshold,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    /// A body: an entity with a physics.Collider. One without a body.Body gets one.
    entity: Entity,
    /// Its material: a name of the table (body.materials). Without `look`, the body also takes
    /// that material's look when it has one.
    #[serde(default, deserialize_with = "check::de_opt_stated")]
    material: Option<String>,
    /// Its volume, m³: its mass becomes density × volume, its inertia follows.
    #[serde(default, deserialize_with = "check::de_opt_volume")]
    volume: Option<f32>,
    /// Its friction (0..=10), instead of the material's.
    #[serde(default, deserialize_with = "check::de_opt_friction")]
    friction: Option<f32>,
    /// Its restitution (0..=1), instead of the material's.
    #[serde(default, deserialize_with = "check::de_opt_restitution")]
    restitution: Option<f32>,
    /// Its look: a render.Visual material key, e.g. "pm/copper".
    #[serde(default, deserialize_with = "check::de_opt_look")]
    look: Option<String>,
    /// How hard a hit on it must be to be reported and heard, newtons (> 0): instead of 3.5
    /// times its weight.
    #[serde(default, deserialize_with = "check::de_opt_impact_threshold")]
    impact_threshold: Option<f32>,
    /// Values it no longer states itself: volume | friction | restitution | look |
    /// impact_threshold. Friction and restitution are the material's again; without a volume
    /// its mass stays as it is; its impact threshold follows its weight again (a body that is
    /// not dynamic, or whose mass physics derives, reports no impacts of its own).
    #[serde(default)]
    clear: Vec<Override>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DestroyParams {
    /// A body: an entity with a physics.Collider (not a hand).
    entity: Entity,
    /// The effect to play, instead of the `destroy` effect of its material.
    #[serde(default, deserialize_with = "check::de_opt_effect")]
    effect: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CopyParams {
    /// The body to copy: a part of the catalog (it has a build.Part), not a hand, not a segment
    /// of a rope.
    entity: Entity,
    /// Where the copy goes: its origin, [x, y] in metres. Give `at` or `by`.
    #[serde(default)]
    at: Option<[f32; 2]>,
    /// Where the copy goes, from the original's origin: [dx, dy] in metres ([0, 0] with
    /// another `layer`: in place on that layer). Give `at` or `by`.
    #[serde(default)]
    by: Option<[f32; 2]>,
    /// How much more it is turned than the original, radians CCW (default 0).
    #[serde(default)]
    turn: Option<f32>,
    /// Its depth layer, 0..=7 (default: the original's).
    #[serde(default)]
    layer: Option<i32>,
}

/// `e` is alive and has a collider.
fn is_body(app: &App, method: &str, e: Entity) -> Result<(), ApiError> {
    if !app.world.is_alive(e) {
        return Err(
            ApiError::not_found("entity", e).hint(format!("{method}: world.query {{\"with\": [\"physics.Collider\"]}} lists the bodies"))
        );
    }
    if !app.world.has::<Collider>(e) {
        return Err(ApiError::bad_state(format!("{method}: {e} is not a body (it has no physics.Collider)")).hint(
            "a body is an entity with a collider: build.state lists the parts, world.query {\"with\": [\"physics.Collider\"]} every body",
        ));
    }
    Ok(())
}

/// `body.info`: a read. It answers from the world's table and stores nothing ([`reading`]).
fn info(app: &mut App, method: &str, e: Entity) -> Result<results::BodyInfo, ApiError> {
    is_body(app, method, e)?;
    // What the physics world has, when the body is in it; else what its components state.
    let live = app.call_read_only("physics.body", json!({"entity": e})).ok();
    reading(app, method, |table| info_from(&app.world, table, live.as_ref(), method, e))?
}

fn info_from(
    world: &World,
    table: &Materials,
    live: Option<&gv_core::Value>,
    method: &str,
    e: Entity,
) -> Result<results::BodyInfo, ApiError> {
    let body = world.get_cloned::<Body>(e);
    let stated = body.as_ref().map(|b| b.material.clone());
    let r =
        table.resolve(stated.as_deref().unwrap_or_default()).ok_or_else(|| ApiError::internal(format!("{method}: no default material")))?;
    let (friction, restitution, impact_threshold) =
        world.get::<Collider>(e).map(|c| (c.friction, c.restitution, c.impact_threshold)).unwrap_or_default();
    let stored = world.get_cloned::<MassProps>(e);
    let number = |key: &str| live.and_then(|l| l[key].as_f64()).map(|x| x as f32);
    let centre = live.and_then(|l| serde_json::from_value::<[f32; 2]>(l["local_center_of_mass"].clone()).ok());
    let mut overrides = Vec::new();
    if let Some(b) = &body {
        for (name, stated) in [
            ("volume", b.volume.is_some()),
            ("friction", b.friction.is_some()),
            ("restitution", b.restitution.is_some()),
            ("look", b.look.is_some()),
            ("impact_threshold", b.impact_threshold.is_some()),
        ] {
            if stated {
                overrides.push(name.to_string());
            }
        }
    }
    Ok(results::BodyInfo {
        entity: e,
        body: body.is_some(),
        material: stated,
        resolved: r.name.to_string(),
        known: r.known,
        density: r.material.density,
        volume: body.as_ref().and_then(|b| b.volume),
        mass: number("mass").or(stored.as_ref().map(|m| m.mass)),
        inertia: number("inertia").or(stored.as_ref().and_then(|m| m.inertia)),
        center: centre.or(stored.as_ref().and_then(|m| m.center)),
        friction,
        restitution,
        impact_threshold,
        look: world.get::<Visual>(e).map(|v| v.material.clone()).unwrap_or_default(),
        tags: r.material.tags.iter().cloned().collect(),
        effects: r.material.effects.clone(),
        overrides,
        destroying: world.has::<Destroy>(e),
        problem: body.as_ref().and_then(|b| plan(world, table, e, b).problem),
    })
}

fn set(app: &mut App, p: SetParams) -> Result<results::BodyInfo, ApiError> {
    const M: &str = "body.set";
    is_body(app, M, p.entity)?;
    ready(app, M)?;
    let stated = |o: Override| match o {
        Override::Volume => p.volume.is_some(),
        Override::Friction => p.friction.is_some(),
        Override::Restitution => p.restitution.is_some(),
        Override::Look => p.look.is_some(),
        Override::ImpactThreshold => p.impact_threshold.is_some(),
    };
    if let Some(o) = p.clear.iter().find(|o| stated(**o)) {
        let name = if *o == Override::ImpactThreshold { "impact_threshold".to_string() } else { format!("{o:?}").to_lowercase() };
        return Err(ApiError::invalid(format!("{M}: `{name}` is both set and in `clear`")).hint("set a value or clear it, not both"));
    }
    let body = {
        let world = &app.world;
        let table = world.resource::<Materials>();
        let mut body = world.get_cloned::<Body>(p.entity).unwrap_or_else(|| Body { material: table.default.clone(), ..Body::default() });
        if let Some(name) = &p.material {
            let Some(m) = table.materials.get(name) else { return Err(table.unknown(M, name)) };
            body.material = name.clone();
            // Its look goes with the material, unless the call says what it looks like.
            if p.look.is_none() && !p.clear.contains(&Override::Look) && !m.look.is_empty() {
                body.look = Some(m.look.clone());
            }
        }
        body.volume = p.volume.or(body.volume);
        body.friction = p.friction.or(body.friction);
        body.restitution = p.restitution.or(body.restitution);
        body.look = p.look.clone().or(body.look);
        body.impact_threshold = p.impact_threshold.or(body.impact_threshold);
        for o in &p.clear {
            match o {
                Override::Volume => body.volume = None,
                Override::Friction => body.friction = None,
                Override::Restitution => body.restitution = None,
                Override::Look => body.look = None,
                Override::ImpactThreshold => body.impact_threshold = None,
            }
        }
        // A mass physics would refuse is refused here, before anything is written.
        if let Some(why) = plan(world, &table, p.entity, &body).problem {
            return Err(ApiError::invalid(format!("{M}: {why}"))
                .hint("volume is in m³ (a 20 mm cube is 8e-6); a body weighs 1e-9..=1e9 kg and its inertia follows its mass"));
        }
        body
    };
    // A threshold the body no longer states goes with it: `apply` gives a dynamic body the one
    // of its weight, and any other body none.
    app.world.insert(p.entity, body);
    apply(app, p.entity);
    sync_world(&mut app.world);
    info(app, M, p.entity)
}

fn define(app: &mut App, p: DefineParams) -> Result<results::Defined, ApiError> {
    const M: &str = "body.define_material";
    ready(app, M)?;
    let name = p.name;
    let material = Material {
        density: p.density,
        friction: p.friction,
        restitution: p.restitution,
        look: p.look,
        effects: p.effects,
        tags: p.tags,
        props: p.props,
    };
    let replaced = {
        let mut table = app.world.resource_mut::<Materials>();
        if !table.materials.contains_key(&name) && table.materials.len() >= MAX_MATERIALS {
            return Err(ApiError::bad_state(format!("{M}: the table is full ({MAX_MATERIALS} materials)"))
                .hint("replace a material that is there (body.materials lists them)")
                .with("max_materials", json!(MAX_MATERIALS)));
        }
        table.materials.insert(name.clone(), material).is_some()
    };
    // Every body of that material, in entity order: the ones that state it, and when it is the
    // default the ones that state none the table has.
    let (bodies, mut changed, mut refused) = (bodies_of(&app.world, &name), 0, Vec::new());
    for e in &bodies {
        if apply(app, *e) {
            changed += 1;
        }
        let world = &app.world;
        if world.get::<Body>(*e).is_some_and(|b| plan(world, &world.resource::<Materials>(), *e, &b).problem.is_some()) {
            refused.push(*e);
        }
    }
    sync_world(&mut app.world);
    Ok(results::Defined { name, replaced, bodies: bodies.len(), changed, refused })
}

/// The bodies made of the material `name` (stated, or standing in as the default), sorted.
fn bodies_of(world: &World, name: &str) -> Vec<Entity> {
    let table = world.resource::<Materials>();
    let mut out: Vec<Entity> =
        world.store::<Body>().iter().filter(|(_, b)| table.resolve(&b.material).is_some_and(|r| r.name == name)).map(|(e, _)| e).collect();
    out.sort();
    out
}

fn destroy(app: &mut App, p: DestroyParams) -> Result<results::Destroying, ApiError> {
    const M: &str = "body.destroy";
    is_body(app, M, p.entity)?;
    ready(app, M)?;
    if app.world.has::<Hand>(p.entity) {
        return Err(ApiError::bad_state(format!("{M}: {} is a hand", p.entity)).hint("hand.leave removes a player's hand"));
    }
    // The mark is all this call makes: the tick announces and removes.
    let already = app.world.has::<Destroy>(p.entity);
    if !already {
        app.world.insert(p.entity, Destroy { effect: p.effect, announced: false });
    }
    Ok(results::Destroying { entity: p.entity, effect: destroy_effect(&app.world, p.entity), already })
}

/// The component of a script: a copy's is written apart from the capture, `vars` as they are.
const SCRIPT: &str = "script.Script";

/// A copy's script starts afresh: its `on_spawn` runs (`started: false`), and one the engine
/// stopped for an error runs again, without the error. Its `vars` and an `enabled: false` that
/// was set on purpose stay as they are.
fn afresh(mut script: Value) -> Value {
    if let Value::Object(o) = &mut script {
        if o.get("error").is_some_and(|x| !x.is_null()) {
            o.insert("error".into(), Value::Null);
            o.insert("enabled".into(), Value::Bool(true));
        }
        o.insert("started".into(), Value::Bool(false));
    }
    script
}

/// The capture a copy is made of: what `body.copy` and `machine.copy` (and `machine.save`)
/// spawn. Every component of the listed entities by NAME, relative to `origin`
/// ([`capture_entities`]), but a destruction's mark, `exclude` and the scripts: those come
/// apart ([`Capture::put_scripts`]), afresh and with their `vars` as they are (id-shaped strings
/// in them are not remapped, ADR 0009 §5).
pub(crate) struct Capture {
    pub prefab: gv_assets::scene::ResolvedPrefab,
    /// The references to entities outside the list that the capture took out.
    pub dropped: Vec<gv_assets::scene::DroppedRef>,
    /// (position in the list, its `script.Script` afresh).
    pub scripts: Vec<(usize, Value)>,
}

pub(crate) fn capture_for_copy(app: &App, method: &str, list: &[Entity], origin: Placement, exclude: &[&str]) -> Result<Capture, ApiError> {
    let mut leave: Vec<String> = std::iter::once(Destroy::NAME).chain(exclude.iter().copied()).map(str::to_string).collect();
    let mut scripts = Vec::new();
    for (i, e) in list.iter().enumerate() {
        if app.world.components_of(*e).contains(&SCRIPT) {
            let s = app.world.get_json(*e, SCRIPT).map_err(|err| ApiError::internal(format!("{method}: {SCRIPT} of {e}: {err}")))?;
            scripts.push((i, afresh(s)));
        }
    }
    if !scripts.is_empty() {
        leave.push(SCRIPT.to_string());
    }
    let options = CaptureOptions { origin, exclude: leave };
    // The callers' checks leave one way for the capture to fail: a component with no JSON form.
    let (prefab, report) = capture_entities(app, list, &options).map_err(|err| {
        let name = err.data.get("component").and_then(Value::as_str).unwrap_or("one of its components").to_string();
        ApiError { message: format!("{method}: {}", err.message), ..err }.hint(format!(
            "{name} cannot be written as JSON, so a copy cannot take it: remove it from the original (entity.remove) to copy the rest"
        ))
    })?;
    Ok(Capture { prefab, dropped: report.dropped, scripts })
}

impl Capture {
    /// The scripts onto the copies (`made[i]` is the copy of the `i`th listed entity). On an
    /// error nothing of the copy is left: `made` is despawned.
    pub(crate) fn put_scripts(&self, app: &mut App, method: &str, made: &[Entity]) -> Result<(), ApiError> {
        for (i, s) in &self.scripts {
            let Some(c) = made.get(*i).copied() else { continue };
            if let Err(err) = app.world.set_json(c, SCRIPT, s.clone()) {
                for m in made {
                    app.world.despawn(*m);
                }
                return Err(ApiError::internal(format!("{method}: a script does not go onto its copy {c}: {err}")));
            }
        }
        Ok(())
    }
}

/// A reference a copy left out, as `body.copy` and `machine.copy` answer it.
pub(crate) fn copy_dropped(d: &gv_assets::scene::DroppedRef) -> results::CopyDropped {
    results::CopyDropped {
        component: d.component.clone(),
        pointer: d.pointer.clone(),
        id: d.id.clone(),
        dropped: match d.dropped {
            Dropped::Field => "field",
            Dropped::Element => "element",
            Dropped::Component => "component",
        }
        .into(),
    }
}

/// `body.copy`: a loose copy of one part, made in the call. It only writes state (components,
/// and the new body in the physics world, as `build.spawn` does): no signal, event or effect
/// is born in it, and the copy's script runs its `on_spawn` in the next tick. So the copy can
/// be made at once (ADR 0009, principle 5).
fn copy(app: &mut App, p: CopyParams) -> Result<results::Copied, ApiError> {
    use crate::build::{MAX_LAYER, MAX_PARTS, MIN_LAYER, Part};
    const M: &str = "body.copy";
    let e = p.entity;
    is_body(app, M, e)?;
    ready(app, M)?;
    if app.world.has::<Hand>(e) {
        return Err(ApiError::bad_state(format!("{M}: {e} is a hand")).hint("a hand is a player's and is never copied: copy a part"));
    }
    if crate::connect::cable_of(&app.world, e).is_some() || app.world.get::<Part>(e).is_some_and(|p| p.kind == "rope") {
        return Err(ApiError::bad_state(format!("{M}: {e} is a segment of a rope, which is no body of its own"))
            .hint("build.rope or joint.make {\"kind\": \"rope\"} ties a rope; build.spawn {\"kind\": \"rope\"} makes a loose one"));
    }
    let Some(kind) = app.world.get::<Part>(e).map(|p| p.kind.clone()) else {
        return Err(ApiError::bad_state(format!("{M}: {e} is not a part (it has no build.Part)")).hint(
            "body.copy copies the parts of the catalog (build.state lists them); the bench, the boards and bodies made raw are not copied",
        ));
    };
    let Some(from) = app.world.get::<Transform2D>(e).map(|t| *t) else {
        return Err(
            ApiError::bad_state(format!("{M}: {e} has no core.Transform2D")).hint("a part has a pose: entity.get shows what it has")
        );
    };
    let pos = match (p.at, p.by) {
        (Some(at), None) => at,
        (None, Some(by)) => [from.pos[0] + by[0], from.pos[1] + by[1]],
        (Some(_), Some(_)) => {
            return Err(ApiError::invalid(format!("{M}: give `at` or `by`, not both"))
                .hint("at: where the copy goes; by: how far from the original"));
        }
        (None, None) => {
            return Err(ApiError::invalid(format!("{M}: give `at` (where the copy goes) or `by` (how far from the original)"))
                .hint("by: [0, 0] with another layer copies it in place on that layer"));
        }
    };
    let turn = p.turn.unwrap_or(0.0);
    let rot = from.rot + turn;
    if !(pos[0].is_finite() && pos[1].is_finite() && rot.is_finite()) {
        return Err(ApiError::invalid(format!("{M}: the copy's pose {pos:?} / rot {rot} must be finite"))
            .hint("at and by are [x, y] in metres, turn is in radians"));
    }
    if !crate::build::inside(pos) {
        return Err(ApiError::invalid(format!("{M}: {pos:?} is outside the workshop (|x|, |y| <= {} m)", crate::build::BOUNDS))
            .hint("parts that leave the workshop are removed: put the copy inside it"));
    }
    let layer = p.layer.unwrap_or_else(|| app.world.get::<DepthLayer>(e).map_or(0, |d| d.index));
    if !(MIN_LAYER..=MAX_LAYER).contains(&layer) {
        return Err(ApiError::invalid(format!("{M}: layer {layer} is outside {MIN_LAYER}..={MAX_LAYER}"))
            .hint("layer 0 is the one nearest the board"));
    }
    let k = crate::build::kind(app, M, &kind)?;
    let have = app.world.store::<Part>().len();
    if have + 1 > MAX_PARTS {
        return Err(ApiError::bad_state(format!("{M}: the workshop is full ({have} of {MAX_PARTS} parts)"))
            .hint("delete parts first (build.delete, body.destroy, a hand's delete); a rope is 12 parts")
            .with("parts", json!(have))
            .with("max_parts", json!(MAX_PARTS)));
    }
    // The room build.spawn checks for a new part of its kind.
    let blocked = crate::build::spawn_blockers(app, &k, pos, rot, layer);
    if !blocked.is_empty() {
        return Err(ApiError::bad_state(format!("{M}: no room for a copy of {e} (a {kind}) at {pos:?} on layer {layer}"))
            .hint(format!("move what is in the way (blocked_by) or pick another spot (at, by) or layer: a {kind} needs {}", k.room_text()))
            .with("blocked_by", json!(blocked)));
    }
    // Everything it is by NAME, but the mark of a destruction and its script (apart).
    let cap = capture_for_copy(app, M, &[e], Placement { pos: from.pos, rot: from.rot }, &[])?;
    let made = spawn_resolved(app, &cap.prefab, Some(Placement { pos, rot }), None)?;
    let c = made.entities.first().map(|s| s.entity).ok_or_else(|| ApiError::internal(format!("{M}: the copy of {e} spawned nothing")))?;
    app.world.insert(c, DepthLayer { index: layer });
    if let Some(mut v) = app.world.get_mut::<Visual>(c) {
        v.z = crate::build::layer_z(layer);
    }
    cap.put_scripts(app, M, &[c])?;
    apply(app, c);
    // In the physics world before the call returns, as build.spawn's part is.
    sync_world(&mut app.world);
    let dropped = cap.dropped.iter().map(copy_dropped).collect();
    Ok(results::Copied { entity: c, of: e, kind, pos, rot, layer, dropped })
}

fn register_api(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "body.materials",
        spec("body", "The materials of this world: density, friction, restitution, look, effects, tags, props; the default one")
            .returns::<results::MaterialTable>()
            .example(json!({})),
        |app, _: NoParams| {
            // The files left out are those of the packages as they are mounted now (a registry
            // outside the state); the table is the world's, which this read does not write.
            if !in_tick(app) {
                refresh(app);
            }
            let table = reading(app, "body.materials", Materials::clone)?;
            let skipped: Vec<results::CatalogSkipped> = app
                .world
                .runtime::<Registry>()
                .map(|r| r.skipped.iter().map(|s| results::CatalogSkipped { file: s.file.clone(), reason: s.reason.clone() }).collect())
                .unwrap_or_default();
            Ok(results::MaterialTable {
                default: table.default,
                materials: table.materials,
                max_materials: MAX_MATERIALS,
                skipped: (!skipped.is_empty()).then_some(skipped),
            })
        },
    );
    api.add(
        "body.define_material",
        spec("body", "Add or replace a material of this world's table; bodies made of it follow (mass, friction, restitution)")
            .mutates()
            .returns::<results::Defined>()
            .example(json!({"name": "ice", "density": 917.0, "friction": 0.05, "look": "pm/glass", "tags": ["brittle"]})),
        define,
    );
    api.add(
        "body.info",
        spec("body", "What a body is made of and what that gives it: material, density, volume, mass, inertia, friction, look, overrides")
            .returns::<results::BodyInfo>()
            .example(json!({"entity": "3v0"})),
        |app, p: EntityParams| info(app, "body.info", p.entity),
    );
    api.add(
        "body.set",
        spec(
            "body",
            "Change what a body is made of or what it overrides (volume, friction, restitution, look, impact_threshold); its mass and friction follow",
        )
        .mutates()
        .returns::<results::BodyInfo>()
        .example(json!({"entity": "3v0", "material": "copper"})),
        set,
    );
    api.add(
        "body.destroy",
        spec(
            "body",
            "Mark a body for destruction: the next tick sends it `destroyed`, runs the scripts, then removes it with what hung on it",
        )
        .mutates()
        .returns::<results::Destroying>()
        .example(json!({"entity": "9v0"})),
        destroy,
    );
    api.add(
        "body.copy",
        spec(
            "body",
            "Copy one part where there is room (at | by, turn, layer): its look, material, collider and script with its vars; at rest, joined to nothing",
        )
        .mutates()
        .returns::<results::Copied>()
        .example(json!({"entity": "9v0", "by": [0.1, 0.0]})),
        copy,
    );
}

/// Bodies and materials. Add before [`crate::build::BuildPlugin`]: kind files state `body.Body`.
pub struct BodyPlugin;

impl Plugin for BodyPlugin {
    fn name(&self) -> &'static str {
        "body"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Body>(
                "What the entity is made of: {material, volume?, friction?, restitution?, look?, impact_threshold?}. Its collider's friction, restitution and impact threshold, its mass (with a volume) and its look follow; body.set changes it.",
            )
            .register::<Destroy>("Marks a body to be destroyed: announced (`destroyed` signal) and removed by the next tick. body.destroy writes it.");
        app.world.register_resource::<Materials>(
            "The materials of this world: {default, materials: {name: {density, friction, restitution, look, effects, tags, props}}}. An empty table is filled from tables/materials.json of the packages. body.define_material adds one.",
        );
        app.world.insert_runtime(Registry::default());
        app.add_system(Stage::Tick, "body.apply", ORDER_APPLY, apply_system);
        app.add_event::<Announced>();
        app.add_system(Stage::PostTick, "body.announce", ORDER_ANNOUNCE, announce);
        app.add_system(Stage::PostTick, "body.remove", ORDER_REMOVE, remove);
        // The table files are critical content: requested here, every frame and before every API
        // tick, and the "body" gate holds ticks until this world has its table.
        // The built-in table follows the mounted packages whether this world has its table
        // or not (`body.materials` lists the files left out as they are now).
        app.add_prefetch("body", |app| {
            if !in_tick(app) {
                refresh(app);
            }
            fill(app);
        });
        app.add_loading_gate("body", |app| usize::from(!has_table(&app.world)));
        // Where files are read at once (native, node) the world has its table from the start.
        fill(app);
        register_api(app);
    }
}
