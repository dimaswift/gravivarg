//! The part catalog: the kinds `build.spawn` makes, read from the packages
//! (docs/systems/workshop.md, "The catalog is data").
//!
//! A kind is a prefab file, `<package>:/prefabs/kinds/<name>.prefab.json`: the file's stem is the
//! kind's name, its `doc` the kind's doc, its one entity the part's body, `build.Part.sockets`
//! on that body its sockets, and `meta.kind` what the workshop needs to know beside the body
//! (toolbox order, item or not, the room a new one needs). Adding a kind is adding a file.
//! The rope, twelve bodies and their links, is still made in code and is in the same catalog as
//! a built-in kind.
//!
//! The catalog is a runtime registry, like `gv_assets::Assets`: derived from the mounted
//! packages, not simulation state and not in the state hash. It is built once the packages are
//! mounted and every kind file (with the prefabs and collider files it names) is loaded, and
//! again when the packages are mounted again or one of those files is read again; in between it
//! does not change. Until it is complete the "build" loading gate holds ticks, and
//! `build.catalog` / `build.spawn` answer that it is still loading.
use crate::build::{ROPE_PITCH, ROPE_RADIUS, ROPE_SEGMENTS, rotate};
use gv_assets::scene::{ResolvedPrefab, resolve_prefab_reading};
use gv_assets::{AssetId, AssetPath, Assets, Priority};
use gv_core::{ApiError, App, Deserialize, Stage, Transform2D, Value, World, json};
use gv_physics::{BodyKind, Collider, NoBox, RigidBody, Shape, collider_box};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The folder of every package whose prefabs are kinds.
pub const KINDS_DIR: &str = "/prefabs/kinds/";
const KIND_SUFFIX: &str = ".prefab.json";
/// No kind reaches further than this from its origin (m): its collider, its sockets and the
/// room it states. Ten times the workshop's longest part; a file that says more is skipped.
pub const MAX_KIND_REACH: f32 = 1.0;
/// Most sockets of a kind.
pub const MAX_SOCKETS: usize = 64;
/// Most circles the room check of a bar is made of (a rod_11's is 21): a bar thousands of
/// times longer than it is wide is refused instead of checked circle by circle.
const MAX_BAR_CIRCLES: f32 = 256.0;
/// A room derived from a collider is at least this thick (m): a segment has no thickness.
const MIN_ROOM_HALF: f32 = 0.0005;

/// The shape that must be free for a new body, in the part's frame.
#[derive(Clone, Debug, PartialEq)]
pub enum RoomShape {
    /// A circle about the origin.
    Circle { radius: f32 },
    /// A bar of half-width `r` along local X from `x0 - r` to `x1 + r` (a rod).
    Bar { x0: f32, x1: f32, r: f32 },
    /// A box, half extents `half` about `center`: it may rest on what it touches.
    Box { center: [f32; 2], half: [f32; 2] },
    /// `count` circles of `radius`, `pitch` apart along local X, centred on the origin (a rope).
    Chain { count: usize, pitch: f32, radius: f32 },
}

/// The room one body of a kind needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    /// Depth layer of the body relative to the layer the kind is spawned on (0 for every kind
    /// of one body; a machine's bodies will sit on several).
    pub layer: i32,
    pub shape: RoomShape,
}

/// Where a kind comes from.
#[derive(Clone, Debug)]
pub enum Source {
    /// A kind file of a package, resolved (nested prefabs and vars) and checked: what a spawn
    /// instantiates. `build.Part` is taken out: the spawn writes it.
    Prefab {
        /// The file, package-qualified ("core:/prefabs/kinds/gear_20.prefab.json").
        path: String,
        /// The package the file is in.
        package: String,
        prefab: Arc<ResolvedPrefab>,
    },
    /// Made in code (the rope).
    BuiltIn,
}

/// One spawnable kind.
#[derive(Clone, Debug)]
pub struct KindDef {
    pub name: String,
    pub doc: String,
    pub source: Source,
    /// Part-local points that lock onto pins.
    pub sockets: Vec<[f32; 2]>,
    /// Bounding radius about the origin (m).
    pub radius: f32,
    /// The room a new one needs: one entry per body.
    pub rooms: Vec<Room>,
    /// An item (`build.use` / a hand's `use` applies it, and it is used up: the anchor and the
    /// motor), not a tool (a body a hand works, `kit`).
    pub item: bool,
    /// The key that spawns one at the local player's hand (`meta.kind.key`: one of a-z, 0-9
    /// that the hand's own controls leave free); None: no key, or another kind earlier in
    /// toolbox order has it.
    pub key: Option<String>,
    /// A tool kind: the `tool.Kit` def its body works as (`tool.Tool.def` in its file).
    pub kit: Option<String>,
    /// `build.Part` entities a spawn makes (a rope: one per segment).
    pub bodies: usize,
    /// Place in the toolbox (`meta.kind.order`); kinds without one come last, by name.
    pub order: Option<i64>,
    /// A machine kind: several bodies and the connectors between them, its root and scripts
    /// (`machine.save` writes one). None: a part of one body (or the rope).
    pub machine: Option<MachineSpec>,
}

/// What a machine kind's file is made of, by position in its entities.
#[derive(Clone, Debug, PartialEq)]
pub struct MachineSpec {
    /// Its bodies, the part `build.spawn` answers with first.
    pub bodies: Vec<usize>,
    /// Its pins (`build.Anchor`): their layers are relative too.
    pub pins: Vec<usize>,
    /// Its root (`machine.Machine`), when the file has one.
    pub root: Option<usize>,
    /// Its connectors as [`crate::build::MAX_CONNECTORS`] counts them: pins, fasteners but a
    /// rope's links, and its ropes.
    pub connectors: usize,
    /// Its script entities.
    pub scripts: usize,
    /// Its highest layer above the one it is spawned on.
    pub top: i32,
}

impl KindDef {
    fn shape(&self) -> Option<&RoomShape> {
        self.rooms.first().map(|r| &r.shape)
    }
    /// A long part: `(x0, x1, r)` of its bar.
    pub fn bar(&self) -> Option<(f32, f32, f32)> {
        match self.shape() {
            Some(RoomShape::Bar { x0, x1, r }) => Some((*x0, *x1, *r)),
            _ => None,
        }
    }
    /// A box-shaped part: `(center, half extents)` of its box in the part's frame.
    pub fn room_box(&self) -> Option<([f32; 2], [f32; 2])> {
        match self.shape() {
            Some(RoomShape::Box { center, half }) => Some((*center, *half)),
            _ => None,
        }
    }
    /// A chain of bodies (a rope): `(count, pitch)`.
    pub fn chain(&self) -> Option<(usize, f32)> {
        match self.shape() {
            Some(RoomShape::Chain { count, pitch, .. }) => Some((*count, *pitch)),
            _ => None,
        }
    }
    /// The kind file ("core:/prefabs/kinds/gear_20.prefab.json"), or "builtin".
    pub fn source_path(&self) -> &str {
        match &self.source {
            Source::Prefab { path, .. } => path,
            Source::BuiltIn => "builtin",
        }
    }
    /// The package of the kind file; none for a built-in kind.
    pub fn package(&self) -> Option<&str> {
        match &self.source {
            Source::Prefab { package, .. } => Some(package),
            Source::BuiltIn => None,
        }
    }
    /// Every prefab file the kind is made of: its own, then the ones it nests (a cooked part).
    pub fn prefab_files(&self) -> &[String] {
        match &self.source {
            Source::Prefab { prefab, .. } => &prefab.files,
            Source::BuiltIn => &[],
        }
    }

    /// Circles (centre, radius) a new one at `pos` must find empty: they cover its collider.
    /// (A box-shaped kind is checked as its box, see `build::spawn_blockers`; here it is its
    /// bounding circle.)
    pub fn footprint(&self, pos: [f32; 2], rot: f32) -> Vec<([f32; 2], f32)> {
        match self.shape() {
            Some(RoomShape::Chain { count, pitch, radius }) => {
                (0..*count).map(|i| (chain_point(pos, rot, i, *count, *pitch), *radius)).collect()
            }
            Some(RoomShape::Bar { x0, x1, r }) => {
                let (x0, x1, r) = (*x0, *x1, *r);
                // Circles at most 0.9 r apart leave no gap worth a part along the bar's edges.
                let n = ((x1 - x0) / (0.9 * r)).ceil().max(1.0) as usize;
                (0..=n)
                    .map(|i| {
                        let p = rotate([x0 + (x1 - x0) * i as f32 / n as f32, 0.0], rot);
                        ([pos[0] + p[0], pos[1] + p[1]], r)
                    })
                    .collect()
            }
            _ => vec![(pos, self.radius)],
        }
    }

    /// The room it needs, for error hints.
    pub fn room_text(&self) -> String {
        let mm = |m: f32| format!("{:.1}", m * 1000.0);
        match self.shape() {
            Some(RoomShape::Box { half: h, .. }) => {
                format!("its {} x {} mm box clear; it may rest on a surface", mm(2.0 * h[0]), mm(2.0 * h[1]))
            }
            Some(RoomShape::Bar { r, .. }) => format!("{} mm clear on each side of its middle line", mm(*r)),
            _ => format!("{} mm clear around its centre", mm(self.radius)),
        }
    }

    /// How far it reaches from its origin: to the left, to the right, and up / down (m). Where
    /// a hand puts a new one beside itself, within its grab reach (a box was put as far off as
    /// its corners reach: a screw's top 4.8 mm under the hand, a torch's 22.5 mm, out of reach).
    pub fn reach(&self) -> (f32, f32, f32) {
        match self.shape() {
            Some(RoomShape::Bar { x0, x1, r }) => (r - x0, x1 + r, *r),
            // A rope lies along X: as long as its radius, 2 mm thick.
            Some(RoomShape::Chain { .. }) => (self.radius, self.radius, 0.002),
            Some(RoomShape::Box { center, half }) => (half[0] - center[0], half[0] + center[0], half[1] + center[1].abs()),
            _ => (self.radius, self.radius, self.radius),
        }
    }

    /// How far apart the editor tries places for a new one (m).
    pub fn spread(&self) -> f32 {
        let bar = self.bar().map_or(0.0, |(x0, x1, r)| (x1 - x0).abs() * 0.5 + r);
        self.radius.max(bar).max(0.004)
    }
}

/// Centre of body `i` of a chain of `count`, `pitch` apart, centred on `pos`.
pub(crate) fn chain_point(pos: [f32; 2], rot: f32, i: usize, count: usize, pitch: f32) -> [f32; 2] {
    let x = (i as f32 - (count as f32 - 1.0) * 0.5) * pitch;
    let r = rotate([x, 0.0], rot);
    [pos[0] + r[0], pos[1] + r[1]]
}

/// A kind file that is not in the catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub file: String,
    pub reason: String,
}

/// Every kind, in toolbox order.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    kinds: Vec<Arc<KindDef>>,
    index: BTreeMap<String, usize>,
    skipped: Vec<Skipped>,
    /// Collider files of the kinds (kept requested, so a spawn never waits for one).
    colliders: Vec<String>,
}

impl Catalog {
    fn new(mut kinds: Vec<KindDef>, skipped: Vec<Skipped>, colliders: Vec<String>) -> Self {
        // Toolbox order: by `order`, kinds without one last, then by name (names are unique).
        kinds.sort_by(|a, b| (a.order.is_none(), a.order, &a.name).cmp(&(b.order.is_none(), b.order, &b.name)));
        // A spawn key belongs to the first kind in toolbox order that states it.
        let mut keys = BTreeSet::new();
        for k in &mut kinds {
            if let Some(key) = k.key.take()
                && keys.insert(key.clone())
            {
                k.key = Some(key);
            }
        }
        let index = kinds.iter().enumerate().map(|(i, k)| (k.name.clone(), i)).collect();
        Catalog { kinds: kinds.into_iter().map(Arc::new).collect(), index, skipped, colliders }
    }
    /// The kinds made in code alone.
    fn builtin() -> Self {
        Self::new(builtin_kinds(), Vec::new(), Vec::new())
    }
    /// In toolbox order.
    pub fn kinds(&self) -> &[Arc<KindDef>] {
        &self.kinds
    }
    pub fn get(&self, name: &str) -> Option<&Arc<KindDef>> {
        self.index.get(name).map(|&i| &self.kinds[i])
    }
    /// Kind files that were skipped, with why.
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }
    /// The error for a kind that is not in it.
    pub fn unknown(&self, method: &str, name: &str) -> ApiError {
        let names: Vec<&str> = self.kinds.iter().map(|k| k.name.as_str()).collect();
        let mut e = ApiError::invalid(format!("{method}: unknown kind '{name}'"))
            .hint("build.catalog lists the kinds with what they are")
            .with("similar", json!(gv_core::registry::similar(name, names.iter().copied())))
            .with("kinds", json!(names));
        // A kind file by that name that was skipped: say why it is not a kind.
        let file = format!("{KINDS_DIR}{name}{KIND_SUFFIX}");
        if let Some(s) = self.skipped.iter().find(|s| s.file.ends_with(&file)) {
            e = e.with("skipped", json!({"file": s.file, "reason": s.reason}));
        }
        e
    }
}

/// The kinds made in code. Their names are taken: a kind file cannot replace them.
fn builtin_kinds() -> Vec<KindDef> {
    vec![KindDef {
        name: "rope".into(),
        doc: "Chain rope: 12 linked segments (each a part), 96 mm along X; sockets: the outer end of the first and of the last segment. A rope that winds on a drum is made in the Rope mode (build.rope)".into(),
        source: Source::BuiltIn,
        // A rope's sockets are on its end segments (segment-local), not on one origin.
        sockets: Vec::new(),
        radius: 0.05,
        rooms: vec![Room { layer: 0, shape: RoomShape::Chain { count: ROPE_SEGMENTS, pitch: ROPE_PITCH, radius: ROPE_PITCH * 0.5 + ROPE_RADIUS } }],
        item: false,
        key: Some("9".into()),
        kit: None,
        bodies: ROPE_SEGMENTS,
        // After the weight (120) of the core package, before its items (150).
        order: Some(130),
        machine: None,
    }]
}

// ------------------------------------------------------------------------------------ the registry

/// The catalog as it was last built, and what it was built from.
pub(crate) struct Registry {
    current: Arc<Catalog>,
    /// A complete catalog was built at least once.
    built: bool,
    /// `Assets::mount_generation` of `current`.
    mounted: Option<u64>,
    /// The files `current` was read from, with their `Assets::generation` then: one that was
    /// read again since (hot reload, `assets.reload`) makes the catalog stale. Kind files, the
    /// prefabs they nest and their collider files; those of skipped files too, so that a
    /// mended file makes its kind.
    sources: Vec<(AssetId, u64)>,
    /// Skipped files already warned about (one warning per file and reason).
    warned: Vec<Skipped>,
    /// Kinds already warned about in [`warn_part`], with the reason.
    told: BTreeSet<(String, String)>,
}

impl Default for Registry {
    fn default() -> Self {
        Registry {
            current: Arc::new(Catalog::builtin()),
            built: false,
            mounted: None,
            sources: Vec::new(),
            warned: Vec::new(),
            told: BTreeSet::new(),
        }
    }
}

/// A part of `kind` was spawned and does not weigh what its file says (`why`: its volume of
/// its material, with this world's table, is no mass a body can have, so its mass is the one
/// of its `physics.MassProps` or of its collider). One warning per kind and reason (target
/// `build`); `body.info` of the part says the same in `problem`. Whether a volume gives a mass
/// depends on the world's table (a material may be redefined), so this is the spawn's to say
/// and not something a kind file is skipped for.
pub(crate) fn warn_part(world: &World, kind: &str, why: &str) {
    const MOST: usize = 256;
    let Some(mut reg) = world.runtime_mut::<Registry>() else { return };
    if reg.told.len() >= MOST {
        reg.told.clear();
    }
    if reg.told.insert((kind.to_string(), why.to_string())) {
        log::warn!(target: "build", "kind '{kind}': a part of it does not weigh what its file says in this world: {why}");
    }
}

fn in_tick(app: &App) -> bool {
    app.running_stage().is_some_and(|s| s != Stage::Frame)
}

/// The catalog as it was last built: complete unless the packages are being mounted (again),
/// and the built-in kinds alone before the first build. For what asks about a part that exists
/// (is it an item?); what makes parts asks [`catalog`].
pub fn known(world: &World) -> Arc<Catalog> {
    world.runtime::<Registry>().map_or_else(|| Arc::new(Catalog::builtin()), |r| r.current.clone())
}

/// Is the catalog not the one the mounted packages give (they are still loading, were mounted
/// again, or a file it was read from was read again)? Reads only: the "build" loading gate.
pub(crate) fn stale(app: &App) -> bool {
    let Some(reg) = app.world.runtime::<Registry>() else { return false };
    if in_tick(app) {
        return !reg.built;
    }
    let Some(assets) = app.world.runtime::<Assets>() else { return false };
    !up_to_date(&reg, &assets)
}

fn up_to_date(reg: &Registry, assets: &Assets) -> bool {
    assets.is_mounted()
        && reg.built
        && reg.mounted == Some(assets.mount_generation())
        && reg.sources.iter().all(|(id, generation)| assets.generation(*id) == *generation)
}

/// The complete catalog, or the error that it is still loading (`method` names the caller).
pub fn catalog(app: &App, method: &str) -> Result<Arc<Catalog>, ApiError> {
    if refresh(app) {
        Ok(known(&app.world))
    } else {
        Err(ApiError::bad_state(format!("{method}: the part catalog is still loading (the kind files of the packages)"))
            .hint("call engine.wait_ready, then try again")
            .with("loading", json!({"build": 1})))
    }
}

/// Bring the catalog up to date with the mounted packages. True when it is complete; false
/// while packages are mounting or a kind's files are still loading (they are requested with
/// priority critical, so the loading gates see them). Never builds inside a tick: there the
/// catalog is the one the tick started with.
pub(crate) fn refresh(app: &App) -> bool {
    let (mounted, files, warned) = {
        let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
        if in_tick(app) {
            return reg.built;
        }
        let Some(assets) = app.world.runtime::<Assets>() else {
            // No packages at all: the built-in kinds are the catalog.
            reg.built = true;
            return true;
        };
        if up_to_date(&reg, &assets) {
            return true;
        }
        if !assets.is_mounted() {
            return false;
        }
        (assets.mount_generation(), kind_files(&assets), reg.warned.clone())
    };
    // No borrow of the registry is held while files are read and colliders are built.
    let reserved: Vec<String> = builtin_kinds().into_iter().map(|k| k.name).collect();
    let (mut kinds, mut skipped, mut pending) = (builtin_kinds(), files.bad, false);
    let (mut sources, mut colliders) = (BTreeSet::new(), BTreeSet::new());
    for (name, candidates) in files.by_name {
        // The topmost package's file is the kind; one that cannot be used is skipped, and the
        // kind of the same name below it (if any) stays.
        for (path, package) in candidates.iter().rev() {
            sources.insert(path.clone());
            if reserved.contains(&name) {
                skipped.push(Skipped { file: path.clone(), reason: format!("'{name}' is a kind made in code: a file cannot replace it") });
                continue;
            }
            // What it went through is followed whether it is a kind or not: a skipped kind's
            // file that is mended (a nested prefab, a collider file) makes the kind.
            let mut read = Vec::new();
            let loaded = load_kind(app, &name, path, package, &mut read);
            sources.extend(read);
            match loaded {
                Ok(Some(loaded)) => {
                    colliders.extend(loaded.colliders);
                    kinds.push(loaded.kind);
                    break;
                }
                Ok(None) => {
                    pending = true;
                    break;
                }
                Err(reason) => skipped.push(Skipped { file: path.clone(), reason }),
            }
        }
    }
    if pending {
        return false;
    }
    let generations: Vec<(AssetId, u64)> = {
        let Some(assets) = app.world.runtime::<Assets>() else { return false };
        if !assets.is_mounted() || assets.mount_generation() != mounted {
            return false;
        }
        // Each file under the path it was asked by and under the one it resolves to: either
        // entry may be the one that is read again.
        let mut ids = BTreeSet::new();
        for path in &sources {
            let Ok(p) = AssetPath::parse(path) else { continue };
            ids.insert(p.id());
            if let Ok(r) = assets.vfs().resolve(&p) {
                ids.insert(r.canonical.id());
            }
        }
        ids.into_iter().map(|id| (id, assets.generation(id))).collect()
    };
    for s in skipped.iter().filter(|s| !warned.contains(s)) {
        log::warn!(target: "build", "kind file {} skipped: {}", s.file, s.reason);
    }
    let cat = Catalog::new(kinds, skipped.clone(), colliders.into_iter().collect());
    log::info!(target: "build", "part catalog: {} kind(s), {} file(s) skipped", cat.kinds.len(), skipped.len());
    let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
    reg.sources = generations;
    reg.warned = skipped;
    reg.current = Arc::new(cat);
    reg.built = true;
    reg.mounted = Some(mounted);
    true
}

/// Keep the collider files of the kinds requested (critical): a spawn never waits for one.
pub(crate) fn request_colliders(app: &App) {
    let cat = known(&app.world);
    let Some(mut assets) = app.world.runtime_mut::<Assets>() else { return };
    for path in &cat.colliders {
        let _ = assets.request(path, Priority::Critical);
    }
}

#[derive(Default)]
struct KindFiles {
    /// Kind name -> `(file, package)` of every package that has it, in mount order (the last
    /// one is on top).
    by_name: BTreeMap<String, Vec<(String, String)>>,
    /// Files in the kinds folder whose name is not a kind name.
    bad: Vec<Skipped>,
}

/// Why a kind file of a bundle is no kind (`build.catalog` lists the file with it).
pub const BUNDLE_KIND_REASON: &str =
    "a bundle adds no kinds (docs/systems/bundles.md): the toolbox is a package's to fill; the file is still a prefab (scene.spawn)";

/// The kind files of the mounted packages. Imported bundles (untrusted content, namespaced)
/// add none: like UI panels, the toolbox is not theirs to change. Their kind files are
/// listed as skipped with that reason, so the rule is not something to guess.
fn kind_files(assets: &Assets) -> KindFiles {
    let mut out = KindFiles::default();
    for m in assets.vfs().mounts.iter() {
        for rel in m.files.range(KINDS_DIR.to_string()..).map(|(p, _)| p).take_while(|p| p.starts_with(KINDS_DIR)) {
            let Some(stem) = rel[KINDS_DIR.len()..].strip_suffix(KIND_SUFFIX) else { continue };
            let path = format!("{}:{rel}", m.id);
            if m.is_bundle() {
                out.bad.push(Skipped { file: path, reason: BUNDLE_KIND_REASON.into() });
                continue;
            }
            let ok =
                !stem.is_empty() && stem.len() <= 64 && stem.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if ok {
                out.by_name.entry(stem.to_string()).or_default().push((path, m.id.clone()));
            } else {
                out.bad.push(Skipped {
                    file: path,
                    reason: format!(
                        "'{stem}' is not a kind name: lower-case letters, digits and underscores (at most 64), directly in {KINDS_DIR}"
                    ),
                });
            }
        }
    }
    out
}

/// `meta.kind` of a kind file: what the workshop needs to know beside the body.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct KindMeta {
    /// Place in the toolbox; kinds without one come last, by name.
    #[serde(default)]
    order: Option<i64>,
    /// An item (used up where a hand uses it: the anchor, the motor).
    #[serde(default)]
    item: bool,
    /// The key that spawns one at the local player's hand.
    #[serde(default)]
    key: Option<String>,
    /// Bounding radius about the origin (m): the room a new one needs, unless `bar` or `box`.
    #[serde(default)]
    radius: Option<f32>,
    /// `[x0, x1, r]`: the room is a bar of half-width r along local X.
    #[serde(default)]
    bar: Option<[f32; 3]>,
    /// `[hx, hy]`: the room is this box about the origin.
    #[serde(default, rename = "box")]
    boxed: Option<[f32; 2]>,
}

/// `build.Part` as a kind file states it (the spawn writes `kind`).
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct PartSpec {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    sockets: Vec<[f32; 2]>,
}

struct Loaded {
    kind: KindDef,
    /// Its collider files.
    colliders: Vec<String>,
}

/// A spawn key a kind file may state: one lower-case letter or digit that the hand's own
/// controls leave free ([`crate::hand::reserved_key`]).
fn spawn_key(key: &str) -> Result<(), String> {
    let one = key.len() == 1 && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !one {
        return Err(format!("meta.kind.key '{}' is one lower-case letter or digit (a-z, 0-9)", key.chars().take(16).collect::<String>()));
    }
    if crate::hand::reserved_key(key) {
        return Err(format!(
            "meta.kind.key '{key}' is a key of the hand's own controls ({}): pick another",
            crate::hand::RESERVED_KEYS.join(" ")
        ));
    }
    Ok(())
}

fn length(what: &str, v: f32) -> Result<f32, String> {
    if v.is_finite() && v > 0.0 && v <= MAX_KIND_REACH {
        Ok(v)
    } else {
        Err(format!("{what} must be a length in metres, > 0 and <= {MAX_KIND_REACH}, got {v}"))
    }
}

/// Is `v` (m) further from the origin than a kind may reach (or no number at all)?
fn too_far(v: f32) -> bool {
    !v.is_finite() || v > MAX_KIND_REACH
}

fn within(what: &str, v: f32) -> Result<f32, String> {
    if v.is_finite() && v.abs() <= MAX_KIND_REACH { Ok(v) } else { Err(format!("{what} must be within ±{MAX_KIND_REACH} m, got {v}")) }
}

/// Read one kind file. `Ok(None)` = one of its files is still loading; `Err` = why it is not a
/// kind. `read` receives every file it went through, whatever the outcome: the prefab files
/// and the collider file.
fn load_kind(app: &App, name: &str, path: &str, package: &str, read: &mut Vec<String>) -> Result<Option<Loaded>, String> {
    let resolved = resolve_prefab_reading(app, path, &serde_json::Map::new(), read);
    let mut prefab = match resolved {
        Ok(Some(p)) => p,
        Ok(None) => return Ok(None),
        Err(e) => return Err(e.message),
    };
    let meta: KindMeta = match prefab.meta.get("kind") {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("meta.kind: {e}"))?,
        None => KindMeta::default(),
    };
    if let Some(key) = &meta.key {
        spawn_key(key)?;
    }
    match prefab.entities.len() {
        1 => {}
        0 => return Err("it has no entity: a kind is one body (or a machine: several bodies and their connectors)".into()),
        _ => return load_machine(app, name, path, package, prefab, meta, read),
    }
    let body = &mut prefab.entities[0];
    // What the file states of build.Part; the spawn writes the component.
    let part: PartSpec = match body.components.remove("build.Part") {
        Some(v) => serde_json::from_value(v).map_err(|e| format!("build.Part: {e}"))?,
        None => PartSpec::default(),
    };
    if part.kind.as_deref().is_some_and(|k| k != name) {
        return Err(format!(
            "build.Part.kind is '{}' and the file is the kind '{name}': leave it out (the file's name is the kind)",
            part.kind.unwrap_or_default()
        ));
    }
    if part.sockets.len() > MAX_SOCKETS {
        return Err(format!("build.Part.sockets: {} sockets, {MAX_SOCKETS} at most", part.sockets.len()));
    }
    for s in &part.sockets {
        within("a socket's x", s[0])?;
        within("a socket's y", s[1])?;
    }
    // A placeholder would be replaced by its kind in the next tick, for ever if that is this one.
    if body.components.contains_key("build.Kit") {
        return Err("its body has build.Kit: a kind is a part, not a placeholder for one".into());
    }
    // Every component is one the engine knows and takes: a spawn of a registered kind does not
    // fail on its content.
    for (c, v) in &body.components {
        app.world.check_json(c, v.clone()).map_err(|e| e.to_string())?;
    }
    let typed = |c: &str| body.components.get(c).cloned();
    let (Some(rb), Some(col)) = (typed("physics.RigidBody"), typed("physics.Collider")) else {
        return Err("it has no body: its entity needs physics.RigidBody and physics.Collider".into());
    };
    let rb: RigidBody = serde_json::from_value(rb).map_err(|e| format!("physics.RigidBody: {e}"))?;
    if rb.kind != BodyKind::Dynamic {
        return Err("its body must be dynamic (physics.RigidBody.kind): a part is something hands carry".into());
    }
    let mut collider: Collider = serde_json::from_value(col).map_err(|e| format!("physics.Collider: {e}"))?;
    if let Some(t) = typed("core.Transform2D") {
        let t: Transform2D = serde_json::from_value(t).map_err(|e| format!("core.Transform2D: {e}"))?;
        if t.pos != [0.0, 0.0] || t.rot != 0.0 {
            return Err(format!(
                "its body is at {:?} turned {} in the file: a kind's body sits at the prefab's origin (build.spawn's pos is the part's origin; move the collider and the mesh instead)",
                t.pos, t.rot
            ));
        }
    }
    // Its collider, as a spawn hardens it: the file is there (critical content) and the shape
    // can be built.
    let mut collider_file = None;
    if let Shape::Asset { path: file, solid } = &mut collider.shape {
        *solid = true;
        collider_file = Some(file.clone());
        read.push(file.clone());
        if let Some(mut assets) = app.world.runtime_mut::<Assets>() {
            if assets.has_sync_io() && assets.is_mounted() {
                let _ = assets.load_now(file);
            }
            let _ = assets.request(file, Priority::Critical);
        }
    }
    let [lo, hi] = match collider_box(&app.world, &collider, &Transform2D::default()) {
        Ok(b) => b,
        Err(NoBox::Loading(_)) => return Ok(None),
        Err(NoBox::Invalid(why)) => return Err(format!("its collider cannot be built: {why}")),
    };
    // How far the collider reaches from the origin: the far corner of its box.
    let reach = [lo[0].abs().max(hi[0].abs()), lo[1].abs().max(hi[1].abs())];
    let corner = (reach[0] * reach[0] + reach[1] * reach[1]).sqrt();
    if too_far(corner) {
        return Err(format!("its collider reaches {corner} m from its origin, and a kind reaches {MAX_KIND_REACH} m at most"));
    }
    // The room a new one needs, and how far that reaches: as stated, else the collider's own box.
    let (shape, room_reach) = match (meta.bar, meta.boxed) {
        (Some(_), Some(_)) => return Err("meta.kind states both bar and box: a kind's room is one of them".into()),
        (Some([x0, x1, r]), None) => {
            let (x0, x1, r) = (within("meta.kind.bar x0", x0)?, within("meta.kind.bar x1", x1)?, length("meta.kind.bar r", r)?);
            if x0 > x1 {
                return Err(format!("meta.kind.bar is [x0, x1, r] with x0 <= x1, got [{x0}, {x1}, {r}]"));
            }
            if (x1 - x0) / (0.9 * r) > MAX_BAR_CIRCLES {
                return Err(format!("meta.kind.bar [{x0}, {x1}, {r}] is more than {MAX_BAR_CIRCLES} times longer than it is wide"));
            }
            (RoomShape::Bar { x0, x1, r }, x0.abs().max(x1.abs()) + r)
        }
        (None, Some([hx, hy])) => {
            let half = [length("meta.kind.box hx", hx)?, length("meta.kind.box hy", hy)?];
            (RoomShape::Box { center: [0.0, 0.0], half }, (half[0] * half[0] + half[1] * half[1]).sqrt())
        }
        (None, None) => match meta.radius {
            Some(r) => (RoomShape::Circle { radius: length("meta.kind.radius", r)? }, r),
            None => {
                let center = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
                let half = [((hi[0] - lo[0]) * 0.5).max(MIN_ROOM_HALF), ((hi[1] - lo[1]) * 0.5).max(MIN_ROOM_HALF)];
                (RoomShape::Box { center, half }, corner.max(MIN_ROOM_HALF))
            }
        },
    };
    if too_far(room_reach) {
        return Err(format!("its room reaches {room_reach} m from its origin, and a kind reaches {MAX_KIND_REACH} m at most (meta.kind)"));
    }
    // The bounding radius: as stated, else how far the room reaches.
    let radius = match meta.radius {
        Some(r) => length("meta.kind.radius", r)?,
        None => room_reach,
    };
    // A tool kind: the def its body works as (the component was checked above).
    let kit = body.components.get("tool.Tool").and_then(|t| t.get("def")).and_then(Value::as_str).map(str::to_string);
    let kind = KindDef {
        name: name.to_string(),
        doc: prefab.doc.clone().unwrap_or_default(),
        sockets: part.sockets,
        radius,
        rooms: vec![Room { layer: 0, shape }],
        item: meta.item,
        key: meta.key.clone(),
        kit,
        bodies: 1,
        order: meta.order,
        machine: None,
        source: Source::Prefab { path: path.to_string(), package: package.to_string(), prefab: Arc::new(prefab) },
    };
    Ok(Some(Loaded { kind, colliders: collider_file.into_iter().collect() }))
}

/// Most entities of a machine kind's file (its bodies are at most [`crate::build::MAX_PARTS`]).
pub const MAX_MACHINE_ENTITIES: usize = 4096;

/// A position in a file's entities, for a message: `entities[3] 'boom'`.
fn label(prefab: &ResolvedPrefab, i: usize) -> String {
    match &prefab.entities[i].name {
        Some(n) => format!("entities[{i}] '{n}'"),
        None => format!("entities[{i}]"),
    }
}

/// The entity a reference `"@name"` names in the file (one entity of that name), or why not.
fn named(by_name: &BTreeMap<String, Vec<usize>>, r: &str) -> Result<usize, String> {
    match by_name.get(r).map(Vec::as_slice) {
        Some([one]) => Ok(*one),
        Some(many) => Err(format!("'@{r}' names {} entities of the file: give each a name of its own", many.len())),
        None => Err(format!("'@{r}' names no entity of the file: a kind refers only to what it is made of")),
    }
}

/// `v` with its references (`"@name"`) as placeholder ids of the entities they name, so the
/// engine can check it as it will be (`"@@"` is a literal `@`); the positions named are pushed.
fn placeholders(v: &mut Value, by_name: &BTreeMap<String, Vec<usize>>, out: &mut Vec<usize>) -> Result<(), String> {
    match v {
        Value::String(s) => {
            if let Some(lit) = s.strip_prefix("@@") {
                *s = format!("@{lit}");
            } else if let Some(r) = s.strip_prefix('@') {
                let i = named(by_name, r)?;
                out.push(i);
                *s = format!("{}v1", i + 1);
            }
        }
        Value::Array(a) => {
            for x in a {
                placeholders(x, by_name, out)?;
            }
        }
        Value::Object(o) => {
            for x in o.values_mut() {
                placeholders(x, by_name, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The entity a reference field names: `"@name"` → its position.
fn refers(v: Option<&Value>, by_name: &BTreeMap<String, Vec<usize>>) -> Result<Option<usize>, String> {
    match v.and_then(Value::as_str).and_then(|s| s.strip_prefix('@')).filter(|s| !s.starts_with('@')) {
        Some(r) => named(by_name, r).map(Some),
        None => Ok(None),
    }
}

/// The plugs of a kind file that stand at its sockets: (plug body, socket host) for each free,
/// armed plug body whose origin is within reach of a free socket that is on and takes its tag,
/// on the host's layer, in the file's own poses. The first tick docks each (the dock plugin's
/// rule), so such a plug is tied to the host as a docked one is.
fn plugs_at_sockets(
    prefab: &ResolvedPrefab,
    bodies: &[usize],
    docks: &[usize],
    by_name: &BTreeMap<String, Vec<usize>>,
) -> Vec<(usize, usize)> {
    let comp = |i: usize, c: &str| prefab.entities[i].components.get(c);
    let pose =
        |i: usize| -> Transform2D { comp(i, "core.Transform2D").cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default() };
    let layer = |i: usize| comp(i, "physics.DepthLayer").and_then(|d| d.get("index")).and_then(Value::as_i64).unwrap_or(0);
    let pair = |v: Option<&Value>, or: [f32; 2]| -> [f32; 2] { v.cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or(or) };
    let mut out = Vec::new();
    for &b in bodies {
        let Some(plug) = comp(b, "dock.Plug") else { continue };
        if plug.get("armed").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let tag = plug.get("tag").and_then(Value::as_str);
        let at = pose(b).pos;
        for &d in docks {
            let Some(s) = comp(d, "dock.Socket") else { continue };
            let Ok(Some(host)) = refers(s.get("host"), by_name) else { continue };
            if s.get("on").and_then(Value::as_bool) == Some(false)
                || s.get("accepts").and_then(Value::as_str) != tag
                || layer(host) != layer(b)
            {
                continue;
            }
            let reach = s.get("reach").and_then(Value::as_f64).map_or(crate::dock::DEFAULT_REACH, |r| r as f32);
            let h = pose(host);
            let local = rotate(pair(s.get("local"), [0.0, 0.0]), h.rot);
            let seat = [h.pos[0] + local[0], h.pos[1] + local[1]];
            let (dx, dy) = (at[0] - seat[0], at[1] - seat[1]);
            if (dx * dx + dy * dy).sqrt() <= reach {
                out.push((b, host));
            }
        }
    }
    out
}

/// A machine kind (docs/systems/workshop.md, "Machine kinds"): a file of several entities, each
/// a body (a dynamic body with a collider: a part of the machine), a fastener between two of
/// them, a pin one of them hosts, the joint that holds a part on a pin, a rope tied to its
/// bodies only (`build.Cable`) or a stretch of a rope's drawing, a socket one of them hosts
/// (`dock.Socket`, free), the machine's root or a script entity of it. Its bodies are all
/// joined: bound (fasteners and pins) or tied (ropes, and plugs that stand at its sockets: a
/// wire, a machine saved with its wire docked); nothing refers outside the file; nothing holds
/// it to the board. Each body needs the room of its collider's box on its layer (relative to
/// the one the kind is spawned on).
fn load_machine(
    app: &App,
    name: &str,
    path: &str,
    package: &str,
    prefab: ResolvedPrefab,
    meta: KindMeta,
    read: &mut Vec<String>,
) -> Result<Option<Loaded>, String> {
    if meta.item || meta.bar.is_some() || meta.boxed.is_some() {
        return Err("meta.kind of a machine states order and radius only: each body needs the room of its own box".into());
    }
    let n = prefab.entities.len();
    if n > MAX_MACHINE_ENTITIES {
        return Err(format!("it makes {n} entities, and a machine kind {MAX_MACHINE_ENTITIES} at most"));
    }
    let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, e) in prefab.entities.iter().enumerate() {
        if let Some(nm) = &e.name {
            by_name.entry(nm.clone()).or_default().push(i);
        }
    }
    // The stretches of the ropes' drawings: what a rope's `segments` name.
    let mut drawn: Vec<usize> = Vec::new();
    for e in &prefab.entities {
        if let Some(c) = e.components.get("build.Cable") {
            for seg in c.get("segments").and_then(Value::as_array).into_iter().flatten() {
                drawn.extend(refers(Some(seg), &by_name)?);
            }
        }
    }
    drawn.sort_unstable();
    drawn.dedup();
    // What each entity is.
    let (mut bodies, mut fasteners, mut pins, mut joints, mut scripts, mut root) = (vec![], vec![], vec![], vec![], vec![], None);
    let (mut ropes, mut docks) = (Vec::new(), Vec::new());
    for (i, e) in prefab.entities.iter().enumerate() {
        let has = |c: &str| e.components.contains_key(c);
        if has("build.Kit") {
            return Err(format!("{} has build.Kit: a kind is made of parts, not placeholders for them", label(&prefab, i)));
        }
        if has("build.BoardPoint") || (has("build.Anchor") && (has("physics.RigidBody") || has("physics.Collider"))) {
            return Err(format!("{} is a point or pin of the board: a kind is carried and holds to nothing", label(&prefab, i)));
        }
        if has("machine.Machine") {
            if let Some(r) = root {
                return Err(format!("{} and {} are both roots: a machine has one", label(&prefab, r), label(&prefab, i)));
            }
            if has("physics.RigidBody") || has("physics.Collider") {
                return Err(format!("{} is a body and a root: a root is an entity of its own", label(&prefab, i)));
            }
            root = Some(i);
        } else if has("dock.Socket") {
            if has("physics.RigidBody") || has("physics.Collider") || has("build.Anchor") || has("build.Fastener") {
                return Err(format!("{} is a socket and a body or connector: a socket is an entity of its own", label(&prefab, i)));
            }
            docks.push(i);
        } else if has("physics.RigidBody") || has("physics.Collider") {
            bodies.push(i);
        } else if has("build.Anchor") {
            pins.push(i);
        } else if has("build.Fastener") {
            fasteners.push(i);
        } else if has("build.Cable") {
            ropes.push(i);
        } else if has("physics.Joint") {
            joints.push(i);
        } else if has("machine.Member") {
            scripts.push(i);
        } else if drawn.binary_search(&i).is_ok() && !has("physics.RigidBody") && !has("physics.Collider") {
            // A stretch of a rope's drawing: a pose and a look.
        } else {
            return Err(format!("{} is no body, connector, socket, root or script entity of a machine", label(&prefab, i)));
        }
    }
    if bodies.len() > crate::build::MAX_PARTS {
        return Err(format!("it has {} bodies, and the workshop holds {} parts", bodies.len(), crate::build::MAX_PARTS));
    }
    // Every component is one the engine takes, with its references naming entities of the file.
    for (i, e) in prefab.entities.iter().enumerate() {
        for (c, v) in &e.components {
            let mut v = v.clone();
            placeholders(&mut v, &by_name, &mut Vec::new()).map_err(|why| format!("{} {c}: {why}", label(&prefab, i)))?;
            app.world.check_json(c, v).map_err(|err| format!("{} {c}: {err}", label(&prefab, i)))?;
        }
    }
    let comp = |i: usize, c: &str| prefab.entities[i].components.get(c);
    let is_body = |i: usize| bodies.binary_search(&i).is_ok();
    // Bound together: fasteners and pins join its bodies into one.
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    fn join(p: &mut [usize], a: usize, b: usize) {
        let (ra, rb) = (find(p, a), find(p, b));
        p[ra.max(rb)] = ra.min(rb);
    }
    for &f in &fasteners {
        let j = comp(f, "physics.Joint").ok_or_else(|| format!("{} is a fastener without its physics.Joint", label(&prefab, f)))?;
        let (a, b) = (refers(j.get("a"), &by_name)?, refers(j.get("b"), &by_name)?);
        match (a, b) {
            (Some(a), Some(b)) if is_body(a) && is_body(b) => join(&mut parent, a, b),
            _ => return Err(format!("{} does not join two bodies of the file (physics.Joint a and b: \"@name\")", label(&prefab, f))),
        }
    }
    let mut locks = Vec::new();
    for &pi in &pins {
        let a = comp(pi, "build.Anchor").cloned().unwrap_or_default();
        let host = refers(a.get("host"), &by_name)?.filter(|h| is_body(*h)).ok_or_else(|| {
            format!("{} is a pin of the board (no host body of the file): a kind is carried and holds to nothing", label(&prefab, pi))
        })?;
        if let Some(l) = a.get("lock").filter(|l| !l.is_null()) {
            let part = refers(l.get("part"), &by_name)?.filter(|x| is_body(*x));
            let joint = refers(l.get("joint"), &by_name)?.filter(|x| joints.binary_search(x).is_ok());
            match (part, joint) {
                (Some(part), Some(joint)) => {
                    join(&mut parent, host, part);
                    locks.push(joint);
                }
                _ => return Err(format!("{}'s lock does not name a body and a joint of the file", label(&prefab, pi))),
            }
        }
    }
    // A rope is tied to bodies of the file only (a rope tied to the board holds the kind to it),
    // its joint between its last two ties, its drawing a stretch for each two ties.
    for &r in &ropes {
        let cable = comp(r, "build.Cable").cloned().unwrap_or_default();
        let ties = cable.get("ties").and_then(Value::as_array).cloned().unwrap_or_default();
        if ties.len() < 2 {
            return Err(format!("{} is a rope of fewer than two ties", label(&prefab, r)));
        }
        let mut tied = Vec::with_capacity(ties.len());
        for t in &ties {
            let on = refers(t.get("body"), &by_name)?.filter(|b| is_body(*b));
            if on.is_none() || t.get("board").and_then(Value::as_bool) == Some(true) {
                return Err(format!(
                    "{} is a rope tied to something that is no body of the file: a kind is carried and holds to nothing",
                    label(&prefab, r)
                ));
            }
            tied.extend(on);
        }
        let segs = cable.get("segments").and_then(Value::as_array).map_or(0, Vec::len);
        if segs != 0 && segs != ties.len() - 1 {
            return Err(format!("{} has {segs} stretches of drawing for {} ties: one for each two", label(&prefab, r), ties.len()));
        }
        let j = comp(r, "physics.Joint").ok_or_else(|| format!("{} is a rope without its physics.Joint", label(&prefab, r)))?;
        let (a, b) = (refers(j.get("a"), &by_name)?, refers(j.get("b"), &by_name)?);
        if a != tied.get(tied.len() - 2).copied() || b != tied.last().copied() {
            return Err(format!("{}'s physics.Joint is not between its last two ties", label(&prefab, r)));
        }
    }
    // A socket is on a body of the file, and free; so is a plug.
    for &d in &docks {
        let sock = comp(d, "dock.Socket").cloned().unwrap_or_default();
        if !refers(sock.get("host"), &by_name)?.is_some_and(is_body) {
            return Err(format!("{}: its dock.Socket's host is no body of the file (\"@name\")", label(&prefab, d)));
        }
        if ["plug", "joint"].iter().any(|k| sock.get(*k).is_some_and(|v| !v.is_null())) {
            return Err(format!("{}: a kind's socket is free (dock.Socket plug and joint null): the tick docks", label(&prefab, d)));
        }
    }
    for &b in &bodies {
        if let Some(plug) = comp(b, "dock.Plug")
            && ["socket", "to", "from"].iter().any(|k| plug.get(*k).is_some_and(|v| !v.is_null()))
        {
            return Err(format!("{}: a kind's plug is free (dock.Plug socket, to and from null): the tick docks", label(&prefab, b)));
        }
    }
    if let Some(j) = joints.iter().find(|j| !locks.contains(j)) {
        return Err(format!(
            "{} is a joint that is no fastener and holds no part on a pin: join bodies with a fastener (build.Fastener)",
            label(&prefab, *j)
        ));
    }
    if bodies.is_empty() {
        return Err("it has no body: a machine kind is bodies and the connectors between them".into());
    }
    // Tied, beside bound: a rope joins the bodies it is tied to, and a free plug that stands
    // within reach of a free socket of the file that takes it, on its host's layer, joins that
    // host (the first tick docks it). A kind is one thing the panel puts down: a wire is two
    // plugs and the cable between them; a cart saved with its wire docked has the wire.
    for &r in &ropes {
        let ties = comp(r, "build.Cable").and_then(|c| c.get("ties")).and_then(Value::as_array).cloned().unwrap_or_default();
        let tied: Vec<usize> = ties.iter().filter_map(|t| refers(t.get("body"), &by_name).ok().flatten()).collect();
        for w in tied.windows(2) {
            join(&mut parent, w[0], w[1]);
        }
    }
    for (plug, host) in plugs_at_sockets(&prefab, &bodies, &docks, &by_name) {
        join(&mut parent, plug, host);
    }
    if let Some(b) = bodies.iter().find(|b| find(&mut parent, **b) != find(&mut parent, bodies[0])) {
        return Err(format!(
            "{} is not joined to {}: a machine kind is one thing, its bodies bound by fasteners and pins or tied by ropes and by plugs standing at its sockets",
            label(&prefab, *b),
            label(&prefab, bodies[0])
        ));
    }
    // Its root and scripts.
    if let Some(r) = root {
        let m = comp(r, "machine.Machine").cloned().unwrap_or_default();
        let pivot = refers(m.get("pivot").and_then(|p| p.get("body")), &by_name)?;
        if !pivot.is_some_and(is_body) {
            return Err(format!("{}: its pivot is on no body of the file", label(&prefab, r)));
        }
    }
    for &i in bodies.iter().chain(&scripts) {
        if let Some(m) = comp(i, "machine.Member") {
            let of = refers(m.get("machine"), &by_name)?;
            if of.is_none() || of != root {
                return Err(format!("{}: machine.Member names no root of the file", label(&prefab, i)));
            }
        }
    }
    // Each body: dynamic, its pose and layer in the kind's frame, its room.
    let (mut rooms, mut colliders, mut reach, mut top, mut sockets) = (Vec::new(), Vec::new(), 0.0f32, 0, Vec::new());
    for (k, &i) in bodies.iter().enumerate() {
        let rb: RigidBody = comp(i, "physics.RigidBody")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("{} physics.RigidBody: {e}", label(&prefab, i)))?
            .unwrap_or_default();
        let col = comp(i, "physics.Collider")
            .ok_or_else(|| format!("{} has no physics.Collider: a body of a kind is a part", label(&prefab, i)))?;
        if comp(i, "physics.RigidBody").is_none() || rb.kind != BodyKind::Dynamic {
            return Err(format!("{} must be a dynamic body (physics.RigidBody.kind): a part is something hands carry", label(&prefab, i)));
        }
        let mut collider: Collider =
            serde_json::from_value(col.clone()).map_err(|e| format!("{} physics.Collider: {e}", label(&prefab, i)))?;
        let pose: Transform2D = comp(i, "core.Transform2D")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| format!("{} core.Transform2D: {e}", label(&prefab, i)))?
            .unwrap_or_default();
        let layer = comp(i, "physics.DepthLayer").and_then(|d| d.get("index")).and_then(Value::as_i64).unwrap_or(0);
        if !(0..=i64::from(crate::build::MAX_LAYER)).contains(&layer) {
            return Err(format!(
                "{} is on layer {layer}: a kind's layers count from 0 (the one it is spawned on) to {}",
                label(&prefab, i),
                crate::build::MAX_LAYER
            ));
        }
        top = top.max(layer as i32);
        if let Some(p) = comp(i, "build.Part") {
            let part: PartSpec = serde_json::from_value(p.clone()).map_err(|e| format!("{} build.Part: {e}", label(&prefab, i)))?;
            if part.sockets.len() > MAX_SOCKETS {
                return Err(format!("{} build.Part.sockets: {} sockets, {MAX_SOCKETS} at most", label(&prefab, i), part.sockets.len()));
            }
            for s in &part.sockets {
                within("a socket's x", s[0])?;
                within("a socket's y", s[1])?;
            }
            if k == 0 {
                sockets = part.sockets;
            }
        }
        if let Shape::Asset { path: file, solid } = &mut collider.shape {
            *solid = true;
            colliders.push(file.clone());
            read.push(file.clone());
            if let Some(mut assets) = app.world.runtime_mut::<Assets>() {
                if assets.has_sync_io() && assets.is_mounted() {
                    let _ = assets.load_now(file);
                }
                let _ = assets.request(file, Priority::Critical);
            }
        }
        let [lo, hi] = match collider_box(&app.world, &collider, &pose) {
            Ok(b) => b,
            Err(NoBox::Loading(_)) => return Ok(None),
            Err(NoBox::Invalid(why)) => return Err(format!("{}: its collider cannot be built: {why}", label(&prefab, i))),
        };
        let far = [lo[0].abs().max(hi[0].abs()), lo[1].abs().max(hi[1].abs())];
        reach = reach.max((far[0] * far[0] + far[1] * far[1]).sqrt());
        let center = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
        let half = [((hi[0] - lo[0]) * 0.5).max(MIN_ROOM_HALF), ((hi[1] - lo[1]) * 0.5).max(MIN_ROOM_HALF)];
        rooms.push(Room { layer: layer as i32, shape: RoomShape::Box { center, half } });
    }
    if too_far(reach) {
        return Err(format!("its bodies reach {reach} m from its origin, and a kind reaches {MAX_KIND_REACH} m at most"));
    }
    for &pi in &pins {
        let l = comp(pi, "build.Anchor").and_then(|a| a.get("layer")).and_then(Value::as_i64).unwrap_or(0);
        if !(0..=i64::from(crate::build::MAX_LAYER) + 1).contains(&l) {
            return Err(format!("{} is on layer {l}: a kind's layers count from 0 (the one it is spawned on)", label(&prefab, pi)));
        }
    }
    let radius = match meta.radius {
        Some(r) => length("meta.kind.radius", r)?,
        None => reach.max(MIN_ROOM_HALF),
    };
    let link = |f: &usize| comp(*f, "build.Fastener").and_then(|v| v.get("kind")).and_then(Value::as_str) != Some("link");
    let spec = MachineSpec {
        connectors: pins.len() + fasteners.iter().filter(|f| link(f)).count() + ropes.len(),
        scripts: scripts.len(),
        bodies: bodies.clone(),
        pins,
        root,
        top,
    };
    colliders.sort();
    colliders.dedup();
    let kind = KindDef {
        name: name.to_string(),
        doc: prefab.doc.clone().unwrap_or_default(),
        sockets,
        radius,
        rooms,
        item: false,
        key: meta.key.clone(),
        kit: None,
        bodies: bodies.len(),
        order: meta.order,
        machine: Some(spec),
        source: Source::Prefab { path: path.to_string(), package: package.to_string(), prefab: Arc::new(prefab) },
    };
    Ok(Some(Loaded { kind, colliders }))
}

/// The catalog is built again at its next refresh (`machine.save` wrote a kind file).
pub(crate) fn invalidate(world: &World) {
    if let Some(mut reg) = world.runtime_mut::<Registry>() {
        reg.mounted = None;
    }
}

/// One kind as `build.catalog` lists it.
pub(crate) fn kind_json(k: &KindDef) -> Value {
    let rope = k.chain().map(|(segments, pitch)| json!({"segments": segments, "pitch": pitch, "radius": ROPE_RADIUS}));
    let mut v = json!({
        "kind": k.name, "doc": k.doc, "item": k.item, "key": k.key, "kit": k.kit, "sockets": k.sockets, "radius": k.radius,
        "bar": k.bar(), "box": k.room_box().filter(|_| k.machine.is_none()).map(|(_, half)| half), "rope": rope,
        "source": k.source_path(), "package": k.package(),
    });
    // A box that is not about the origin (a room derived from an off-centre collider).
    if let Some((center, _)) = k.room_box().filter(|(c, _)| *c != [0.0, 0.0] && k.machine.is_none()) {
        v["box_center"] = json!(center);
    }
    // A machine kind: the room each of its bodies needs, by layer above the one it is spawned on.
    if let Some(m) = &k.machine {
        let rooms: Vec<Value> = k
            .rooms
            .iter()
            .filter_map(|r| match r.shape {
                RoomShape::Box { center, half } => Some(json!({"layer": r.layer, "center": center, "box": half})),
                _ => None,
            })
            .collect();
        v["machine"] = json!({
            "bodies": k.bodies, "connectors": m.connectors, "scripts": m.scripts, "root": m.root.is_some(),
            "layers": m.top + 1, "rooms": rooms,
        });
    }
    v
}

pub(crate) fn register(app: &mut App) {
    app.world.insert_runtime(Registry::default());
    // The kind files and what they name are critical content: requested here, every frame
    // and before every API tick, so the loading gates cover them; the "build" gate itself holds
    // ticks until the catalog is the one the mounted packages give.
    app.add_prefetch("build", |app| {
        refresh(app);
        request_colliders(app);
    });
    app.add_loading_gate("build", |app| usize::from(stale(app)));
}
