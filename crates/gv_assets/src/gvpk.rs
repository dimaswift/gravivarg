//! GVPK: the package archive format (`<id>.gvpk`, and the asset bundles agents share, see
//! docs/systems/bundles.md). Built for random access over HTTP Range requests: read the fixed
//! header, then the index, then individual entries.
//!
//! ```text
//! offset  size  field (all integers little-endian)
//! 0       4     magic "GVPK"
//! 4       4     u32 format version (1 or 2)
//! 8       8     u64 index_offset
//! 16      8     u64 index_len
//! 24      8     u64 index_hash      FNV-1a 64 of the index bytes
//! 32      ...   entry data, contiguous, in index order
//! index:  u32 count, then per entry (sorted by path, unique):
//!           u16 path_len, path (UTF-8, package-relative, no leading '/', e.g. "meshes/gear.gvmesh"),
//!           u64 offset, u64 len (stored bytes),
//!           u64 raw_len (version 2 only: the entry's size once inflated),
//!           u64 hash (FNV-1a 64 of the stored bytes), u32 flags
//! flags:  0 = stored (raw_len == len); 1 = raw DEFLATE stream (version 2 only)
//! ```
//! An archive is a whole package: it must contain `package.toml`. Version 1 archives (what
//! gv_cook writes, [`GvpkWriter::new`]) store every entry. Version 2 ([`GvpkWriter::compressed`],
//! bundles) deflates entries where that pays. Readers check the stored bytes' hash, then inflate
//! into a buffer of exactly `raw_len` bytes ([`unpack_entry`]); a stream that ends early or runs
//! past it is an error, so a corrupt or hostile index can never make a reader allocate more than
//! it announced (and it announces at most [`MAX_INFLATED_LEN`], [`MAX_DEFLATE_RATIO`] times the
//! stored size).
use crate::AssetPath;
use gv_core::snapshot::fnv1a;
use std::{borrow::Cow, collections::BTreeMap};

pub const GVPK_MAGIC: &[u8; 4] = b"GVPK";
/// Version written by [`GvpkWriter::new`] (stored entries only).
pub const GVPK_VERSION: u32 = 1;
/// Version written by [`GvpkWriter::compressed`]: adds `raw_len` and the deflate flag.
pub const GVPK_VERSION_2: u32 = 2;
pub const HEADER_LEN: u64 = 32;
/// Entry flag: the stored bytes are a raw DEFLATE stream of `raw_len` bytes.
pub const FLAG_DEFLATE: u32 = 1;
/// Largest index a header may announce (≈ 1.3 M entries of 48 bytes). The index is read into
/// memory at mount, so a corrupt or hostile header must not be able to ask for gigabytes.
pub const MAX_INDEX_LEN: u64 = 64 << 20;
/// Largest size a deflated entry may announce (a reader allocates it before inflating).
pub const MAX_INFLATED_LEN: u64 = 512 << 20;
/// Largest `raw_len / len` a deflated entry may announce. DEFLATE cannot do better than about
/// 1032:1, so a larger claim is corruption (or a bomb); bundles have a much lower limit.
pub const MAX_DEFLATE_RATIO: u64 = 1100;

/// Fixed-size archive header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GvpkHeader {
    pub version: u32,
    pub index_offset: u64,
    pub index_len: u64,
    pub index_hash: u64,
}

/// One file inside an archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GvpkEntry {
    pub offset: u64,
    /// Stored bytes (what a range read fetches).
    pub len: u64,
    /// Size of the file once unpacked (`== len` unless deflated).
    pub raw_len: u64,
    /// FNV-1a 64 of the stored bytes.
    pub hash: u64,
    pub flags: u32,
}

impl GvpkEntry {
    pub fn deflated(&self) -> bool {
        self.flags & FLAG_DEFLATE != 0
    }
    /// `Some(raw_len)` when the stored bytes must be inflated (what [`IoRequest::inflate`] takes).
    ///
    /// [`IoRequest::inflate`]: crate::io::IoRequest::inflate
    pub fn inflate(&self) -> Option<u64> {
        self.deflated().then_some(self.raw_len)
    }
}

/// Parsed index: package-relative path (`"/meshes/gear.gvmesh"`) -> entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GvpkIndex {
    pub entries: BTreeMap<String, GvpkEntry>,
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

impl GvpkHeader {
    /// Parse the first [`HEADER_LEN`] bytes of an archive.
    pub fn parse(b: &[u8]) -> Result<GvpkHeader, String> {
        if b.len() < HEADER_LEN as usize {
            return Err(format!("gvpk: file too short ({} bytes) for the {HEADER_LEN}-byte header", b.len()));
        }
        if &b[0..4] != GVPK_MAGIC {
            return Err(format!("gvpk: bad magic {:?} (expected \"GVPK\")", String::from_utf8_lossy(&b[0..4])));
        }
        let h = GvpkHeader { version: u32_at(b, 4), index_offset: u64_at(b, 8), index_len: u64_at(b, 16), index_hash: u64_at(b, 24) };
        if h.version != GVPK_VERSION && h.version != GVPK_VERSION_2 {
            return Err(format!(
                "gvpk: format version {} is not supported (this engine reads {GVPK_VERSION} and {GVPK_VERSION_2}); re-pack it with this engine (bundle.export or gv_cook)",
                h.version
            ));
        }
        if h.index_offset < HEADER_LEN || h.index_offset.checked_add(h.index_len).is_none() {
            return Err("gvpk: corrupt header (index out of range)".into());
        }
        if h.index_len > MAX_INDEX_LEN {
            return Err(format!(
                "gvpk: corrupt header (index of {} bytes exceeds the {MAX_INDEX_LEN}-byte limit); re-pack the archive",
                h.index_len
            ));
        }
        Ok(h)
    }
}

impl GvpkIndex {
    /// Parse the index bytes (`header.index_len` bytes read at `header.index_offset`).
    pub fn parse(h: &GvpkHeader, b: &[u8]) -> Result<GvpkIndex, String> {
        if b.len() as u64 != h.index_len {
            return Err(format!("gvpk: index is {} bytes, header says {}", b.len(), h.index_len));
        }
        if fnv1a(b) != h.index_hash {
            return Err("gvpk: index hash mismatch (truncated or corrupt archive)".into());
        }
        let bad = || "gvpk: corrupt index (truncated entry)".to_string();
        if b.len() < 4 {
            return Err(bad());
        }
        let v2 = h.version == GVPK_VERSION_2;
        let fixed = if v2 { 36 } else { 28 };
        let n = u32_at(b, 0) as usize;
        let mut o = 4;
        let mut entries = BTreeMap::new();
        for _ in 0..n {
            if o + 2 > b.len() {
                return Err(bad());
            }
            let pl = u16::from_le_bytes([b[o], b[o + 1]]) as usize;
            o += 2;
            if o + pl + fixed > b.len() {
                return Err(bad());
            }
            let path = std::str::from_utf8(&b[o..o + pl]).map_err(|_| "gvpk: entry path is not UTF-8".to_string())?;
            o += pl;
            let e = if v2 {
                GvpkEntry {
                    offset: u64_at(b, o),
                    len: u64_at(b, o + 8),
                    raw_len: u64_at(b, o + 16),
                    hash: u64_at(b, o + 24),
                    flags: u32_at(b, o + 32),
                }
            } else {
                let len = u64_at(b, o + 8);
                GvpkEntry { offset: u64_at(b, o), len, raw_len: len, hash: u64_at(b, o + 16), flags: u32_at(b, o + 24) }
            };
            o += fixed;
            let key = format!("/{path}");
            AssetPath::parse(&key).map_err(|err| format!("gvpk: bad entry path: {err}"))?;
            if e.offset < HEADER_LEN || e.offset.checked_add(e.len).is_none_or(|end| end > h.index_offset) {
                return Err(format!("gvpk: entry '{path}' points outside the data section"));
            }
            match e.flags {
                0 if e.raw_len != e.len => {
                    return Err(format!("gvpk: stored entry '{path}' says {} raw bytes but stores {}", e.raw_len, e.len));
                }
                0 => {}
                FLAG_DEFLATE if v2 => {
                    if e.raw_len > MAX_INFLATED_LEN || e.raw_len > e.len.max(1).saturating_mul(MAX_DEFLATE_RATIO) {
                        return Err(format!(
                            "gvpk: entry '{path}' claims to inflate {} bytes into {} (limits: {MAX_INFLATED_LEN} bytes, ratio {MAX_DEFLATE_RATIO}); corrupt archive",
                            e.len, e.raw_len
                        ));
                    }
                }
                f => {
                    return Err(format!(
                        "gvpk: entry '{path}' uses unsupported flags {f:#x} (format version {}); re-pack it with this engine",
                        h.version
                    ));
                }
            }
            if entries.insert(key, e).is_some() {
                return Err(format!("gvpk: duplicate entry '{path}'"));
            }
        }
        if o != b.len() {
            return Err(format!("gvpk: corrupt index ({} trailing bytes after {n} entries)", b.len() - o));
        }
        Ok(GvpkIndex { entries })
    }
}

/// Turn an entry's stored bytes into the file: check the hash of what was read (when given),
/// then inflate into exactly `inflate` bytes (when `Some`). The stream must produce that many
/// bytes, no more and no fewer.
pub fn unpack(stored: Vec<u8>, expect_hash: Option<u64>, inflate: Option<u64>) -> Result<Vec<u8>, String> {
    if let Some(h) = expect_hash
        && fnv1a(&stored) != h
    {
        return Err("hash mismatch (corrupt or modified archive; re-pack it)".into());
    }
    let Some(raw_len) = inflate else { return Ok(stored) };
    if raw_len > MAX_INFLATED_LEN {
        return Err(format!("deflated entry claims {raw_len} bytes (limit {MAX_INFLATED_LEN})"));
    }
    let want = usize::try_from(raw_len).map_err(|_| format!("deflated entry of {raw_len} bytes does not fit in memory"))?;
    let out = miniz_oxide::inflate::decompress_to_vec_with_limit(&stored, want)
        .map_err(|e| format!("corrupt deflate stream ({:?}); re-pack the archive", e.status))?;
    if out.len() != want {
        return Err(format!("deflate stream gave {} bytes, the index says {raw_len}; corrupt archive", out.len()));
    }
    Ok(out)
}

/// [`unpack`] for an entry of a parsed index.
pub fn unpack_entry(e: &GvpkEntry, stored: Vec<u8>) -> Result<Vec<u8>, String> {
    unpack(stored, Some(e.hash), e.inflate())
}

/// Deflate `raw` (level 9, raw stream) when that saves at least an eighth of it.
/// Deterministic: same bytes on every platform for the same input.
pub fn maybe_deflate(path: &str, raw: &[u8]) -> Option<Vec<u8>> {
    let l = path.to_ascii_lowercase();
    // Formats that are compressed already gain nothing.
    if raw.len() < 64 || [".png", ".ogg", ".qoa"].iter().any(|e| l.ends_with(e)) {
        return None;
    }
    let c = miniz_oxide::deflate::compress_to_vec(raw, 9);
    (c.len() <= raw.len() - raw.len() / 8).then_some(c)
}

/// Builds an archive in memory. Paths are package-relative (`"meshes/a.gvmesh"` or
/// `"/meshes/a.gvmesh"`). Output is deterministic (sorted entries).
#[derive(Default)]
pub struct GvpkWriter {
    files: BTreeMap<String, Vec<u8>>,
    compress: bool,
}

impl GvpkWriter {
    /// Version 1, every entry stored (package archives, gv_cook).
    pub fn new() -> Self {
        Self::default()
    }
    /// Version 2: entries are deflated where that pays ([`maybe_deflate`]); bundles.
    pub fn compressed() -> Self {
        GvpkWriter { files: BTreeMap::new(), compress: true }
    }
    pub fn add(&mut self, path: &str, bytes: Vec<u8>) -> Result<&mut Self, String> {
        let rel = crate::package::rel_path(path)?;
        if rel.len() > u16::MAX as usize {
            return Err(format!("gvpk: path too long: {rel}"));
        }
        if self.files.contains_key(&rel) {
            return Err(format!("gvpk: '{rel}' added twice"));
        }
        self.files.insert(rel, bytes);
        Ok(self)
    }
    pub fn len(&self) -> usize {
        self.files.len()
    }
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
    /// Serialize. Fails if `package.toml` is missing (an archive is a whole package).
    pub fn finish(self) -> Result<Vec<u8>, String> {
        if !self.files.contains_key("/package.toml") {
            return Err("gvpk: archive has no package.toml (an archive is a whole package)".into());
        }
        let data_len: usize = self.files.values().map(Vec::len).sum();
        let mut out = Vec::with_capacity(HEADER_LEN as usize + data_len + self.files.len() * 56);
        out.resize(HEADER_LEN as usize, 0);
        let mut index = Vec::new();
        index.extend((self.files.len() as u32).to_le_bytes());
        for (path, bytes) in &self.files {
            let p = &path[1..];
            let packed = if self.compress { maybe_deflate(path, bytes) } else { None };
            let (stored, flags) = match &packed {
                Some(c) => (c.as_slice(), FLAG_DEFLATE),
                None => (bytes.as_slice(), 0),
            };
            index.extend((p.len() as u16).to_le_bytes());
            index.extend(p.as_bytes());
            index.extend((out.len() as u64).to_le_bytes());
            index.extend((stored.len() as u64).to_le_bytes());
            if self.compress {
                index.extend((bytes.len() as u64).to_le_bytes());
            }
            index.extend(fnv1a(stored).to_le_bytes());
            index.extend(flags.to_le_bytes());
            out.extend(stored);
        }
        let index_offset = out.len() as u64;
        out[0..4].copy_from_slice(GVPK_MAGIC);
        let version = if self.compress { GVPK_VERSION_2 } else { GVPK_VERSION };
        out[4..8].copy_from_slice(&version.to_le_bytes());
        out[8..16].copy_from_slice(&index_offset.to_le_bytes());
        out[16..24].copy_from_slice(&(index.len() as u64).to_le_bytes());
        out[24..32].copy_from_slice(&fnv1a(&index).to_le_bytes());
        out.extend(index);
        Ok(out)
    }
}

/// Pack a package folder (`<dir>/package.toml` + files) into GVPK bytes. Hidden files and
/// folders (starting with '.') are skipped. Native tooling (gv_cook); also works on MEMFS.
pub fn pack_dir(dir: &std::path::Path) -> Result<Vec<u8>, String> {
    let mut w = GvpkWriter::new();
    let mut files = Vec::new();
    crate::io::walk_files(dir, "", &mut files).map_err(|e| format!("gvpk: cannot read {}: {e}", dir.display()))?;
    for (rel, _) in files {
        let bytes = std::fs::read(dir.join(&rel)).map_err(|e| format!("gvpk: read {rel}: {e}"))?;
        w.add(&rel, bytes)?;
    }
    w.finish()
}

/// A whole archive held in memory (tests, tools, the bundle store).
#[derive(Clone, Debug)]
pub struct GvpkArchive {
    pub header: GvpkHeader,
    pub index: GvpkIndex,
    bytes: std::sync::Arc<[u8]>,
}

impl GvpkArchive {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<GvpkArchive, String> {
        Self::from_shared(bytes.into())
    }
    pub fn from_shared(bytes: std::sync::Arc<[u8]>) -> Result<GvpkArchive, String> {
        let header = GvpkHeader::parse(&bytes)?;
        let end = header
            .index_offset
            .checked_add(header.index_len)
            .filter(|&e| e <= bytes.len() as u64)
            .ok_or("gvpk: index beyond end of file")?;
        let index = GvpkIndex::parse(&header, &bytes[header.index_offset as usize..end as usize])?;
        Ok(GvpkArchive { header, index, bytes })
    }
    /// The whole archive.
    pub fn bytes(&self) -> &std::sync::Arc<[u8]> {
        &self.bytes
    }
    /// Stored bytes of an entry (no hash check, no inflate).
    pub fn stored(&self, e: &GvpkEntry) -> &[u8] {
        &self.bytes[e.offset as usize..(e.offset + e.len) as usize]
    }
    /// Entry data by package-relative path (`"/package.toml"` or `"package.toml"`),
    /// hash-checked and inflated.
    pub fn get(&self, path: &str) -> Result<Cow<'_, [u8]>, String> {
        let key = crate::package::rel_path(path)?;
        let e = self.index.entries.get(&key).ok_or_else(|| format!("gvpk: no entry '{key}'"))?;
        let b = self.stored(e);
        if fnv1a(b) != e.hash {
            return Err(format!("gvpk: entry '{key}' hash mismatch (corrupt archive)"));
        }
        if !e.deflated() {
            return Ok(Cow::Borrowed(b));
        }
        unpack(b.to_vec(), None, e.inflate()).map(Cow::Owned).map_err(|err| format!("gvpk: entry '{key}': {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_corruption() {
        let mut w = GvpkWriter::new();
        w.add("package.toml", b"[package]\nid=\"p\"\nversion=\"1.0.0\"\n".to_vec()).unwrap();
        w.add("/meshes/a.bin", vec![1, 2, 3]).unwrap();
        w.add("empty.txt", vec![]).unwrap();
        assert!(w.add("meshes/a.bin", vec![]).is_err());
        let bytes = w.finish().unwrap();
        let a = GvpkArchive::from_bytes(bytes.clone()).unwrap();
        assert_eq!(a.header.version, GVPK_VERSION);
        assert_eq!(&*a.get("meshes/a.bin").unwrap(), &[1, 2, 3]);
        assert_eq!(&*a.get("/empty.txt").unwrap(), &[] as &[u8]);
        assert_eq!(a.index.entries.keys().collect::<Vec<_>>(), ["/empty.txt", "/meshes/a.bin", "/package.toml"]);
        assert!(a.get("nope").unwrap_err().contains("no entry"));

        let mut bad = bytes.clone();
        bad[HEADER_LEN as usize] ^= 0xff; // first data byte (empty.txt is empty -> meshes/a.bin)
        let b = GvpkArchive::from_bytes(bad).unwrap();
        assert!(b.get("meshes/a.bin").unwrap_err().contains("hash mismatch"));
        let mut bad = bytes.clone();
        let n = bad.len();
        bad[n - 3] ^= 0xff;
        assert!(GvpkArchive::from_bytes(bad).unwrap_err().contains("index hash"));
        assert!(GvpkHeader::parse(b"GVPX").unwrap_err().contains("too short"));
        assert!(GvpkWriter::new().finish().unwrap_err().contains("package.toml"));
    }

    #[test]
    fn version_2_deflates_where_it_pays_and_round_trips() {
        let text = "local x = 1\n".repeat(200).into_bytes();
        let noise: Vec<u8> = (0..300u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let mut w = GvpkWriter::compressed();
        w.add("package.toml", b"[package]\nid=\"p\"\nversion=\"1.0.0\"\n".to_vec()).unwrap();
        w.add("scripts/a.lua", text.clone()).unwrap();
        w.add("noise.bin", noise.clone()).unwrap();
        w.add("tiny.txt", b"hi".to_vec()).unwrap();
        let bytes = w.finish().unwrap();
        let a = GvpkArchive::from_bytes(bytes.clone()).unwrap();
        assert_eq!(a.header.version, GVPK_VERSION_2);
        let e = a.index.entries["/scripts/a.lua"];
        assert!(e.deflated() && e.len < e.raw_len / 10, "{e:?}");
        assert_eq!(e.raw_len, text.len() as u64);
        assert!(!a.index.entries["/noise.bin"].deflated(), "incompressible data is stored");
        assert!(!a.index.entries["/tiny.txt"].deflated());
        assert_eq!(&*a.get("scripts/a.lua").unwrap(), &text[..]);
        assert_eq!(&*a.get("noise.bin").unwrap(), &noise[..]);
        // Deterministic output.
        let mut w2 = GvpkWriter::compressed();
        w2.add("tiny.txt", b"hi".to_vec()).unwrap();
        w2.add("noise.bin", noise).unwrap();
        w2.add("scripts/a.lua", text).unwrap();
        w2.add("package.toml", b"[package]\nid=\"p\"\nversion=\"1.0.0\"\n".to_vec()).unwrap();
        assert_eq!(w2.finish().unwrap(), bytes);
    }

    #[test]
    fn inflate_never_exceeds_what_the_index_announces() {
        let raw = vec![7u8; 10_000];
        let c = miniz_oxide::deflate::compress_to_vec(&raw, 9);
        assert_eq!(unpack(c.clone(), None, Some(10_000)).unwrap(), raw);
        assert!(unpack(c.clone(), None, Some(9_999)).unwrap_err().contains("corrupt deflate"), "longer stream than announced");
        assert!(unpack(c.clone(), None, Some(10_001)).unwrap_err().contains("gave 10000"), "shorter stream than announced");
        assert!(unpack(vec![0xff; 16], None, Some(100)).is_err(), "garbage");
        assert!(unpack(c, None, Some(MAX_INFLATED_LEN + 1)).unwrap_err().contains("limit"));
    }

    /// v1 archives cannot carry flags; v2 refuses ratios DEFLATE cannot reach.
    #[test]
    fn index_refuses_impossible_entries() {
        let mut w = GvpkWriter::compressed();
        w.add("package.toml", b"[package]\nid=\"p\"\nversion=\"1.0.0\"\n".to_vec()).unwrap();
        w.add("a.txt", vec![b'a'; 5000]).unwrap();
        let good = w.finish().unwrap();
        let h = GvpkHeader::parse(&good).unwrap();
        let idx = h.index_offset as usize;
        // Patch a.txt's raw_len (first entry: u32 count, u16 len, "a.txt", offset, len, raw_len).
        let raw_at = idx + 4 + 2 + 5 + 16;
        let fix = |b: &mut Vec<u8>| {
            let h = GvpkHeader::parse(b).unwrap();
            let ih = fnv1a(&b[h.index_offset as usize..]);
            b[24..32].copy_from_slice(&ih.to_le_bytes());
        };
        let mut bad = good.clone();
        bad[raw_at..raw_at + 8].copy_from_slice(&(u64::MAX / 2).to_le_bytes());
        fix(&mut bad);
        assert!(GvpkArchive::from_bytes(bad).unwrap_err().contains("claims to inflate"));
        let mut bad = good.clone();
        bad[4..8].copy_from_slice(&3u32.to_le_bytes());
        assert!(GvpkArchive::from_bytes(bad).unwrap_err().contains("version 3"));
    }
}
