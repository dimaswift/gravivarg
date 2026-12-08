//! Virtual file system: mounted packages in load order + the override stack.
//!
//! Resolution of a requested [`AssetPath`]:
//! 1. **Explicit overrides** (`[overrides]` in package.toml): the requested path string
//!    (`"core:/x"` or `"/x"`) is redirected to a file of the overriding package. Later packages
//!    win; chains are followed (max 8 hops).
//! 2. `"/x"` (no package): the **topmost** (last loaded) package that has `/x` provides it.
//! 3. `"pkg:/x"`: that package must be loaded and contain `/x`.
//!
//! Bundles (imported or draft, [`MountSource::Bundle`]) are **namespaced**: they serve only
//! `"<id>:/x"`, never stack paths, never appear in stack listings, and their `[overrides]` are
//! ignored (docs/systems/bundles.md).
//!
//! Mounting is a pure function over a [`MountCache`] of listings and reads ([`scan`]), so the
//! same code mounts synchronously (native: fill the cache with blocking reads) and
//! asynchronously (web: request what [`scan`] reports missing, re-run when it arrives).
use crate::{
    AssetPath,
    gvpk::{GvpkEntry, GvpkHeader, GvpkIndex, HEADER_LEN, unpack},
    io::{FileStamp, RootListing},
    package::{Candidate, Manifest, PackageState, PackageStatus, Resolution, rel_path, resolve},
    version::Version,
};
use serde::Serialize;
use std::collections::BTreeMap;

/// One file of a mounted package.
#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub size: u64,
    /// Loose files only (hot reload).
    pub stamp: Option<FileStamp>,
    /// Archive entries only.
    pub pak: Option<GvpkEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MountSource {
    /// Loose folder `<root>/<id>`.
    Dir { path: String },
    /// `<root>/<file>.gvpk`.
    Archive { path: String },
    /// The asset cache's bundle store: an imported bundle (`draft: false`, its archive bytes in
    /// memory) or a draft an agent is writing. Location `bundle://<id>`.
    Bundle { id: String, draft: bool },
}

/// A loaded package.
#[derive(Clone, Debug)]
pub struct Mount {
    pub id: String,
    pub manifest: Manifest,
    pub source: MountSource,
    /// `"/rel/path"` -> entry.
    pub files: BTreeMap<String, FileEntry>,
}

/// Where and how to read one file: `(location, range, expected FNV-1a hash, inflate to)`.
pub type FileLocation = (String, Option<(u64, u64)>, Option<u64>, Option<u64>);

impl Mount {
    /// Where to read `rel` (`"/scenes/a.json"`): location, byte range, the hash the read bytes
    /// must have, and `Some(raw_len)` when they are a DEFLATE stream (GVPK v2 entries).
    pub fn location(&self, rel: &str, f: &FileEntry) -> FileLocation {
        match (&self.source, &f.pak) {
            (MountSource::Archive { path }, Some(e)) => (path.clone(), Some((e.offset, e.len)), Some(e.hash), e.inflate()),
            (MountSource::Bundle { id, draft: false }, Some(e)) => {
                (format!("{}{id}", crate::bundle::STORE_SCHEME), Some((e.offset, e.len)), Some(e.hash), e.inflate())
            }
            // A draft's files are separate buffers: `bundle://<id>/<rel>`, the whole buffer.
            (MountSource::Bundle { id, draft: true }, Some(e)) => {
                (format!("{}{id}{rel}", crate::bundle::STORE_SCHEME), Some((0, e.len)), Some(e.hash), None)
            }
            (MountSource::Bundle { id, .. }, None) => (format!("{}{id}{rel}", crate::bundle::STORE_SCHEME), None, None, None),
            (MountSource::Dir { path }, _) | (MountSource::Archive { path }, None) => (format!("{path}{rel}"), None, None, None),
        }
    }
    pub fn is_dir(&self) -> bool {
        matches!(self.source, MountSource::Dir { .. })
    }
    /// From the bundle store (namespaced: never serves stack paths).
    pub fn is_bundle(&self) -> bool {
        matches!(self.source, MountSource::Bundle { .. })
    }
    pub fn version(&self) -> &str {
        &self.manifest.package.version
    }
}

/// An explicit `[overrides]` rule.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OverrideRule {
    /// Requested path string the rule applies to.
    pub from: String,
    /// Package-qualified target.
    pub to: String,
    /// Package that declared it.
    pub by: String,
}

/// A resolved asset location.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    /// Package-qualified path of the file actually read.
    pub canonical: AssetPath,
    /// Index into [`Vfs::mounts`].
    pub mount: usize,
    pub location: String,
    pub range: Option<(u64, u64)>,
    pub hash: Option<u64>,
    /// `Some(raw_len)`: the bytes read are a DEFLATE stream (compressed archive entry).
    pub inflate: Option<u64>,
    pub size: u64,
    pub stamp: Option<FileStamp>,
    /// Override hops applied, e.g. `["core:/a -> mod:/b (override by mod)"]`.
    pub via: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolveError {
    pub message: String,
    pub hint: String,
    pub similar: Vec<String>,
}

/// A file visible through the VFS (`assets.list`).
#[derive(Clone, Debug, Serialize)]
pub struct VfsFile {
    /// Stack path (`"/scenes/a.scene.json"`).
    pub path: String,
    /// Package that serves it: the topmost provider, or the target of an explicit override
    /// (the same answer as `resolve` / `assets.info`).
    pub package: String,
    pub size: u64,
    /// Other packages that also have this path and are not served (lower in the stack, or the
    /// topmost one when an explicit override redirects the path).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shadows: Vec<String>,
    /// Package-qualified file actually served when an explicit `[overrides]` rule applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirected_to: Option<String>,
}

/// Mounted packages + override rules. Replaced wholesale on (re)mount.
#[derive(Clone, Debug, Default)]
pub struct Vfs {
    pub roots: Vec<String>,
    /// Load order: index 0 = bottom of the override stack.
    pub mounts: Vec<Mount>,
    /// One per discovered package (loaded, disabled, failed, shadowed).
    pub statuses: Vec<PackageStatus>,
    /// Problems with roots themselves (missing directory, bad index.json).
    pub root_errors: Vec<String>,
    /// Non-fatal manifest problems (override targets that don't exist, ...).
    pub warnings: Vec<String>,
    pub overrides: BTreeMap<String, OverrideRule>,
}

impl Vfs {
    pub fn mount_index(&self, id: &str) -> Option<usize> {
        self.mounts.iter().position(|m| m.id == id)
    }
    pub fn mount(&self, id: &str) -> Option<&Mount> {
        self.mounts.iter().find(|m| m.id == id)
    }

    /// Resolve a requested path (see module docs).
    pub fn resolve(&self, p: &AssetPath) -> Result<Resolved, ResolveError> {
        let mut cur = p.clone();
        let mut via = Vec::new();
        for _ in 0..8 {
            let mut rule = self.overrides.get(&cur.to_string());
            if cur.package.is_empty() {
                let top = self.mounts.iter().rposition(|m| !m.is_bundle() && m.files.contains_key(&cur.path));
                // Load order wins for bare "/x" rules too: a rule declared by a package below
                // the topmost provider of "/x" does not beat that package's own file.
                if let (Some(r), Some(t)) = (rule, top)
                    && self.mount_index(&r.by).is_some_and(|by| by < t)
                {
                    rule = None;
                }
                // An override of "pkg:/x" also applies to "/x" when pkg is its topmost provider.
                if rule.is_none()
                    && let Some(t) = top
                {
                    rule = self.overrides.get(&format!("{}:{}", self.mounts[t].id, cur.path));
                }
            }
            match rule {
                Some(rule) if !via.iter().any(|v: &String| v.starts_with(&format!("{} ->", rule.to))) => {
                    via.push(format!("{} -> {} (override by {})", cur, rule.to, rule.by));
                    cur = AssetPath::parse(&rule.to).map_err(|e| ResolveError { message: e, hint: String::new(), similar: vec![] })?;
                }
                _ => break,
            }
        }
        if cur.package.is_empty() {
            for (mi, m) in self.mounts.iter().enumerate().rev() {
                if m.is_bundle() {
                    continue;
                }
                if let Some(f) = m.files.get(&cur.path) {
                    return Ok(self.make(mi, &cur.path, f, via));
                }
            }
            let all: Vec<&str> = self.mounts.iter().filter(|m| !m.is_bundle()).flat_map(|m| m.files.keys().map(String::as_str)).collect();
            let in_bundles: Vec<String> = self
                .mounts
                .iter()
                .filter(|m| m.is_bundle() && m.files.contains_key(&cur.path))
                .map(|m| format!("{}:{}", m.id, cur.path))
                .collect();
            let mut similar = gv_core::registry::similar(&cur.path, all.into_iter());
            let hint = if in_bundles.is_empty() {
                "assets.list {\"prefix\": \"/<dir>/\"} shows available files; check spelling and that the package is enabled".to_string()
            } else {
                format!("bundles are namespaced: name the bundle, e.g. '{}'", in_bundles[0])
            };
            similar.splice(0..0, in_bundles);
            return Err(ResolveError { message: format!("no loaded package provides '{}'", cur.path), hint, similar });
        }
        let Some(mi) = self.mount_index(&cur.package) else {
            let st = self.statuses.iter().rev().find(|s| s.id == cur.package);
            let (message, hint) = match st {
                Some(s) if s.state == PackageState::Disabled => {
                    (format!("package '{}' is disabled", s.id), format!("assets.enable_package {{\"id\":\"{}\",\"enabled\":true}}", s.id))
                }
                Some(s) => (
                    format!("package '{}' failed to load: {}", s.id, s.error.clone().unwrap_or_default()),
                    s.hint.clone().unwrap_or_else(|| "assets.packages shows why".into()),
                ),
                None => (format!("unknown package '{}'", cur.package), "assets.packages lists packages".into()),
            };
            return Err(ResolveError {
                message,
                hint,
                similar: gv_core::registry::similar(&cur.package, self.mounts.iter().map(|m| m.id.as_str())),
            });
        };
        let m = &self.mounts[mi];
        match m.files.get(&cur.path) {
            Some(f) => Ok(self.make(mi, &cur.path, f, via)),
            None => Err(ResolveError {
                message: format!("'{cur}' not found in package '{}'", m.id),
                hint: format!("assets.list {{\"prefix\": \"{}:/\"}} lists its files", m.id),
                similar: gv_core::registry::similar(&cur.path, m.files.keys().map(String::as_str))
                    .into_iter()
                    .map(|s| format!("{}:{s}", m.id))
                    .collect(),
            }),
        }
    }

    fn make(&self, mi: usize, rel: &str, f: &FileEntry, via: Vec<String>) -> Resolved {
        let m = &self.mounts[mi];
        let (location, range, hash, inflate) = m.location(rel, f);
        Resolved {
            canonical: AssetPath { package: m.id.clone(), path: rel.to_string() },
            mount: mi,
            location,
            range,
            hash,
            inflate,
            size: f.size,
            stamp: f.stamp,
            via,
        }
    }

    /// Packages that serve stack path `rel`, bottom first (bundles never do).
    pub fn providers(&self, rel: &str) -> Vec<String> {
        self.mounts.iter().filter(|m| !m.is_bundle() && m.files.contains_key(rel)).map(|m| m.id.clone()).collect()
    }

    /// Files visible through the stack whose path starts with `prefix`. A `pkg:/x` prefix lists
    /// only that package's files (including shadowed ones). Bundles are listed only that way.
    pub fn list(&self, prefix: &str) -> Vec<VfsFile> {
        if let Some((pkg, rest)) = prefix.split_once(":/") {
            let want = format!("/{rest}");
            return self
                .mount(pkg)
                .map(|m| {
                    m.files
                        .iter()
                        .filter(|(p, _)| p.starts_with(&want))
                        .map(|(p, f)| {
                            let mut v = VfsFile {
                                path: format!("{pkg}:{p}"),
                                package: pkg.to_string(),
                                size: f.size,
                                shadows: vec![],
                                redirected_to: None,
                            };
                            self.apply_overrides(&mut v);
                            v
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        let mut out: BTreeMap<&str, VfsFile> = BTreeMap::new();
        for m in self.mounts.iter().filter(|m| !m.is_bundle()) {
            for (p, f) in m.files.range(prefix.to_string()..) {
                if !p.starts_with(prefix) {
                    break;
                }
                match out.get_mut(p.as_str()) {
                    Some(v) => {
                        let old = std::mem::replace(&mut v.package, m.id.clone());
                        v.shadows.push(old);
                        v.size = f.size;
                    }
                    None => {
                        out.insert(
                            p,
                            VfsFile { path: p.clone(), package: m.id.clone(), size: f.size, shadows: vec![], redirected_to: None },
                        );
                    }
                }
            }
        }
        let mut files: Vec<VfsFile> = out.into_values().collect();
        for v in &mut files {
            self.apply_overrides(v);
        }
        files
    }

    /// Report what `resolve` serves for a listed path when an explicit override redirects it.
    fn apply_overrides(&self, v: &mut VfsFile) {
        let Ok(p) = AssetPath::parse(&v.path) else { return };
        let Ok(r) = self.resolve(&p) else { return };
        if r.via.is_empty() {
            return;
        }
        if v.package != r.canonical.package && !v.shadows.contains(&v.package) {
            v.shadows.push(std::mem::take(&mut v.package));
        }
        v.package = r.canonical.package.clone();
        v.size = r.size;
        v.redirected_to = Some(r.canonical.to_string());
    }

    /// `(id, version)` of loaded packages in load order (save headers, `engine.info`).
    pub fn package_versions(&self) -> Vec<(String, String)> {
        self.mounts.iter().map(|m| (m.id.clone(), m.version().to_string())).collect()
    }
}

// ------------------------------------------------------------------------------------------ mounting

/// Key of one read needed while mounting.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReadKey {
    pub location: String,
    pub range: Option<(u64, u64)>,
}

/// Something [`scan`] needs before it can finish.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    /// The listing of a package root.
    List(String),
    Read(ReadKey),
}

/// Data gathered for mounting.
#[derive(Clone, Debug, Default)]
pub struct MountCache {
    pub lists: BTreeMap<String, Result<RootListing, String>>,
    pub reads: BTreeMap<ReadKey, Result<Vec<u8>, String>>,
}

/// A discovered package with its file table.
#[derive(Clone, Debug)]
pub struct Scanned {
    pub cand: Candidate,
    pub source: MountSource,
    pub files: BTreeMap<String, FileEntry>,
}

fn join(root: &str, name: &str) -> String {
    if root.is_empty() { name.to_string() } else { format!("{}/{name}", root.trim_end_matches('/')) }
}

/// Discover packages under `roots` using `cache`. Returns `None` (and fills `needs`) until all
/// listings/reads are available. Root-level problems go to `root_errors`.
pub fn scan(roots: &[String], cache: &MountCache, needs: &mut Vec<Need>, root_errors: &mut Vec<String>) -> Option<Vec<Scanned>> {
    let mut out = Vec::new();
    let mut complete = true;
    let read = |key: ReadKey, needs: &mut Vec<Need>| -> Option<Result<Vec<u8>, String>> {
        match cache.reads.get(&key) {
            Some(r) => Some(r.clone()),
            None => {
                needs.push(Need::Read(key));
                None
            }
        }
    };
    for root in roots {
        let listing = match cache.lists.get(root) {
            Some(Ok(l)) => l,
            Some(Err(e)) => {
                root_errors.push(e.clone());
                continue;
            }
            None => {
                needs.push(Need::List(root.clone()));
                complete = false;
                continue;
            }
        };
        for d in &listing.packages {
            let dir = join(root, &d.dir);
            let key = ReadKey { location: format!("{dir}/package.toml"), range: None };
            let Some(text) = read(key, needs) else {
                complete = false;
                continue;
            };
            let manifest = text
                .and_then(|b| String::from_utf8(b).map_err(|_| "package.toml is not UTF-8".to_string()))
                .and_then(|t| Manifest::parse(&t));
            let mut files = BTreeMap::new();
            for f in &d.files {
                if let Ok(rel) = rel_path(&f.path) {
                    files.insert(rel, FileEntry { size: f.size, stamp: f.stamp, pak: None });
                }
            }
            out.push(Scanned {
                cand: Candidate { name: d.dir.clone(), location: dir.clone(), archive: false, bundle: false, manifest },
                source: MountSource::Dir { path: dir },
                files,
            });
        }
        for a in &listing.archives {
            let path = join(root, a);
            let name = a.trim_end_matches(".gvpk").rsplit('/').next().unwrap_or(a).to_string();
            let fail = |e: String| Scanned {
                cand: Candidate { name: name.clone(), location: path.clone(), archive: true, bundle: false, manifest: Err(e) },
                source: MountSource::Archive { path: path.clone() },
                files: BTreeMap::new(),
            };
            let Some(hb) = read(ReadKey { location: path.clone(), range: Some((0, HEADER_LEN)) }, needs) else {
                complete = false;
                continue;
            };
            let header = match hb.and_then(|b| GvpkHeader::parse(&b)) {
                Ok(h) => h,
                Err(e) => {
                    out.push(fail(e));
                    continue;
                }
            };
            let Some(ib) = read(ReadKey { location: path.clone(), range: Some((header.index_offset, header.index_len)) }, needs) else {
                complete = false;
                continue;
            };
            let index = match ib.and_then(|b| GvpkIndex::parse(&header, &b)) {
                Ok(i) => i,
                Err(e) => {
                    out.push(fail(e));
                    continue;
                }
            };
            let Some(me) = index.entries.get("/package.toml").copied() else {
                out.push(fail("archive has no package.toml".into()));
                continue;
            };
            let Some(mb) = read(ReadKey { location: path.clone(), range: Some((me.offset, me.len)) }, needs) else {
                complete = false;
                continue;
            };
            let manifest = mb
                .and_then(|b| unpack(b, Some(me.hash), me.inflate()).map_err(|e| format!("package.toml: {e}")))
                .and_then(|b| String::from_utf8(b).map_err(|_| "package.toml is not UTF-8".to_string()))
                .and_then(|t| Manifest::parse(&t));
            let files = index.entries.iter().map(|(p, e)| (p.clone(), FileEntry { size: e.raw_len, stamp: None, pak: Some(*e) })).collect();
            out.push(Scanned {
                cand: Candidate { name, location: path.clone(), archive: true, bundle: false, manifest },
                source: MountSource::Archive { path },
                files,
            });
        }
    }
    complete.then_some(out).filter(|_| needs.is_empty())
}

/// Resolve scanned packages into a [`Vfs`] (load order, statuses, override rules).
pub fn build(roots: &[String], scanned: Vec<Scanned>, config: &BTreeMap<String, bool>, engine: &Version, root_errors: Vec<String>) -> Vfs {
    let cands: Vec<Candidate> = scanned.iter().map(|s| s.cand.clone()).collect();
    let Resolution { order, mut statuses } = resolve(&cands, config, engine);
    let mut scanned: Vec<Option<Scanned>> = scanned.into_iter().map(Some).collect();
    let mut mounts = Vec::new();
    for i in order {
        let s = scanned[i].take().expect("each candidate once");
        let manifest = s.cand.manifest.expect("loaded packages have manifests");
        mounts.push(Mount { id: manifest.package.id.clone(), manifest, source: s.source, files: s.files });
    }
    let mut overrides = BTreeMap::new();
    let mut warnings = Vec::new();
    for m in &mounts {
        if m.is_bundle() && !m.manifest.overrides.is_empty() {
            warnings.push(format!("bundle '{}': [overrides] ignored (bundles cannot redirect other packages' files)", m.id));
            continue;
        }
        for (from, to) in &m.manifest.overrides {
            let (Ok(from_p), Ok(rel)) = (AssetPath::parse(from), rel_path(to)) else { continue };
            if !m.files.contains_key(&rel) {
                warnings.push(format!("package '{}': override target '{}' does not exist in the package; rule ignored", m.id, rel));
                continue;
            }
            let rule = OverrideRule { from: from_p.to_string(), to: format!("{}:{rel}", m.id), by: m.id.clone() };
            overrides.insert(from_p.to_string(), rule);
        }
    }
    for w in &warnings {
        log::warn!(target: "assets", "{w}");
    }
    for s in &mut statuses {
        if s.state == PackageState::Failed {
            log::warn!(target: "assets", "package '{}' ({}) not loaded: {}", s.id, s.location, s.error.as_deref().unwrap_or("?"));
        } else if s.state == PackageState::Shadowed {
            log::warn!(target: "assets", "package '{}' at {} is shadowed: {}", s.id, s.location, s.hint.as_deref().unwrap_or(""));
        }
    }
    for e in &root_errors {
        log::warn!(target: "assets", "{e}");
    }
    Vfs { roots: roots.to_vec(), mounts, statuses, root_errors, warnings, overrides }
}
