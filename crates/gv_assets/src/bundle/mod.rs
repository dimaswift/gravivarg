//! Asset bundles: a package archive (GVPK v2) that travels between engines as one untrusted
//! file. Read docs/systems/bundles.md first.
//!
//! - [`verify`]: every rule an imported bundle must pass (limits, paths, file kinds and contents,
//!   manifest), and its SHA-256. Pure function over bytes: same verdict natively and in wasm.
//! - [`pack`]: files -> bundle bytes (deterministic, compressed where it pays).
//! - [`lint`]: warnings for an export (paths that will not resolve once the bundle is elsewhere).
//! - `store` (the bundle store inside [`crate::Assets`]), `net` (downloads) and `api`.
pub mod api;
pub mod net;
pub mod store;

pub use store::{BundleInfo, Draft, ImportOptions, ImportReport, Installed, StoredBundle};

use crate::{
    decode::{DecodeKind, decode_guarded},
    gvpk::{GvpkArchive, GvpkEntry, HEADER_LEN},
    package::{Manifest, rel_path},
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Location prefix of files served from the bundle store (never a real file or URL).
pub const STORE_SCHEME: &str = "bundle://";

/// What an untrusted bundle may weigh. Defaults suit machines agents build (KBs to a few MB).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BundleLimits {
    /// Bytes of the bundle file (also the download cap).
    pub max_file_bytes: u64,
    pub max_entries: usize,
    /// Bytes of one file once unpacked.
    pub max_entry_bytes: u64,
    /// Bytes of all files once unpacked.
    pub max_total_bytes: u64,
    /// Unpacked / stored, per deflated entry and for the whole bundle.
    pub max_ratio: u64,
    /// Bytes of a package-relative path.
    pub max_path_len: usize,
    /// Folders + file name.
    pub max_depth: usize,
    /// Width or height of a `.png`.
    pub max_image_side: u32,
}
impl Default for BundleLimits {
    fn default() -> Self {
        BundleLimits {
            max_file_bytes: 64 << 20,
            max_entries: 4096,
            max_entry_bytes: 64 << 20,
            max_total_bytes: 256 << 20,
            max_ratio: 200,
            max_path_len: 255,
            max_depth: 16,
            max_image_side: 8192,
        }
    }
}

/// Why a bundle was refused (or an operation on one failed). `check` is a stable short id
/// agents can branch on; `data` names the offending path, limit, ...
#[derive(Clone, Debug, PartialEq)]
pub struct BundleError {
    pub check: &'static str,
    pub message: String,
    pub hint: String,
    pub data: Map<String, Value>,
}
impl BundleError {
    pub fn new(check: &'static str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        BundleError { check, message: message.into(), hint: hint.into(), data: Map::new() }
    }
    pub fn with(mut self, k: &str, v: impl Serialize) -> Self {
        self.data.insert(k.into(), serde_json::to_value(v).unwrap_or(Value::Null));
        self
    }
}
impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)?;
        if !self.hint.is_empty() {
            write!(f, " (hint: {})", self.hint)?;
        }
        Ok(())
    }
}

/// What a bundle file may contain, by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Manifest,
    Lua,
    Json,
    Part,
    Markdown,
    Text,
    Mesh,
    Collider,
    Glb,
    Png,
    Wav,
    Ogg,
    Qoa,
}

/// Extensions a bundle may carry, for hints.
pub const ALLOWED_KINDS: &str =
    "package.toml, .lua, .json (.scene.json, .prefab.json, .part.json, .ui.json), .md, .txt, .gvmesh, .gvcol, .glb, .png, .wav, .ogg, .qoa";

impl FileKind {
    /// Kind of a package-relative path (`"/scripts/a.lua"`), or `None` when bundles may not
    /// carry it.
    pub fn of(rel: &str) -> Option<FileKind> {
        if rel == "/package.toml" {
            return Some(FileKind::Manifest);
        }
        let l = rel.to_ascii_lowercase();
        let kinds: [(&str, FileKind); 12] = [
            (".part.json", FileKind::Part),
            (".json", FileKind::Json),
            (".lua", FileKind::Lua),
            (".md", FileKind::Markdown),
            (".txt", FileKind::Text),
            (".gvmesh", FileKind::Mesh),
            (".gvcol", FileKind::Collider),
            (".glb", FileKind::Glb),
            (".png", FileKind::Png),
            (".wav", FileKind::Wav),
            (".ogg", FileKind::Ogg),
            (".qoa", FileKind::Qoa),
        ];
        kinds.iter().find(|(ext, _)| l.ends_with(ext)).map(|(_, k)| *k)
    }
    pub fn is_text(self) -> bool {
        matches!(self, FileKind::Manifest | FileKind::Lua | FileKind::Json | FileKind::Part | FileKind::Markdown | FileKind::Text)
    }
}

/// Check one file of a bundle by kind: text is UTF-8 (Lua source, never bytecode), JSON parses,
/// cooked formats and GLB decode with the engine's guarded decoders, media have their magic.
pub fn check_content(rel: &str, kind: FileKind, bytes: &[u8], limits: &BundleLimits) -> Result<(), BundleError> {
    let bad = |what: String, hint: &str| BundleError::new("content", format!("{rel}: {what}"), hint.to_string()).with("path", rel);
    if kind.is_text() && std::str::from_utf8(bytes).is_err() {
        return Err(bad("is not UTF-8 text".into(), "save text files (Lua, JSON, Markdown) as UTF-8"));
    }
    match kind {
        FileKind::Manifest => {
            Manifest::parse(std::str::from_utf8(bytes).unwrap_or_default())
                .map_err(|e| bad(e, "fix package.toml (schema: docs/systems/assets.md)"))?;
        }
        FileKind::Lua => {
            // Luau loads text only (gv_script), but refuse what looks like bytecode outright.
            if bytes.first().is_some_and(|&b| b < 0x09) || bytes.contains(&0) {
                return Err(bad(
                    "looks like compiled bytecode (control bytes)".into(),
                    "ship Lua source text; bundles never carry compiled code",
                ));
            }
        }
        FileKind::Json => {
            serde_json::from_slice::<Value>(bytes)
                .map_err(|e| bad(format!("invalid JSON: {e}"), "fix the JSON (line and column above)"))?;
        }
        FileKind::Part | FileKind::Mesh | FileKind::Collider | FileKind::Glb => {
            let k = DecodeKind::for_path(rel);
            decode_guarded(k, bytes.to_vec())
                .map_err(|e| bad(format!("does not decode: {e}"), "re-export it with the engine or gv_cook"))?;
        }
        FileKind::Markdown | FileKind::Text => {}
        FileKind::Png => {
            const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
            if bytes.len() < 24 || &bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
                return Err(bad("is not a PNG image".into(), "ship PNG files with the .png extension"));
            }
            let w = u32::from_be_bytes(bytes[16..20].try_into().expect("4 bytes"));
            let h = u32::from_be_bytes(bytes[20..24].try_into().expect("4 bytes"));
            if w == 0 || h == 0 || w > limits.max_image_side || h > limits.max_image_side {
                return Err(bad(format!("is {w}x{h} pixels (limit {0}x{0})", limits.max_image_side), "scale the image down")
                    .with("limit", limits.max_image_side));
            }
        }
        FileKind::Wav => {
            if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
                return Err(bad("is not a RIFF/WAVE file".into(), "ship .wav files as PCM WAVE"));
            }
        }
        FileKind::Ogg => {
            if bytes.len() < 4 || &bytes[..4] != b"OggS" {
                return Err(bad("is not an Ogg file".into(), "ship Ogg Vorbis files with the .ogg extension"));
            }
        }
        FileKind::Qoa => {
            if bytes.len() < 4 || &bytes[..4] != b"qoaf" {
                return Err(bad("is not a QOA file".into(), "ship QOA files with the .qoa extension"));
            }
        }
    }
    Ok(())
}

/// Path rules beyond [`crate::AssetPath`]: portable segments only.
pub fn check_path(rel: &str, limits: &BundleLimits) -> Result<(), BundleError> {
    let bad = |what: &str| {
        BundleError::new(
            "path",
            format!("bundle entry '{rel}' {what}"),
            "use package-relative paths made of [A-Za-z0-9_.-] segments, e.g. 'scripts/clock.lua'",
        )
        .with("path", rel)
    };
    if rel.len() > limits.max_path_len + 1 {
        return Err(bad(&format!("is longer than {} bytes", limits.max_path_len)).with("limit", limits.max_path_len));
    }
    let segs: Vec<&str> = rel.trim_start_matches('/').split('/').collect();
    if segs.len() > limits.max_depth {
        return Err(bad(&format!("is nested deeper than {} levels", limits.max_depth)).with("limit", limits.max_depth));
    }
    for s in segs {
        if s.is_empty() || s == "." || s == ".." {
            return Err(bad("has an empty, '.' or '..' segment"));
        }
        if s.starts_with('.') {
            return Err(bad("has a hidden ('.'-prefixed) segment"));
        }
        if !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')) {
            return Err(bad("has characters outside [A-Za-z0-9_.-]"));
        }
    }
    Ok(())
}

/// Manifest rules for bundles (on top of [`Manifest::validate`]): no redirects of other
/// packages' files, no start scene, entry points that exist.
pub fn check_manifest(m: &Manifest, has: &dyn Fn(&str) -> bool) -> Result<(), BundleError> {
    let bad = |check: &'static str, msg: String, hint: &str| BundleError::new(check, msg, hint.to_string()).with("package", &m.package.id);
    if !m.overrides.is_empty() {
        let keys: Vec<&String> = m.overrides.keys().collect();
        return Err(bad(
            "manifest",
            format!("bundle '{}' declares [overrides] ({keys:?}): a bundle cannot replace other packages' files", m.package.id),
            "remove [overrides]; refer to your own files as '<id>:/path' and to others' as they are",
        ));
    }
    if let Some(s) = &m.scenes.start {
        return Err(bad(
            "manifest",
            format!("bundle '{}' sets [scenes] start = '{s}': a bundle cannot replace the game's start scene", m.package.id),
            "list the scene in [scenes] list instead; scene.load {\"path\": \"<id>:/scenes/x.scene.json\"} loads it",
        ));
    }
    if let Some(main) = &m.scripts.main {
        let rel = rel_path(main).unwrap_or_default();
        if !has(&rel) {
            return Err(bad("manifest", format!("[scripts] main '{rel}' is not in the bundle"), "add the file or fix the path"));
        }
        if FileKind::of(&rel) != Some(FileKind::Lua) {
            return Err(bad(
                "manifest",
                format!("[scripts] main '{rel}' is not a .lua file"),
                "mod main scripts are Luau source files ending in .lua",
            ));
        }
    }
    for s in &m.scenes.list {
        let rel = rel_path(s).unwrap_or_default();
        if !has(&rel) {
            return Err(bad(
                "manifest",
                format!("[scenes] list names '{rel}', which is not in the bundle"),
                "add the scene or remove it from the list",
            ));
        }
    }
    if let Some(r) = &m.package.readme {
        let rel = rel_path(r).unwrap_or_default();
        if !has(&rel) {
            return Err(bad("manifest", format!("[package] readme '{rel}' is not in the bundle"), "add the Markdown file or fix the path"));
        }
    }
    Ok(())
}

/// One file of a verified bundle.
#[derive(Clone, Debug, Serialize)]
pub struct BundleFile {
    pub path: String,
    pub kind: FileKind,
    /// Bytes once unpacked.
    pub size: u64,
    /// Bytes in the bundle file.
    pub stored: u64,
}

/// A bundle that passed [`verify`].
#[derive(Clone, Debug)]
pub struct Verified {
    pub archive: GvpkArchive,
    pub manifest: Manifest,
    /// Lower-case hex SHA-256 of the whole file.
    pub sha256: String,
    pub files: Vec<BundleFile>,
    pub file_bytes: u64,
    pub raw_bytes: u64,
}
impl Verified {
    pub fn id(&self) -> &str {
        &self.manifest.package.id
    }
}

/// Lower-case hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Normalize an expected hash (`"sha256:ABC..."`, `"abc..."`) or explain what is wrong.
pub fn parse_sha256(s: &str) -> Result<String, BundleError> {
    let h = s.trim().trim_start_matches("sha256:").trim_start_matches("sha256=").to_ascii_lowercase();
    if h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(h)
    } else {
        Err(BundleError::new(
            "sha256",
            format!("'{s}' is not a SHA-256 (64 hex digits)"),
            "pass the sha256 that bundle.export or bundle.info reported",
        ))
    }
}

/// Every rule of docs/systems/bundles.md "Bundle rules" except the ones that depend on what is
/// installed (id conflicts, dependencies: the store checks those). `expect_sha256` pins the
/// file's hash.
pub fn verify(bytes: Vec<u8>, expect_sha256: Option<&str>, limits: &BundleLimits) -> Result<Verified, BundleError> {
    let file_bytes = bytes.len() as u64;
    if file_bytes > limits.max_file_bytes {
        return Err(BundleError::new(
            "too_large",
            format!("the bundle is {file_bytes} bytes; the limit is {}", limits.max_file_bytes),
            "ship less (or smaller) content; meshes and sounds are usually the big files",
        )
        .with("limit", limits.max_file_bytes)
        .with("bytes", file_bytes));
    }
    let sha256 = sha256_hex(&bytes);
    if let Some(want) = expect_sha256 {
        let want = parse_sha256(want)?;
        if want != sha256 {
            return Err(BundleError::new(
                "sha256",
                format!("SHA-256 mismatch: the bundle hashes to {sha256}, expected {want}"),
                "the file changed since its hash was published (or the hash is for another file); fetch it again or ask for the current hash",
            )
            .with("sha256", &sha256)
            .with("expected", want));
        }
    }
    let format =
        |e: String| BundleError::new("format", format!("not a valid bundle: {e}"), "a bundle is a .gvpk file made by bundle.export");
    // The entry count first: parsing the index costs an allocation per entry (a 64 MiB index
    // holds ~1.7M of them).
    let too_many = |n: usize| {
        BundleError::new("too_many_entries", format!("the bundle has {n} files; the limit is {}", limits.max_entries), "ship fewer files")
            .with("limit", limits.max_entries)
    };
    if let Ok(h) = crate::gvpk::GvpkHeader::parse(&bytes)
        && let Some(c) = usize::try_from(h.index_offset).ok().and_then(|o| bytes.get(o..o.checked_add(4)?))
    {
        let n = u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as usize;
        if n > limits.max_entries {
            return Err(too_many(n));
        }
    }
    let archive = GvpkArchive::from_bytes(bytes).map_err(format)?;
    let h = archive.header;
    if h.index_offset.checked_add(h.index_len) != Some(file_bytes) {
        return Err(format(format!(
            "{} bytes follow the index (or it overlaps the end)",
            file_bytes as i128 - (h.index_offset + h.index_len) as i128
        )));
    }
    let n = archive.index.entries.len();
    if n > limits.max_entries {
        return Err(too_many(n));
    }
    // Entries must be laid out back to back in index order: no overlaps (one stored stream
    // claimed by many entries) and no hidden bytes.
    let mut at = HEADER_LEN;
    for (path, e) in &archive.index.entries {
        if e.offset != at {
            return Err(format(format!("entry '{path}' is not stored right after the previous one (overlapping or hidden data)")));
        }
        at += e.len;
    }
    if at != h.index_offset {
        return Err(format("unreferenced bytes between the entries and the index".into()));
    }
    let mut lower = BTreeSet::new();
    let mut files = Vec::with_capacity(n);
    let mut raw_total = 0u64;
    let mut manifest = None;
    for (path, e) in &archive.index.entries {
        check_path(path, limits)?;
        if !lower.insert(path.to_ascii_lowercase()) {
            return Err(BundleError::new(
                "path",
                format!("'{path}' differs from another entry only in case"),
                "rename one of them (case-insensitive file systems would merge them)",
            )
            .with("path", path));
        }
        let kind = FileKind::of(path).ok_or_else(|| {
            BundleError::new("kind", format!("'{path}': bundles cannot carry this kind of file"), format!("allowed: {ALLOWED_KINDS}"))
                .with("path", path)
        })?;
        check_sizes(path, e, limits)?;
        raw_total += e.raw_len;
        if raw_total > limits.max_total_bytes {
            return Err(BundleError::new(
                "too_large",
                format!("the files add up to more than {} bytes unpacked", limits.max_total_bytes),
                "ship less content",
            )
            .with("limit", limits.max_total_bytes));
        }
        let data = archive
            .get(path)
            .map_err(|e| BundleError::new("format", format!("'{path}': {e}"), "the file is damaged; export it again").with("path", path))?;
        check_content(path, kind, &data, limits)?;
        if kind == FileKind::Manifest {
            manifest = Manifest::parse(std::str::from_utf8(&data).unwrap_or_default()).ok();
        }
        files.push(BundleFile { path: path.clone(), kind, size: e.raw_len, stored: e.len });
    }
    if raw_total > file_bytes.max(1).saturating_mul(limits.max_ratio) {
        return Err(BundleError::new(
            "ratio",
            format!("{file_bytes} bytes unpack to {raw_total} (more than {}:1)", limits.max_ratio),
            "this looks like a decompression bomb",
        )
        .with("limit", limits.max_ratio));
    }
    let manifest = manifest
        .ok_or_else(|| BundleError::new("manifest", "the bundle has no package.toml", "a bundle is a package: add package.toml"))?;
    let has = |rel: &str| archive.index.entries.contains_key(rel);
    check_manifest(&manifest, &has)?;
    Ok(Verified { archive, manifest, sha256, files, file_bytes, raw_bytes: raw_total })
}

fn check_sizes(path: &str, e: &GvpkEntry, limits: &BundleLimits) -> Result<(), BundleError> {
    if e.raw_len > limits.max_entry_bytes {
        return Err(BundleError::new(
            "too_large",
            format!("'{path}' is {} bytes unpacked; the limit is {}", e.raw_len, limits.max_entry_bytes),
            "ship a smaller file",
        )
        .with("path", path)
        .with("limit", limits.max_entry_bytes));
    }
    if e.deflated() && e.raw_len > e.len.max(1).saturating_mul(limits.max_ratio) {
        return Err(BundleError::new(
            "ratio",
            format!("'{path}' unpacks {} bytes into {} (more than {}:1)", e.len, e.raw_len, limits.max_ratio),
            "this looks like a decompression bomb",
        )
        .with("path", path)
        .with("limit", limits.max_ratio));
    }
    Ok(())
}

/// Pack files (package-relative path -> bytes) into bundle bytes: GVPK v2, deterministic.
pub fn pack(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, String> {
    let mut w = crate::gvpk::GvpkWriter::compressed();
    for (p, b) in files {
        w.add(p, b.clone())?;
    }
    w.finish()
}

/// Warnings for an export: references that will not resolve where the bundle goes. `files` are
/// the bundle's text files (path -> text).
pub fn lint(m: &Manifest, files: &BTreeMap<String, String>, all: &BTreeSet<String>) -> Vec<String> {
    let id = &m.package.id;
    let mut out = BTreeSet::new();
    for (path, text) in files {
        if !(path.ends_with(".json") || path.ends_with(".lua")) {
            continue;
        }
        for (pkg, rel) in package_refs(text) {
            if pkg == *id {
                if !all.contains(&rel) {
                    out.insert(format!("{path}: '{pkg}:{rel}' is not in the bundle"));
                }
            } else if pkg != "builtin" && !m.dependencies.contains_key(&pkg) {
                out.insert(format!("{path}: uses '{pkg}:{rel}' but [dependencies] has no '{pkg}' (add {pkg} = \">=<version>\")"));
            }
        }
        for rel in stack_refs(text) {
            if all.contains(&rel) {
                out.insert(format!(
                    "{path}: '{rel}' names a file of this bundle through the override stack, which never serves bundles: write '{id}:{rel}'"
                ));
            }
        }
    }
    out.into_iter().collect()
}

fn path_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'/')
}

/// `pkg:/path` occurrences in text.
fn package_refs(text: &str) -> Vec<(String, String)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(k) = text[i..].find(":/") {
        let at = i + k;
        let mut s = at;
        while s > 0 && (b[s - 1].is_ascii_lowercase() || b[s - 1].is_ascii_digit() || b[s - 1] == b'_') {
            s -= 1;
        }
        let mut e = at + 1;
        while e < b.len() && path_char(b[e]) {
            e += 1;
        }
        // A path never ends in '.': that is the end of a sentence ("... clock:/a.scene.json.").
        while e > at + 2 && b[e - 1] == b'.' {
            e -= 1;
        }
        // `scheme://` is a URL, not a package path.
        let url = b.get(at + 2) == Some(&b'/');
        if !url && s < at && b[s].is_ascii_lowercase() && (s == 0 || !b[s - 1].is_ascii_alphanumeric()) && e > at + 2 {
            out.push((text[s..at].to_string(), text[at + 1..e].to_string()));
        }
        i = at + 2;
    }
    out
}

/// Quoted stack paths (`"/prefabs/a.prefab.json"`, `'/scripts/a.lua'`) in text.
fn stack_refs(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    for (i, &c) in b.iter().enumerate() {
        if (c == b'"' || c == b'\'') && b.get(i + 1) == Some(&b'/') {
            let mut e = i + 1;
            while e < b.len() && path_char(b[e]) {
                e += 1;
            }
            if b.get(e) == Some(&c) && FileKind::of(&text[i + 1..e]).is_some() {
                out.push(text[i + 1..e].to_string());
            }
        }
    }
    out
}

/// JSON summary of a verified bundle (import replies, `bundle.info`).
pub fn summary(v: &Verified) -> Value {
    json!({
        "id": v.id(),
        "version": v.manifest.package.version,
        "sha256": v.sha256,
        "bytes": v.file_bytes,
        "raw_bytes": v.raw_bytes,
        "entries": v.files.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_scanners() {
        let t = r#"{"prefab": "clock:/prefabs/a.prefab.json", "x": "core:/meshes/g.gvmesh", "s": "/scripts/b.lua", "url": "http://x/y", "n": "a:b"}"#;
        assert_eq!(
            package_refs(t),
            [("clock".to_string(), "/prefabs/a.prefab.json".to_string()), ("core".into(), "/meshes/g.gvmesh".into())]
        );
        assert_eq!(stack_refs(t), ["/scripts/b.lua"]);
    }

    /// Regression: prose ("Boot it with --scene=clock:/scenes/a.scene.json.") took the sentence's
    /// period as part of the path, so export warned that the scene was not in the bundle.
    #[test]
    fn a_reference_at_the_end_of_a_sentence_ends_before_the_period() {
        let t = r#"{"doc": "Run --scene=clock:/scenes/a.scene.json. Or clock:/scenes/b.scene.json..."}"#;
        assert_eq!(
            package_refs(t),
            [("clock".to_string(), "/scenes/a.scene.json".to_string()), ("clock".into(), "/scenes/b.scene.json".into())]
        );
    }

    #[test]
    fn paths() {
        let l = BundleLimits::default();
        assert!(check_path("/scripts/a.lua", &l).is_ok());
        for bad in ["/a/../b.lua", "/.hidden/a.lua", "/a b.lua", "/a\\b.lua", "/x//y.lua", "/caf\u{e9}.lua"] {
            assert_eq!(check_path(bad, &l).unwrap_err().check, "path", "{bad}");
        }
        let deep = "/a".repeat(17) + ".lua";
        assert!(check_path(&deep, &l).unwrap_err().message.contains("deeper"));
        assert_eq!(FileKind::of("/x.part.json"), Some(FileKind::Part));
        assert_eq!(FileKind::of("/x.so"), None);
        assert_eq!(FileKind::of("/x.luau"), None);
    }
}
