//! GVPK: the package archive format (`<id>.gvpk`). Built for random access over HTTP Range
//! requests: read the fixed header, then the index, then individual entries.
//!
//! ```text
//! offset  size  field (all integers little-endian)
//! 0       4     magic "GVPK"
//! 4       4     u32 format version (= 1)
//! 8       8     u64 index_offset
//! 16      8     u64 index_len
//! 24      8     u64 index_hash      FNV-1a 64 of the index bytes
//! 32      ...   entry data, contiguous, in index order
//! index:  u32 count, then per entry (sorted by path, unique):
//!           u16 path_len, path (UTF-8, package-relative, no leading '/', e.g. "meshes/gear.gvmesh"),
//!           u64 offset, u64 len, u64 hash (FNV-1a 64 of the data), u32 flags (0 = stored)
//! ```
//! An archive is a whole package: it must contain `package.toml`. Flags are reserved for
//! per-entry compression (lz4/zstd were verified on wasm; not used yet).
use crate::AssetPath;
use gv_core::snapshot::fnv1a;
use std::collections::BTreeMap;

pub const GVPK_MAGIC: &[u8; 4] = b"GVPK";
pub const GVPK_VERSION: u32 = 1;
pub const HEADER_LEN: u64 = 32;
/// Largest index a header may announce (≈ 1.3 M entries of 48 bytes). The index is read into
/// memory at mount, so a corrupt or hostile header must not be able to ask for gigabytes.
pub const MAX_INDEX_LEN: u64 = 64 << 20;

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
    pub len: u64,
    pub hash: u64,
    pub flags: u32,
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
        if h.version != GVPK_VERSION {
            return Err(format!(
                "gvpk: format version {} is not supported (expected {GVPK_VERSION}); re-pack with this engine's gv_cook",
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
        let n = u32_at(b, 0) as usize;
        let mut o = 4;
        let mut entries = BTreeMap::new();
        for _ in 0..n {
            if o + 2 > b.len() {
                return Err(bad());
            }
            let pl = u16::from_le_bytes([b[o], b[o + 1]]) as usize;
            o += 2;
            if o + pl + 28 > b.len() {
                return Err(bad());
            }
            let path = std::str::from_utf8(&b[o..o + pl]).map_err(|_| "gvpk: entry path is not UTF-8".to_string())?;
            o += pl;
            let e = GvpkEntry { offset: u64_at(b, o), len: u64_at(b, o + 8), hash: u64_at(b, o + 16), flags: u32_at(b, o + 24) };
            o += 28;
            let key = format!("/{path}");
            AssetPath::parse(&key).map_err(|err| format!("gvpk: bad entry path: {err}"))?;
            if e.offset < HEADER_LEN || e.offset.checked_add(e.len).is_none_or(|end| end > h.index_offset) {
                return Err(format!("gvpk: entry '{path}' points outside the data section"));
            }
            if e.flags != 0 {
                return Err(format!("gvpk: entry '{path}' uses unsupported flags {:#x} (compression?)", e.flags));
            }
            if entries.insert(key, e).is_some() {
                return Err(format!("gvpk: duplicate entry '{path}'"));
            }
        }
        Ok(GvpkIndex { entries })
    }
}

/// Builds an archive in memory. Paths are package-relative (`"meshes/a.gvmesh"` or
/// `"/meshes/a.gvmesh"`). Output is deterministic (sorted entries).
#[derive(Default)]
pub struct GvpkWriter {
    files: BTreeMap<String, Vec<u8>>,
}

impl GvpkWriter {
    pub fn new() -> Self {
        Self::default()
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
        let mut out = Vec::with_capacity(HEADER_LEN as usize + data_len + self.files.len() * 48);
        out.resize(HEADER_LEN as usize, 0);
        let mut index = Vec::new();
        index.extend((self.files.len() as u32).to_le_bytes());
        for (path, bytes) in &self.files {
            let p = &path[1..];
            index.extend((p.len() as u16).to_le_bytes());
            index.extend(p.as_bytes());
            index.extend((out.len() as u64).to_le_bytes());
            index.extend((bytes.len() as u64).to_le_bytes());
            index.extend(fnv1a(bytes).to_le_bytes());
            index.extend(0u32.to_le_bytes());
            out.extend(bytes);
        }
        let index_offset = out.len() as u64;
        out[0..4].copy_from_slice(GVPK_MAGIC);
        out[4..8].copy_from_slice(&GVPK_VERSION.to_le_bytes());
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

/// A whole archive held in memory (tests, tools, small mods dropped onto the page).
#[derive(Clone, Debug)]
pub struct GvpkArchive {
    pub index: GvpkIndex,
    bytes: std::sync::Arc<[u8]>,
}

impl GvpkArchive {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<GvpkArchive, String> {
        let h = GvpkHeader::parse(&bytes)?;
        let end = h.index_offset.checked_add(h.index_len).filter(|&e| e <= bytes.len() as u64).ok_or("gvpk: index beyond end of file")?;
        let index = GvpkIndex::parse(&h, &bytes[h.index_offset as usize..end as usize])?;
        Ok(GvpkArchive { index, bytes: bytes.into() })
    }
    /// Entry data by package-relative path (`"/package.toml"` or `"package.toml"`), hash-checked.
    pub fn get(&self, path: &str) -> Result<&[u8], String> {
        let key = crate::package::rel_path(path)?;
        let e = self.index.entries.get(&key).ok_or_else(|| format!("gvpk: no entry '{key}'"))?;
        let b = &self.bytes[e.offset as usize..(e.offset + e.len) as usize];
        if fnv1a(b) != e.hash {
            return Err(format!("gvpk: entry '{key}' hash mismatch (corrupt archive)"));
        }
        Ok(b)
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
        assert_eq!(a.get("meshes/a.bin").unwrap(), &[1, 2, 3]);
        assert_eq!(a.get("/empty.txt").unwrap(), &[] as &[u8]);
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
}
