//! Package manifests (`package.toml`) and deterministic dependency resolution / load order.
//!
//! ```toml
//! [package]
//! id = "test_mod"              # required: [a-z][a-z0-9_]*, equals the folder / archive name
//! name = "Test Mod"            # display name
//! version = "0.1.0"            # MAJOR.MINOR.PATCH
//! engine = ">=0.1"             # engine version requirement (default "*")
//! description = "..."
//! authors = ["..."]
//! enabled = false              # default enabled state (config / assets.enable_package override it)
//! load_after = ["other_mod"]   # soft ordering: load after these *if* they are enabled
//! readme = "README.md"         # instructions for users and agents (bundle.info shows them;
//!                              # default README.md when the package has one)
//!
//! [dependencies]               # hard: must exist, be enabled and match the requirement
//! core = ">=0.1"
//!
//! [overrides]                  # explicit redirects: requested path -> file in THIS package
//! "core:/prefabs/marker.prefab.json" = "prefabs/marker_red.prefab.json"
//!
//! [scripts]
//! main = "scripts/main.luau"   # entry script (run by gv_script)
//!
//! [scenes]
//! start = "scenes/sandbox.scene.json"   # scene loaded at startup (topmost package wins)
//! list = ["scenes/sandbox.scene.json"]  # optional; *.scene.json files are discovered anyway
//! ```
use crate::{AssetPath, version::Version, version::VersionReq};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Parsed `package.toml`.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub package: PackageInfo,
    /// Hard dependencies: package id -> version requirement.
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    /// Explicit overrides: requested asset path (`"core:/x"` or `"/x"`) -> path inside this package.
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub scripts: Scripts,
    #[serde(default)]
    pub scenes: Scenes,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PackageInfo {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub version: String,
    /// Engine version requirement (default "*").
    #[serde(default = "any_req")]
    pub engine: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    /// Default enabled state. Config / `assets.enable_package` override it.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Soft ordering constraints: load after these packages when they are enabled.
    #[serde(default)]
    pub load_after: Vec<String>,
    /// Package-relative Markdown file with instructions (`bundle.info` returns its text).
    /// Default: `README.md` when the package has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readme: Option<String>,
}
fn any_req() -> String {
    "*".into()
}
fn yes() -> bool {
    true
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Scripts {
    /// Entry script, package-relative (e.g. "scripts/main.luau").
    #[serde(default)]
    pub main: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Scenes {
    /// Scene loaded at startup. The topmost (last loaded) package that sets it wins.
    #[serde(default)]
    pub start: Option<String>,
    /// Scenes this package advertises (optional; `*.scene.json` files are discovered anyway).
    #[serde(default)]
    pub list: Vec<String>,
}

/// Validate a package id: `[a-z][a-z0-9_]*`, at most 64 chars. Ids double as namespaces for mod
/// components (`<id>.<Type>`), so no dots or dashes.
pub fn validate_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok { Ok(()) } else { Err(format!("bad package id '{id}': use [a-z][a-z0-9_]* (max 64 chars), e.g. 'my_mod'")) }
}

/// Normalize a package-relative path from a manifest (`"scenes/a.json"` or `"/scenes/a.json"`)
/// to the VFS form `"/scenes/a.json"`.
pub fn rel_path(p: &str) -> Result<String, String> {
    let p = p.trim();
    let s = if p.starts_with('/') { p.to_string() } else { format!("/{p}") };
    let ap = AssetPath::parse(&s)?;
    Ok(ap.path)
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let m: Manifest = toml::from_str(text).map_err(|e| format!("package.toml: {e}"))?;
        m.validate()?;
        Ok(m)
    }
    pub fn id(&self) -> &str {
        &self.package.id
    }
    pub fn version(&self) -> Version {
        Version::parse(&self.package.version).unwrap_or(Version::new(0, 0, 0))
    }
    /// Structural checks (ids, versions, requirements, paths). Called by [`Manifest::parse`].
    pub fn validate(&self) -> Result<(), String> {
        validate_id(&self.package.id)?;
        Version::parse(&self.package.version).map_err(|e| format!("[package] version: {e}"))?;
        VersionReq::parse(&self.package.engine).map_err(|e| format!("[package] engine: {e}"))?;
        for (dep, req) in &self.dependencies {
            validate_id(dep).map_err(|e| format!("[dependencies] {e}"))?;
            if dep == &self.package.id {
                return Err(format!("[dependencies] package '{dep}' depends on itself"));
            }
            VersionReq::parse(req).map_err(|e| format!("[dependencies] {dep}: {e}"))?;
        }
        for a in &self.package.load_after {
            validate_id(a).map_err(|e| format!("[package] load_after: {e}"))?;
        }
        if let Some(r) = &self.package.readme {
            rel_path(r).map_err(|e| format!("[package] readme: {e}"))?;
        }
        for (from, to) in &self.overrides {
            AssetPath::parse(from).map_err(|e| format!("[overrides] key: {e}"))?;
            rel_path(to).map_err(|e| format!("[overrides] value for '{from}': {e}"))?;
        }
        if let Some(m) = &self.scripts.main {
            rel_path(m).map_err(|e| format!("[scripts] main: {e}"))?;
        }
        for s in self.scenes.start.iter().chain(&self.scenes.list) {
            rel_path(s).map_err(|e| format!("[scenes]: {e}"))?;
        }
        Ok(())
    }
}

/// A package found while scanning roots (before resolution).
#[derive(Clone, Debug)]
pub struct Candidate {
    /// Folder name or archive file stem (used as the id when the manifest is broken).
    pub name: String,
    /// Where it was found ("<root>/<dir>" or "<root>/<file>.gvpk").
    pub location: String,
    pub archive: bool,
    /// From the bundle store (docs/systems/bundles.md): never shadows a package from a root.
    pub bundle: bool,
    pub manifest: Result<Manifest, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageState {
    /// Mounted, part of the override stack.
    Loaded,
    /// Disabled by its manifest, config or `assets.enable_package`.
    Disabled,
    /// Could not be loaded (see `error` / `hint`).
    Failed,
    /// Another package with the same id in a later root replaces it.
    Shadowed,
}

/// Result of resolution for one candidate (exposed by `assets.packages`).
#[derive(Clone, Debug, Serialize)]
pub struct PackageStatus {
    pub id: String,
    pub name: String,
    pub version: String,
    pub location: String,
    pub archive: bool,
    /// Imported bundle or draft (bundle store), not a package from a root.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bundle: bool,
    pub state: PackageState,
    /// Position in the load order (0 = bottom of the override stack) when loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub dependencies: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub load_after: Vec<String>,
}

/// Outcome of [`resolve`]: candidate indices in load order + a status per candidate.
#[derive(Clone, Debug)]
pub struct Resolution {
    /// Indices into the candidate list, bottom of the override stack first.
    pub order: Vec<usize>,
    /// One status per candidate (same indexing as the input).
    pub statuses: Vec<PackageStatus>,
}

/// Deterministic resolution: shadowing (later root wins), enabled flags (`config` overrides the
/// manifest), engine requirement, dependencies (missing / disabled / version mismatch cascade to
/// dependents), cycles, then a topological order with ties broken by discovery order.
pub fn resolve(cands: &[Candidate], config: &BTreeMap<String, bool>, engine: &Version) -> Resolution {
    let mut st: Vec<PackageStatus> = cands
        .iter()
        .map(|c| {
            let (id, name, version, deps, after) = match &c.manifest {
                Ok(m) => (
                    m.package.id.clone(),
                    m.package.name.clone(),
                    m.package.version.clone(),
                    m.dependencies.clone(),
                    m.package.load_after.clone(),
                ),
                Err(_) => (c.name.clone(), String::new(), String::new(), BTreeMap::new(), Vec::new()),
            };
            PackageStatus {
                id,
                name,
                version,
                location: c.location.clone(),
                archive: c.archive,
                bundle: c.bundle,
                state: PackageState::Loaded,
                load_index: None,
                error: None,
                hint: None,
                dependencies: deps,
                load_after: after,
            }
        })
        .collect();
    let fail = |s: &mut PackageStatus, e: String, h: String| {
        s.state = PackageState::Failed;
        s.error = Some(e);
        s.hint = Some(h);
    };

    // 1. broken manifests, folder/archive name vs id mismatch (an archive must not be able to
    //    impersonate another package under an unrelated file name)
    for (i, c) in cands.iter().enumerate() {
        match &c.manifest {
            Err(e) => fail(&mut st[i], e.clone(), format!("fix {}/package.toml (schema: docs/systems/assets.md)", c.location)),
            Ok(m) if !c.archive && m.package.id != c.name => fail(
                &mut st[i],
                format!("folder '{}' contains package id '{}'", c.name, m.package.id),
                "rename the folder or the [package] id so they match".into(),
            ),
            Ok(m) if c.archive && m.package.id != c.name => fail(
                &mut st[i],
                format!("archive '{}.gvpk' contains package id '{}'", c.name, m.package.id),
                format!("rename the archive to '{}.gvpk' (an archive is named after the package it contains)", m.package.id),
            ),
            _ => {}
        }
    }
    // 1b. a bundle never takes the id of a package from a root (it would shadow it)
    for (i, c) in cands.iter().enumerate() {
        if !c.bundle || st[i].state == PackageState::Failed {
            continue;
        }
        if let Some(j) = cands.iter().position(|o| !o.bundle && o.manifest.as_ref().is_ok_and(|m| m.package.id == st[i].id)) {
            let e = format!("package id '{}' belongs to the package at {}; a bundle cannot replace a package", st[i].id, cands[j].location);
            fail(&mut st[i], e, "give the bundle another [package] id (bundle.remove it)".into());
        }
    }
    // 2. shadowing: the last candidate with a given id wins
    let mut last: BTreeMap<String, usize> = BTreeMap::new();
    for (i, s) in st.iter().enumerate() {
        if s.state != PackageState::Failed {
            last.insert(s.id.clone(), i);
        }
    }
    for i in 0..st.len() {
        if st[i].state == PackageState::Failed {
            continue;
        }
        let winner = last[&st[i].id];
        if winner != i {
            let parent = |l: &str| l.rsplit_once('/').map_or(String::new(), |(p, _)| p.to_string());
            let why = if parent(&st[i].location) == parent(&st[winner].location) {
                "same id in the same root; archives are scanned after folders"
            } else {
                "same id in a later root"
            };
            st[i].state = PackageState::Shadowed;
            st[i].hint = Some(format!("replaced by {} ({why})", st[winner].location));
        }
    }
    // 3. enabled flags + engine requirement
    for (i, c) in cands.iter().enumerate() {
        if st[i].state != PackageState::Loaded {
            continue;
        }
        let m = c.manifest.as_ref().expect("checked above");
        let enabled = config.get(&m.package.id).copied().unwrap_or(m.package.enabled);
        if !enabled {
            st[i].state = PackageState::Disabled;
            st[i].hint = Some(format!("assets.enable_package {{\"id\":\"{}\",\"enabled\":true}} enables it", m.package.id));
            continue;
        }
        let req = VersionReq::parse(&m.package.engine).unwrap_or_default();
        if !req.matches(engine) {
            fail(
                &mut st[i],
                format!("requires engine {} but this engine is {engine}", m.package.engine),
                "update the engine, or relax [package] engine in its package.toml".into(),
            );
        }
    }
    // 4. dependencies, to a fixpoint (failures cascade to dependents)
    let by_id = |st: &[PackageStatus], id: &str| -> Option<usize> {
        // the non-shadowed candidate with this id, if any
        st.iter()
            .position(|s| s.id == id && s.state != PackageState::Shadowed && s.state != PackageState::Failed)
            .or_else(|| st.iter().rposition(|s| s.id == id))
    };
    loop {
        let mut changed = false;
        for i in 0..st.len() {
            if st[i].state != PackageState::Loaded {
                continue;
            }
            let deps = st[i].dependencies.clone();
            for (dep, req_s) in deps {
                let req = VersionReq::parse(&req_s).unwrap_or_default();
                let problem = match by_id(&st, &dep) {
                    None => Some((
                        format!("missing dependency '{dep}' ({req_s})"),
                        format!("install package '{dep}' into a package root, or disable '{}'", st[i].id),
                    )),
                    Some(j) => match st[j].state {
                        PackageState::Disabled => Some((
                            format!("dependency '{dep}' is disabled"),
                            format!("assets.enable_package {{\"id\":\"{dep}\",\"enabled\":true}}"),
                        )),
                        PackageState::Failed => Some((
                            format!("dependency '{dep}' failed to load: {}", st[j].error.clone().unwrap_or_default()),
                            format!("fix '{dep}' first (assets.packages shows why it failed)"),
                        )),
                        _ => {
                            let v = Version::parse(&st[j].version).unwrap_or(Version::new(0, 0, 0));
                            (!req.matches(&v)).then(|| {
                                (
                                    format!("dependency '{dep}' {req_s} required, but version {v} is installed"),
                                    format!("install a matching '{dep}', or relax [dependencies] {dep} in '{}'", st[i].id),
                                )
                            })
                        }
                    },
                };
                if let Some((e, h)) = problem {
                    fail(&mut st[i], e, h);
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    // 5. topological order (Kahn), ties by discovery index
    let active: Vec<usize> = (0..st.len()).filter(|&i| st[i].state == PackageState::Loaded).collect();
    let idx_of: BTreeMap<&str, usize> = active.iter().map(|&i| (st[i].id.as_str(), i)).collect();
    // preds[i] = packages that must load before i
    let mut preds: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for &i in &active {
        let mut p = BTreeSet::new();
        for d in st[i].dependencies.keys().chain(st[i].load_after.iter()) {
            if let Some(&j) = idx_of.get(d.as_str()) {
                p.insert(j);
            }
        }
        preds.insert(i, p);
    }
    let mut order = Vec::new();
    let mut done: BTreeSet<usize> = BTreeSet::new();
    loop {
        let next = active.iter().copied().find(|i| !done.contains(i) && preds[i].iter().all(|p| done.contains(p)));
        match next {
            Some(i) => {
                done.insert(i);
                order.push(i);
            }
            None => break,
        }
    }
    let left: Vec<usize> = active.iter().copied().filter(|i| !done.contains(i)).collect();
    if !left.is_empty() {
        // Find one concrete cycle for the message: walk predecessors inside `left`.
        let mut path = vec![left[0]];
        let cycle = loop {
            let cur = *path.last().unwrap();
            let p = preds[&cur].iter().copied().find(|p| left.contains(p)).unwrap_or(cur);
            if let Some(pos) = path.iter().position(|&x| x == p) {
                break path[pos..].to_vec();
            }
            path.push(p);
        };
        let mut names: Vec<&str> = cycle.iter().rev().map(|&i| st[i].id.as_str()).collect();
        names.push(names[0]);
        let msg = names.join(" -> ");
        let members: BTreeSet<usize> = cycle.iter().copied().collect();
        for &i in &left {
            let (e, h) = if members.contains(&i) {
                (format!("dependency cycle: {msg}"), "remove one edge of the cycle ([dependencies] or load_after)".to_string())
            } else {
                (format!("depends on a package in a dependency cycle ({msg})"), "break the cycle first".to_string())
            };
            fail(&mut st[i], e, h);
        }
    }
    for (k, &i) in order.iter().enumerate() {
        st[i].load_index = Some(k);
    }
    Resolution { order, statuses: st }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, version: &str, deps: &[(&str, &str)], extra: &str) -> Candidate {
        let mut t = format!("[package]\nid = \"{id}\"\nversion = \"{version}\"\n{extra}\n[dependencies]\n");
        for (d, r) in deps {
            t.push_str(&format!("{d} = \"{r}\"\n"));
        }
        Candidate { name: id.into(), location: format!("root/{id}"), archive: false, bundle: false, manifest: Manifest::parse(&t) }
    }
    fn ids(r: &Resolution, c: &[Candidate]) -> Vec<String> {
        r.order.iter().map(|&i| c[i].manifest.as_ref().unwrap().package.id.clone()).collect()
    }
    fn eng() -> Version {
        Version::new(0, 1, 0)
    }

    #[test]
    fn order_is_topological_and_stable() {
        let c = vec![
            cand("zeta", "1.0.0", &[("core", ">=0.1")], ""),
            cand("alpha", "1.0.0", &[("core", ">=0.1"), ("zeta", "^1")], ""),
            cand("core", "0.1.0", &[], ""),
            cand("beta", "1.0.0", &[], "load_after = [\"alpha\", \"not_installed\"]"),
        ];
        let r = resolve(&c, &BTreeMap::new(), &eng());
        assert_eq!(ids(&r, &c), ["core", "zeta", "alpha", "beta"]);
        assert!(r.statuses.iter().all(|s| s.state == PackageState::Loaded));
        assert_eq!(r.statuses[2].load_index, Some(0));
    }

    #[test]
    fn missing_disabled_mismatch_cascade() {
        let c = vec![
            cand("core", "0.1.0", &[], ""),
            cand("a", "1.0.0", &[("ghost", "*")], ""),
            cand("b", "1.0.0", &[("a", "*")], ""),
            cand("c", "1.0.0", &[("core", ">=0.2")], ""),
            cand("d", "1.0.0", &[("off", "*")], ""),
            cand("off", "1.0.0", &[], "enabled = false"),
        ];
        let r = resolve(&c, &BTreeMap::new(), &eng());
        let s = &r.statuses;
        assert_eq!(s[1].state, PackageState::Failed);
        assert!(s[1].error.as_ref().unwrap().contains("missing dependency 'ghost'"));
        assert!(s[2].error.as_ref().unwrap().contains("dependency 'a' failed"), "{:?}", s[2]);
        assert!(s[3].error.as_ref().unwrap().contains("0.1.0 is installed"), "{:?}", s[3]);
        assert!(s[4].error.as_ref().unwrap().contains("'off' is disabled"));
        assert!(s[4].hint.as_ref().unwrap().contains("assets.enable_package"));
        assert_eq!(s[5].state, PackageState::Disabled);
        assert_eq!(ids(&r, &c), ["core"]);

        // config can enable it
        let cfg = BTreeMap::from([("off".to_string(), true)]);
        let r = resolve(&c, &cfg, &eng());
        assert_eq!(r.statuses[4].state, PackageState::Loaded);
        assert_eq!(ids(&r, &c), ["core", "off", "d"], "deps first, then discovery order");
    }

    #[test]
    fn cycles_and_engine_and_shadowing() {
        let c = vec![
            cand("a", "1.0.0", &[("b", "*")], ""),
            cand("b", "1.0.0", &[("a", "*")], ""),
            cand("c", "1.0.0", &[("a", "*")], ""),
            cand("future", "1.0.0", &[], "engine = \">=9\""),
            cand("dup", "1.0.0", &[], ""),
            cand("dup", "2.0.0", &[], ""),
        ];
        let r = resolve(&c, &BTreeMap::new(), &eng());
        let s = &r.statuses;
        assert!(s[0].error.as_ref().unwrap().starts_with("dependency cycle: "), "{:?}", s[0]);
        assert!(s[0].error.as_ref().unwrap().contains("a -> b -> a") || s[0].error.as_ref().unwrap().contains("b -> a -> b"));
        assert!(s[2].error.as_ref().unwrap().contains("dependency 'a' failed") || s[2].error.as_ref().unwrap().contains("cycle"));
        assert!(s[3].error.as_ref().unwrap().contains("requires engine >=9"));
        assert_eq!(s[4].state, PackageState::Shadowed);
        assert_eq!(s[5].state, PackageState::Loaded);
        assert_eq!(ids(&r, &c), ["dup"]);
        assert_eq!(c[r.order[0]].manifest.as_ref().unwrap().package.version, "2.0.0");
    }

    #[test]
    fn bundles_never_shadow_root_packages() {
        let mut b = cand("core", "9.0.0", &[], "");
        b.bundle = true;
        b.location = "bundle://core".into();
        let mut ok = cand("gadget", "1.0.0", &[("core", ">=0.1")], "");
        ok.bundle = true;
        let c = vec![cand("core", "0.1.0", &[], ""), b, ok];
        let r = resolve(&c, &BTreeMap::new(), &eng());
        assert_eq!(r.statuses[0].state, PackageState::Loaded);
        assert_eq!(r.statuses[1].state, PackageState::Failed);
        assert!(r.statuses[1].error.as_ref().unwrap().contains("cannot replace a package"), "{:?}", r.statuses[1]);
        assert_eq!(ids(&r, &c), ["core", "gadget"]);
        assert_eq!(c[r.order[0]].manifest.as_ref().unwrap().package.version, "0.1.0");
    }

    #[test]
    fn manifest_errors_are_actionable() {
        let e = Manifest::parse("[package]\nid = \"Bad-Id\"\nversion = \"1.0.0\"").unwrap_err();
        assert!(e.contains("[a-z][a-z0-9_]*"), "{e}");
        let e = Manifest::parse("[package]\nid = \"x\"\nversion = \"1.0.0\"\n[dependancies]\n").unwrap_err();
        assert!(e.contains("dependancies"), "{e}");
        let e = Manifest::parse("[package]\nid = \"x\"\nversion = \"one\"").unwrap_err();
        assert!(e.contains("version"), "{e}");
        let e = Manifest::parse("[package]\nid = \"x\"\nversion = \"1.0.0\"\n[overrides]\n\"core:/a\" = \"../b\"").unwrap_err();
        assert!(e.contains("overrides"), "{e}");
    }
}
