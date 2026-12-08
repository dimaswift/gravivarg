//! The bundle store inside [`Assets`]: imported bundles (archive bytes in memory) and drafts
//! (files an agent is writing), mounted like packages under the bundle rules.
use super::{
    BundleError, BundleFile, BundleLimits, FileKind, STORE_SCHEME, Verified, check_content, check_manifest, check_path, sha256_hex, verify,
};
use crate::{
    Assets,
    gvpk::{GvpkArchive, GvpkEntry, unpack},
    io::IoError,
    package::{Candidate, Manifest, PackageState, rel_path},
    version::{Version, VersionReq},
    vfs::{FileEntry, MountSource, Scanned},
};
use gv_core::snapshot::fnv1a;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

/// An imported bundle: its verified archive, kept compressed in memory.
#[derive(Clone, Debug)]
pub struct Installed {
    pub archive: GvpkArchive,
    pub manifest: Manifest,
    pub sha256: String,
    /// Where it came from: a file path, a URL, `"base64"`.
    pub source: String,
    pub files: Vec<BundleFile>,
    pub file_bytes: u64,
    pub raw_bytes: u64,
}

/// A bundle being written (`bundle.new`, `bundle.write`, `scene.save`): files in memory.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    /// `"/rel/path"` -> bytes.
    pub files: BTreeMap<String, Arc<[u8]>>,
}

#[derive(Clone, Debug)]
pub enum StoredBundle {
    Installed(Box<Installed>),
    Draft(Draft),
}

impl StoredBundle {
    pub fn is_draft(&self) -> bool {
        matches!(self, StoredBundle::Draft(_))
    }
    /// The manifest, if it parses (a draft's package.toml may be broken).
    pub fn manifest(&self) -> Result<Manifest, String> {
        match self {
            StoredBundle::Installed(i) => Ok(i.manifest.clone()),
            StoredBundle::Draft(d) => d
                .files
                .get("/package.toml")
                .ok_or_else(|| "the draft has no package.toml".to_string())
                .and_then(|b| std::str::from_utf8(b).map_err(|_| "package.toml is not UTF-8".to_string()))
                .and_then(Manifest::parse),
        }
    }
}

/// How to import.
#[derive(Clone, Debug, Default)]
pub struct ImportOptions {
    /// Expected SHA-256 of the file (hex).
    pub sha256: Option<String>,
    /// Replace a draft, the same version with other content, or a newer version (downgrade).
    pub replace: bool,
    /// For reports: file path, URL or "base64".
    pub source: String,
}

/// What an import did.
#[derive(Clone, Debug, Serialize)]
pub struct ImportReport {
    pub id: String,
    pub version: String,
    pub sha256: String,
    /// `installed` | `upgraded` | `replaced` | `unchanged`.
    pub status: &'static str,
    pub bytes: u64,
    pub raw_bytes: u64,
    pub entries: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Value>,
    /// `"<id>:/scripts/main.lua"` when the bundle has a mod main script.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_script: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readme: Option<String>,
    /// Other packages (bundles or root packages) that no longer load after this import (only
    /// with `replace`); `bundle.import` unloads their mods.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub broke: Vec<String>,
}

/// `bundle.list` / `bundle.info` row.
#[derive(Clone, Debug, Serialize)]
pub struct BundleInfo {
    pub id: String,
    pub draft: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub state: Option<PackageState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub files: usize,
    pub bytes: u64,
}

/// Bundles and drafts by id, downloads, limits, recent failures.
#[derive(Default)]
pub struct BundleStore {
    pub bundles: BTreeMap<String, StoredBundle>,
    pub limits: BundleLimits,
    pub(crate) downloads: super::net::Downloads,
    /// The last 16 failed imports/downloads (`bundle.list`).
    pub failures: VecDeque<Value>,
    pub failures_total: u64,
    /// Results of downloads started without a reply token (`--bundle=<url>`), by download id,
    /// until [`Assets::take_download_outcome`] collects them.
    pub(crate) outcomes: BTreeMap<u64, Result<Value, gv_core::ApiError>>,
}

impl BundleStore {
    pub(crate) fn note_failure(&mut self, what: &str, e: &BundleError) {
        let mut v = json!({"what": what, "check": e.check, "error": e.message, "hint": e.hint});
        if !e.data.is_empty() {
            v["data"] = Value::Object(e.data.clone());
        }
        self.failures.push_back(v);
        while self.failures.len() > 16 {
            self.failures.pop_front();
        }
        self.failures_total += 1;
    }

    /// The store as mount candidates (after every root, by id).
    pub(crate) fn scanned(&self) -> Vec<Scanned> {
        self.bundles
            .iter()
            .map(|(id, b)| {
                let source = MountSource::Bundle { id: id.clone(), draft: b.is_draft() };
                let location = format!("{STORE_SCHEME}{id}");
                let files: BTreeMap<String, FileEntry> = match b {
                    StoredBundle::Installed(i) => i
                        .archive
                        .index
                        .entries
                        .iter()
                        .map(|(p, e)| (p.clone(), FileEntry { size: e.raw_len, stamp: None, pak: Some(*e) }))
                        .collect(),
                    StoredBundle::Draft(d) => d
                        .files
                        .iter()
                        .map(|(p, bytes)| {
                            let len = bytes.len() as u64;
                            let e = GvpkEntry { offset: 0, len, raw_len: len, hash: fnv1a(bytes), flags: 0 };
                            (p.clone(), FileEntry { size: len, stamp: None, pak: Some(e) })
                        })
                        .collect(),
                };
                let manifest = b.manifest().map_err(|e| format!("{e} (bundle.write {{\"path\": \"{id}:/package.toml\", ...}} fixes it)"));
                Scanned { cand: Candidate { name: id.clone(), location, archive: true, bundle: true, manifest }, source, files }
            })
            .collect()
    }

    /// Serve a read of a `bundle://` location: `bundle://<id>` + range (an installed archive)
    /// or `bundle://<id>/<rel>` (a draft file). `None` when `location` is not in the store.
    pub(crate) fn read(&self, location: &str, range: Option<(u64, u64)>) -> Option<Result<Vec<u8>, IoError>> {
        let rest = location.strip_prefix(STORE_SCHEME)?;
        let (id, rel) = match rest.find('/') {
            Some(i) => (&rest[..i], Some(&rest[i..])),
            None => (rest, None),
        };
        let missing = || IoError::NotFound(location.to_string());
        let bytes: &[u8] = match (self.bundles.get(id), rel) {
            (Some(StoredBundle::Installed(i)), None) => i.archive.bytes(),
            (Some(StoredBundle::Draft(d)), Some(rel)) => match d.files.get(rel) {
                Some(b) => b,
                None => return Some(Err(missing())),
            },
            _ => return Some(Err(missing())),
        };
        Some(match range {
            None => Ok(bytes.to_vec()),
            Some((o, l)) => match o.checked_add(l).filter(|&end| end <= bytes.len() as u64) {
                Some(end) => Ok(bytes[o as usize..end as usize].to_vec()),
                None => Err(IoError::Other(format!("{location}: range {o}+{l} is outside the {}-byte bundle", bytes.len()))),
            },
        })
    }
}

/// Is this location served from the bundle store?
pub fn is_store_location(location: &str) -> bool {
    location.starts_with(STORE_SCHEME)
}

impl Assets {
    pub fn bundle_store(&self) -> &BundleStore {
        &self.store
    }
    pub fn bundle_limits_mut(&mut self) -> &mut BundleLimits {
        &mut self.store.limits
    }
    /// The result of a download started without a reply token (`bundle::api::import_at_boot`
    /// with a URL): `None` while it is in flight or not installed yet (installs happen in
    /// `gv_assets::pump`), then once `Ok(import reply)` or `Err(why)`.
    pub fn take_download_outcome(&mut self, id: u64) -> Option<Result<Value, gv_core::ApiError>> {
        self.store.outcomes.remove(&id)
    }

    /// Bytes of a store location, hash-checked and inflated.
    pub(crate) fn store_read(
        &self,
        location: &str,
        range: Option<(u64, u64)>,
        hash: Option<u64>,
        inflate: Option<u64>,
    ) -> Option<Result<Vec<u8>, IoError>> {
        let r = self.store.read(location, range)?;
        Some(r.and_then(|b| unpack(b, hash, inflate).map_err(|e| IoError::Other(format!("{location}: {e}")))))
    }

    fn not_mounting(&self) -> Result<(), BundleError> {
        if self.is_mounted() {
            Ok(())
        } else {
            Err(BundleError::new("busy", "packages are still mounting", "engine.wait_ready, then try again"))
        }
    }

    /// A package from a root (not the store) with this id, if any: bundles never replace one.
    fn root_package(&self, id: &str) -> Option<String> {
        self.vfs.statuses.iter().find(|s| s.id == id && !s.location.starts_with(STORE_SCHEME)).map(|s| s.location.clone())
    }

    fn package_conflict(&self, id: &str) -> Result<(), BundleError> {
        match self.root_package(id) {
            Some(loc) => Err(BundleError::new(
                "conflict",
                format!("package id '{id}' belongs to the package at {loc}; a bundle cannot replace a package"),
                "give the bundle another [package] id",
            )
            .with("conflict", "package")
            .with("package", id)
            .with("location", loc)),
            None => Ok(()),
        }
    }

    /// Packages whose `[dependencies]` reject `version` of `id`: bundles in the store and
    /// mounted root packages (a root package may depend on a bundle; it mounts once the bundle is
    /// there).
    fn dependents_rejecting(&self, id: &str, version: &Version) -> Vec<String> {
        let mut manifests: BTreeMap<String, Manifest> =
            self.vfs.mounts.iter().filter(|m| !m.is_bundle()).map(|m| (m.id.clone(), m.manifest.clone())).collect();
        for (other, b) in &self.store.bundles {
            if let Ok(m) = b.manifest() {
                manifests.insert(other.clone(), m.clone());
            }
        }
        manifests
            .iter()
            .filter(|(other, _)| other.as_str() != id)
            .filter_map(|(other, m)| {
                let req = m.dependencies.get(id)?;
                let ok = VersionReq::parse(req).is_ok_and(|r| r.matches(version));
                (!ok).then(|| format!("{other} ({id} = \"{req}\")"))
            })
            .collect()
    }

    /// Verify `bytes` and install the bundle: conflicts and versions (docs/systems/bundles.md),
    /// then a trial mount; if the bundle would not load (a dependency), nothing changes.
    /// Its simulation files are preloaded before this returns, on every backend.
    pub fn import_bundle(&mut self, bytes: Vec<u8>, opts: &ImportOptions) -> Result<ImportReport, BundleError> {
        let r = self.import_inner(bytes, opts);
        if let Err(e) = &r {
            self.store.note_failure(&format!("import {}", opts.source), e);
        }
        r
    }

    fn import_inner(&mut self, bytes: Vec<u8>, opts: &ImportOptions) -> Result<ImportReport, BundleError> {
        self.not_mounting()?;
        let v: Verified = verify(bytes, opts.sha256.as_deref(), &self.store.limits)?;
        let id = v.id().to_string();
        self.package_conflict(&id)?;
        let new_version = v.manifest.version();
        let mut status = "installed";
        let mut previous = None;
        match self.store.bundles.get(&id) {
            Some(StoredBundle::Installed(old)) => {
                previous = Some(json!({"version": old.manifest.package.version, "sha256": old.sha256}));
                if old.sha256 == v.sha256 {
                    return Ok(self.report(&v, "unchanged", previous, vec![]));
                }
                let old_v = old.manifest.version();
                match new_version.cmp(&old_v) {
                    std::cmp::Ordering::Greater => status = "upgraded",
                    std::cmp::Ordering::Equal if opts.replace => status = "replaced",
                    std::cmp::Ordering::Less if opts.replace => status = "replaced",
                    std::cmp::Ordering::Equal => {
                        return Err(BundleError::new(
                            "conflict",
                            format!("bundle '{id}' {new_version} is installed with other content (sha256 {})", old.sha256),
                            "bump [package] version for a new release, or pass replace: true to swap it anyway",
                        )
                        .with("conflict", "same_version")
                        .with("installed", previous.clone()));
                    }
                    std::cmp::Ordering::Less => {
                        return Err(BundleError::new(
                            "conflict",
                            format!("bundle '{id}' {old_v} is installed; this file is the older {new_version}"),
                            "pass replace: true to downgrade",
                        )
                        .with("conflict", "downgrade")
                        .with("installed", previous.clone()));
                    }
                }
            }
            Some(StoredBundle::Draft(_)) if !opts.replace => {
                return Err(BundleError::new(
                    "conflict",
                    format!("'{id}' is a draft in this engine"),
                    format!(
                        "bundle.export {{\"id\": \"{id}\"}} keeps the draft's work; then bundle.remove it, or import with replace: true"
                    ),
                )
                .with("conflict", "draft"));
            }
            Some(StoredBundle::Draft(_)) => status = "replaced",
            None => {}
        }
        let rejecting = self.dependents_rejecting(&id, &new_version);
        if !rejecting.is_empty() && !opts.replace {
            return Err(BundleError::new(
                "dependency",
                format!("installed bundles require another version of '{id}' than {new_version}: {}", rejecting.join(", ")),
                "update those packages first, or pass replace: true (they will stop loading, and their mods unload)",
            )
            .with("dependents", &rejecting));
        }
        let installed = Installed {
            manifest: v.manifest.clone(),
            sha256: v.sha256.clone(),
            source: opts.source.clone(),
            files: v.files.clone(),
            file_bytes: v.file_bytes,
            raw_bytes: v.raw_bytes,
            archive: v.archive.clone(),
        };
        let before: BTreeMap<String, bool> = self.loaded_packages();
        let old = self.store.bundles.insert(id.clone(), StoredBundle::Installed(Box::new(installed)));
        self.remount_store();
        if let Some(e) = self.bundle_load_error(&id) {
            match old {
                Some(o) => self.store.bundles.insert(id.clone(), o),
                None => self.store.bundles.remove(&id),
            };
            self.remount_store();
            return Err(e);
        }
        let broke = self.stopped_loading(before, &id);
        log::info!(target: "assets", "bundle '{id}' {new_version} {status} ({} bytes, sha256 {})", v.file_bytes, v.sha256);
        Ok(self.report(&v, status, previous, broke))
    }

    fn report(&self, v: &Verified, status: &'static str, previous: Option<Value>, broke: Vec<String>) -> ImportReport {
        let id = v.id();
        let readme = v
            .manifest
            .package
            .readme
            .as_deref()
            .and_then(|r| rel_path(r).ok())
            .or_else(|| v.archive.index.entries.contains_key("/README.md").then(|| "/README.md".to_string()))
            .map(|r| format!("{id}:{r}"));
        ImportReport {
            id: id.to_string(),
            version: v.manifest.package.version.clone(),
            sha256: v.sha256.clone(),
            status,
            bytes: v.file_bytes,
            raw_bytes: v.raw_bytes,
            entries: v.files.len(),
            previous,
            main_script: v.manifest.scripts.main.as_deref().and_then(|m| rel_path(m).ok()).map(|m| format!("{id}:{m}")),
            readme,
            broke,
        }
    }

    /// Every package (root or bundle) and whether it is mounted.
    fn loaded_packages(&self) -> BTreeMap<String, bool> {
        let mut out: BTreeMap<String, bool> = self.store.bundles.keys().map(|id| (id.clone(), false)).collect();
        for m in &self.vfs.mounts {
            out.insert(m.id.clone(), true);
        }
        out
    }

    /// Packages other than `changed` that were mounted in `before` and are not now.
    fn stopped_loading(&self, before: BTreeMap<String, bool>, changed: &str) -> Vec<String> {
        before.into_iter().filter(|(p, was)| *was && p != changed && !self.vfs.mounts.iter().any(|m| &m.id == p)).map(|(p, _)| p).collect()
    }

    /// Is package `id` a bundle (imported or a draft)? Its code came from outside this machine:
    /// gv_script never runs it with host methods (`script.eval` in such an entity's env follows
    /// hook rules).
    pub fn package_is_bundle(&self, id: &str) -> bool {
        self.store.bundles.contains_key(id) || self.vfs.mounts.iter().any(|m| m.id == id && m.is_bundle())
    }

    fn bundle_loaded(&self, id: &str) -> bool {
        self.vfs.mounts.iter().any(|m| m.id == id && matches!(m.source, MountSource::Bundle { .. }))
    }

    /// Why the store's bundle `id` is not mounted (its package status), or `None` when it is.
    fn bundle_load_error(&self, id: &str) -> Option<BundleError> {
        if self.bundle_loaded(id) {
            return None;
        }
        let st = self.vfs.statuses.iter().find(|s| s.id == id && s.location.starts_with(STORE_SCHEME));
        let (msg, hint) = match st {
            Some(s) if s.state == PackageState::Disabled => (format!("bundle '{id}' is disabled"), s.hint.clone().unwrap_or_default()),
            Some(s) => (
                format!("bundle '{id}' would not load: {}", s.error.clone().unwrap_or_else(|| "unknown reason".into())),
                s.hint.clone().unwrap_or_else(|| "assets.packages shows why".into()),
            ),
            None => (format!("bundle '{id}' was not mounted"), "assets.packages shows the packages".into()),
        };
        let mut e = BundleError::new("dependency", msg, hint).with("package", id);
        if let Some(s) = st {
            e = e.with("status", s);
        }
        Some(e)
    }

    /// Remove a bundle or draft from the store. Returns the bundles that stopped loading.
    pub fn remove_bundle(&mut self, id: &str) -> Result<Vec<String>, BundleError> {
        self.not_mounting()?;
        if !self.store.bundles.contains_key(id) {
            return Err(self.unknown_bundle(id));
        }
        let before = self.loaded_packages();
        self.store.bundles.remove(id);
        self.remount_store();
        log::info!(target: "assets", "bundle '{id}' removed");
        Ok(self.stopped_loading(before, id))
    }

    pub(crate) fn unknown_bundle(&self, id: &str) -> BundleError {
        let mut e = BundleError::new(
            "not_found",
            format!("no bundle or draft '{id}' in this engine"),
            match self.root_package(id) {
                Some(loc) => format!("'{id}' is a package ({loc}), not a bundle; bundle.export {{\"id\": \"{id}\"}} packs it"),
                None => "bundle.list shows bundles and drafts; bundle.new starts a draft".to_string(),
            },
        );
        let ids: Vec<&str> = self.store.bundles.keys().map(String::as_str).collect();
        let similar = gv_core::registry::similar(id, ids.into_iter());
        if !similar.is_empty() {
            e = e.with("similar", similar);
        }
        e
    }

    /// Start an empty draft bundle (mounted at once, bundle rules apply).
    pub fn new_draft(&mut self, manifest: &Manifest) -> Result<(), BundleError> {
        self.not_mounting()?;
        manifest.validate().map_err(|e| BundleError::new("manifest", e, "fix the parameters"))?;
        let id = manifest.package.id.clone();
        self.package_conflict(&id)?;
        if self.store.bundles.contains_key(&id) {
            return Err(BundleError::new(
                "conflict",
                format!("'{id}' already exists in this engine"),
                format!("bundle.write {{\"path\": \"{id}:/...\"}} edits a draft; bundle.remove {{\"id\": \"{id}\"}} drops it first"),
            )
            .with("conflict", "exists"));
        }
        check_manifest(manifest, &|_| true)?;
        let text = toml::to_string(manifest).map_err(|e| BundleError::new("manifest", e.to_string(), "report this engine bug"))?;
        let mut d = Draft::default();
        d.files.insert("/package.toml".into(), text.into_bytes().into());
        self.store.bundles.insert(id.clone(), StoredBundle::Draft(d));
        self.remount_store();
        if let Some(e) = self.bundle_load_error(&id) {
            self.store.bundles.remove(&id);
            self.remount_store();
            return Err(e);
        }
        Ok(())
    }

    /// Write (`Some`) or delete (`None`) one file of a draft. Text and cooked files are checked
    /// at once (a broken file is refused, not stored); `package.toml` must keep the draft's id.
    pub fn write_draft(&mut self, id: &str, rel: &str, bytes: Option<Vec<u8>>) -> Result<(), BundleError> {
        self.not_mounting()?;
        let limits = self.store.limits.clone();
        match self.store.bundles.get(id) {
            Some(StoredBundle::Draft(_)) => {}
            Some(StoredBundle::Installed(_)) => {
                return Err(BundleError::new(
                    "read_only",
                    format!("bundle '{id}' was imported and is read-only"),
                    format!("start a draft with another id (bundle.new), or bundle.remove {{\"id\": \"{id}\"}} and bundle.new it again"),
                ));
            }
            None => return Err(self.unknown_bundle(id)),
        }
        let rel = rel_path(rel).map_err(|e| BundleError::new("path", e, "paths look like 'scripts/clock.lua'"))?;
        check_path(&rel, &limits)?;
        let Some(bytes) = bytes else {
            if rel == "/package.toml" {
                return Err(BundleError::new("manifest", "a draft cannot lose its package.toml", "write a new package.toml instead"));
            }
            let StoredBundle::Draft(d) = self.store.bundles.get_mut(id).expect("checked") else { unreachable!() };
            if d.files.remove(&rel).is_none() {
                return Err(BundleError::new(
                    "not_found",
                    format!("'{id}:{rel}' does not exist"),
                    format!("bundle.info {{\"id\": \"{id}\"}} lists the files"),
                ));
            }
            self.remount_store();
            return Ok(());
        };
        let kind = FileKind::of(&rel).ok_or_else(|| {
            BundleError::new(
                "kind",
                format!("'{rel}': bundles cannot carry this kind of file"),
                format!("allowed: {}", super::ALLOWED_KINDS),
            )
            .with("path", &rel)
        })?;
        if bytes.len() as u64 > limits.max_entry_bytes {
            return Err(BundleError::new(
                "too_large",
                format!("'{rel}' is {} bytes; the limit is {}", bytes.len(), limits.max_entry_bytes),
                "write a smaller file",
            )
            .with("limit", limits.max_entry_bytes));
        }
        check_content(&rel, kind, &bytes, &limits)?;
        if kind == FileKind::Manifest {
            let m = Manifest::parse(std::str::from_utf8(&bytes).unwrap_or_default())
                .map_err(|e| BundleError::new("manifest", e, "fix package.toml (schema: docs/systems/assets.md)"))?;
            if m.package.id != id {
                return Err(BundleError::new(
                    "manifest",
                    format!("package.toml says id '{}', but this is the draft '{id}'", m.package.id),
                    "keep the id; a new id is a new draft (bundle.new)",
                ));
            }
            // Entry points may be written later: only the structural rules here.
            check_manifest(&m, &|_| true)?;
        }
        let StoredBundle::Draft(d) = self.store.bundles.get_mut(id).expect("checked") else { unreachable!() };
        if !d.files.contains_key(&rel) {
            if d.files.len() >= limits.max_entries {
                return Err(BundleError::new(
                    "too_many_entries",
                    format!("the draft has {} files; the limit is {}", d.files.len(), limits.max_entries),
                    "ship fewer files",
                )
                .with("limit", limits.max_entries));
            }
            let lower = rel.to_ascii_lowercase();
            if let Some(other) = d.files.keys().find(|k| k.to_ascii_lowercase() == lower) {
                return Err(BundleError::new("path", format!("'{rel}' differs from '{other}' only in case"), "use the existing name")
                    .with("path", &rel));
            }
        }
        let total: u64 = d.files.iter().filter(|(k, _)| **k != rel).map(|(_, b)| b.len() as u64).sum::<u64>() + bytes.len() as u64;
        if total > limits.max_total_bytes {
            return Err(BundleError::new(
                "too_large",
                format!("the draft would hold {total} bytes; the limit is {}", limits.max_total_bytes),
                "ship less content",
            )
            .with("limit", limits.max_total_bytes));
        }
        d.files.insert(rel, bytes.into());
        self.remount_store();
        Ok(())
    }

    /// The files of a mounted package (a draft, an imported bundle, a folder or an archive), for
    /// export. Folders and archives in roots need synchronous IO (native, node).
    pub(crate) fn package_files(&mut self, id: &str) -> Result<BTreeMap<String, Vec<u8>>, BundleError> {
        if let Some(b) = self.store.bundles.get(id) {
            return Ok(match b {
                StoredBundle::Draft(d) => d.files.iter().map(|(p, b)| (p.clone(), b.to_vec())).collect(),
                StoredBundle::Installed(i) => {
                    let mut out = BTreeMap::new();
                    for p in i.archive.index.entries.keys() {
                        let b = i.archive.get(p).map_err(|e| BundleError::new("format", e, "remove and import the bundle again"))?;
                        out.insert(p.clone(), b.into_owned());
                    }
                    out
                }
            });
        }
        let Some(mi) = self.vfs.mount_index(id) else { return Err(self.unknown_bundle(id)) };
        if !self.has_sync_io() {
            return Err(BundleError::new(
                "unsupported",
                format!("package '{id}' lives in a package root this backend cannot read synchronously"),
                "export drafts and imported bundles here, or export the package from a native or node engine",
            ));
        }
        let m = self.vfs.mounts[mi].clone();
        let mut out = BTreeMap::new();
        for (rel, f) in &m.files {
            let (loc, range, hash, inflate) = m.location(rel, f);
            let stored = self.io.read_now(&loc, range).map_err(|e| BundleError::new("io", format!("{id}:{rel}: {e}"), "check the file"))?;
            let b = unpack(stored, hash, inflate).map_err(|e| BundleError::new("io", format!("{id}:{rel}: {e}"), "re-pack the archive"))?;
            out.insert(rel.clone(), b);
        }
        Ok(out)
    }

    /// Pack a mounted package into bundle bytes, verify them as an import would, and lint.
    /// An imported bundle exports as its own unchanged bytes.
    pub fn export_bundle(&mut self, id: &str) -> Result<(Vec<u8>, Verified, Vec<String>), BundleError> {
        self.not_mounting()?;
        let bytes = match self.store.bundles.get(id) {
            Some(StoredBundle::Installed(i)) => i.archive.bytes().to_vec(),
            _ => {
                let files = self.package_files(id)?;
                let refused: Vec<&String> = files.keys().filter(|p| FileKind::of(p).is_none()).take(10).collect();
                if !refused.is_empty() {
                    return Err(BundleError::new(
                        "kind",
                        format!("package '{id}' has files bundles cannot carry: {refused:?}"),
                        format!("bundles carry only {}; move other files (sources, notes) out of the package", super::ALLOWED_KINDS),
                    )
                    .with("paths", refused));
                }
                super::pack(&files).map_err(|e| BundleError::new("format", e, "check the package's files"))?
            }
        };
        let v = verify(bytes.clone(), None, &self.store.limits)?;
        let texts: BTreeMap<String, String> = v
            .files
            .iter()
            .filter(|f| f.kind.is_text())
            .filter_map(|f| Some((f.path.clone(), String::from_utf8(v.archive.get(&f.path).ok()?.into_owned()).ok()?)))
            .collect();
        let all = v.archive.index.entries.keys().cloned().collect();
        let warnings = super::lint(&v.manifest, &texts, &all);
        Ok((bytes, v, warnings))
    }

    /// `bundle.list` rows.
    pub fn bundle_infos(&self) -> Vec<BundleInfo> {
        self.store
            .bundles
            .iter()
            .map(|(id, b)| {
                let st = self.vfs.statuses.iter().find(|s| &s.id == id && s.location.starts_with(STORE_SCHEME));
                let (sha256, source, files, bytes) = match b {
                    StoredBundle::Installed(i) => (Some(i.sha256.clone()), Some(i.source.clone()), i.files.len(), i.file_bytes),
                    StoredBundle::Draft(d) => (None, None, d.files.len(), d.files.values().map(|b| b.len() as u64).sum()),
                };
                BundleInfo {
                    id: id.clone(),
                    draft: b.is_draft(),
                    version: b.manifest().ok().map(|m| m.package.version),
                    state: st.map(|s| s.state),
                    error: st.and_then(|s| s.error.clone()),
                    hint: st.and_then(|s| s.hint.clone()),
                    sha256,
                    source,
                    files,
                    bytes,
                }
            })
            .collect()
    }

    /// Content hash of what an export of `id` would be (drafts change it with every write).
    pub fn bundle_sha256(&self, id: &str) -> Option<String> {
        match self.store.bundles.get(id)? {
            StoredBundle::Installed(i) => Some(i.sha256.clone()),
            StoredBundle::Draft(d) => {
                let files = d.files.iter().map(|(p, b)| (p.clone(), b.to_vec())).collect();
                super::pack(&files).ok().map(|b| sha256_hex(&b))
            }
        }
    }
}
