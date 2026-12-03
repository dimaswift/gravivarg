//! The save file format (`*.gvsave`).
//!
//! ```text
//! offset   size  field (integers little-endian)
//! 0        6     magic "GVSAVE"
//! 6        2     u16 format version (= 1)
//! 8        4     u32 header_len   (UTF-8 JSON, see SaveHeader)
//! 12       4     u32 thumb_len    (PNG bytes; 0 = no thumbnail)
//! 16       8     u64 snapshot_len (App::snapshot() postcard bytes)
//! 24       H     header JSON
//! 24+H     T     thumbnail PNG
//! 24+H+T   S     snapshot
//! ```
//! The header is JSON so tools (and agents with `head -c`) can read it and new optional fields
//! can be added without a format bump. `state_hash` = FNV-1a 64 of the snapshot bytes (= the
//! saved world's `App::state_hash`), checked on load. Readers only need the first
//! `24 + header_len` bytes for `save.list` / `save.info`.
use serde::{Deserialize, Serialize};

pub const SAVE_MAGIC: &[u8; 6] = b"GVSAVE";
pub const SAVE_FORMAT: u16 = 1;
pub const PREAMBLE_LEN: usize = 24;
/// Sanity limits (a corrupt length must not make us allocate gigabytes). The writer enforces
/// the same limits ([`SaveFile::try_encode`]), so every save it writes can be read back.
pub const MAX_HEADER_LEN: usize = 1 << 20;
pub const MAX_THUMBNAIL_LEN: usize = 4 << 20;
/// Longest save label, in characters (keeps the header far below [`MAX_HEADER_LEN`]).
pub const MAX_LABEL_LEN: usize = 1024;

/// One package the save was made with.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackageRef {
    pub id: String,
    pub version: String,
}

/// Save metadata (JSON in the file).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SaveHeader {
    /// `gv_core::ENGINE_VERSION` of the writer.
    pub engine_version: String,
    /// Loaded packages (load order) when saved.
    pub packages: Vec<PackageRef>,
    /// Simulation tick of the snapshot.
    pub tick: u64,
    /// FNV-1a 64 of the snapshot bytes, 16 hex digits.
    pub state_hash: String,
    /// Wall-clock seconds since the Unix epoch (metadata only, never simulation input).
    pub unix_time: u64,
    /// User/agent label.
    #[serde(default)]
    pub label: String,
    /// "manual" or "autosave".
    #[serde(default = "manual")]
    pub kind: String,
    /// Live entities when saved (for listings).
    #[serde(default)]
    pub entities: u64,
}
fn manual() -> String {
    "manual".into()
}

/// Lengths from the fixed preamble.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preamble {
    pub format: u16,
    pub header_len: usize,
    pub thumb_len: usize,
    pub snapshot_len: u64,
}
impl Preamble {
    /// Total file size this preamble announces.
    pub fn total_len(&self) -> u64 {
        (PREAMBLE_LEN as u64 + self.header_len as u64 + self.thumb_len as u64).saturating_add(self.snapshot_len)
    }
}

/// A decoded save file.
#[derive(Clone, Debug, PartialEq)]
pub struct SaveFile {
    pub header: SaveHeader,
    pub thumbnail: Option<Vec<u8>>,
    pub snapshot: Vec<u8>,
}

/// Why a file is not a usable save.
#[derive(Clone, Debug, PartialEq)]
pub struct FormatError(pub String);
impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn parse_preamble(b: &[u8]) -> Result<Preamble, FormatError> {
    if b.len() < PREAMBLE_LEN {
        return Err(FormatError(format!("file too short ({} bytes) for a save", b.len())));
    }
    if &b[0..6] != SAVE_MAGIC {
        return Err(FormatError("not a gravivarg save (bad magic, expected \"GVSAVE\")".into()));
    }
    let format = u16::from_le_bytes([b[6], b[7]]);
    if format != SAVE_FORMAT {
        return Err(FormatError(format!("save format {format} is not supported (this engine reads format {SAVE_FORMAT})")));
    }
    let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize;
    let p = Preamble {
        format,
        header_len: u32_at(8),
        thumb_len: u32_at(12),
        snapshot_len: u64::from_le_bytes(b[16..24].try_into().expect("8 bytes")),
    };
    if p.header_len > MAX_HEADER_LEN || p.thumb_len > MAX_THUMBNAIL_LEN {
        return Err(FormatError("corrupt save (header or thumbnail length out of range)".into()));
    }
    Ok(p)
}

/// Header only, from a prefix of the file (at least `24 + header_len` bytes).
pub fn parse_header(b: &[u8]) -> Result<(Preamble, SaveHeader), FormatError> {
    let p = parse_preamble(b)?;
    let end = PREAMBLE_LEN + p.header_len;
    if b.len() < end {
        return Err(FormatError(format!("truncated save header ({} of {end} bytes)", b.len())));
    }
    let h: SaveHeader = serde_json::from_slice(&b[PREAMBLE_LEN..end]).map_err(|e| FormatError(format!("corrupt save header: {e}")))?;
    Ok((p, h))
}

impl SaveFile {
    /// Encode, refusing anything the reader would reject ([`MAX_HEADER_LEN`],
    /// [`MAX_THUMBNAIL_LEN`]): a save that is written can always be loaded.
    pub fn try_encode(&self) -> Result<Vec<u8>, FormatError> {
        let header = serde_json::to_vec(&self.header).map_err(|e| FormatError(format!("save header does not serialize: {e}")))?;
        let thumb: &[u8] = self.thumbnail.as_deref().unwrap_or(&[]);
        if header.len() > MAX_HEADER_LEN {
            return Err(FormatError(format!("save header is {} bytes, the limit is {MAX_HEADER_LEN}", header.len())));
        }
        if thumb.len() > MAX_THUMBNAIL_LEN {
            return Err(FormatError(format!("thumbnail is {} bytes, the limit is {MAX_THUMBNAIL_LEN}", thumb.len())));
        }
        Ok(self.encode_unchecked(header, thumb))
    }

    /// Encode without the size checks (tests that build corrupt files). Prefer
    /// [`SaveFile::try_encode`].
    pub fn encode(&self) -> Vec<u8> {
        let header = serde_json::to_vec(&self.header).unwrap_or_default();
        self.encode_unchecked(header, self.thumbnail.as_deref().unwrap_or(&[]))
    }

    fn encode_unchecked(&self, header: Vec<u8>, thumb: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(PREAMBLE_LEN + header.len() + thumb.len() + self.snapshot.len());
        out.extend(SAVE_MAGIC);
        out.extend(SAVE_FORMAT.to_le_bytes());
        out.extend((header.len() as u32).to_le_bytes());
        out.extend((thumb.len() as u32).to_le_bytes());
        out.extend((self.snapshot.len() as u64).to_le_bytes());
        out.extend(header);
        out.extend(thumb);
        out.extend(&self.snapshot);
        out
    }

    /// Decode and verify (lengths, snapshot hash).
    pub fn decode(b: &[u8]) -> Result<SaveFile, FormatError> {
        let (p, header) = parse_header(b)?;
        if b.len() as u64 != p.total_len() {
            return Err(FormatError(format!("truncated or padded save ({} bytes, expected {})", b.len(), p.total_len())));
        }
        let t0 = PREAMBLE_LEN + p.header_len;
        let s0 = t0 + p.thumb_len;
        let snapshot = b[s0..].to_vec();
        let hash = gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(&snapshot));
        if hash != header.state_hash {
            return Err(FormatError(format!("corrupt save: snapshot hash {hash} != header {}", header.state_hash)));
        }
        let thumbnail = (p.thumb_len > 0).then(|| b[t0..s0].to_vec());
        Ok(SaveFile { header, thumbnail, snapshot })
    }
}

/// PNG signature check for thumbnails.
pub fn is_png(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG\r\n\x1a\n")
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding (thumbnails over the JSON API).
pub fn base64_encode(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let s: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    if !s.len().is_multiple_of(4) {
        return Err("base64 length must be a multiple of 4".into());
    }
    let val = |c: u8| -> Result<u32, String> {
        match c {
            b'A'..=b'Z' => Ok((c - b'A') as u32),
            b'a'..=b'z' => Ok((c - b'a' + 26) as u32),
            b'0'..=b'9' => Ok((c - b'0' + 52) as u32),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 character {:?}", c as char)),
        }
    };
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for (i, q) in s.chunks(4).enumerate() {
        let last = i == s.len() / 4 - 1;
        let pad = q.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return Err("misplaced base64 padding".into());
        }
        let mut n = 0u32;
        for &c in &q[..4 - pad] {
            n = n << 6 | val(c)?;
        }
        n <<= 6 * pad as u32;
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SaveFile {
        let snapshot = vec![1, 2, 3, 4, 5];
        SaveFile {
            header: SaveHeader {
                engine_version: "0.1.0".into(),
                packages: vec![PackageRef { id: "core".into(), version: "0.1.0".into() }],
                tick: 42,
                state_hash: gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(&snapshot)),
                unix_time: 1_700_000_000,
                label: "before the boss".into(),
                kind: "manual".into(),
                entities: 3,
            },
            thumbnail: Some(b"\x89PNG\r\n\x1a\nfake".to_vec()),
            snapshot,
        }
    }

    #[test]
    fn roundtrip_and_corruption() {
        let s = sample();
        let b = s.encode();
        assert_eq!(SaveFile::decode(&b).unwrap(), s);
        let (p, h) = parse_header(&b[..PREAMBLE_LEN + 300.min(b.len() - PREAMBLE_LEN)]).unwrap();
        assert_eq!(h, s.header);
        assert_eq!(p.total_len(), b.len() as u64);
        let no_thumb = SaveFile { thumbnail: None, ..s.clone() };
        assert_eq!(SaveFile::decode(&no_thumb.encode()).unwrap(), no_thumb);

        assert!(SaveFile::decode(&b[..b.len() - 1]).unwrap_err().0.contains("truncated"));
        let mut bad = b.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(SaveFile::decode(&bad).unwrap_err().0.contains("hash"));
        let mut bad = b.clone();
        bad[0] = b'X';
        assert!(SaveFile::decode(&bad).unwrap_err().0.contains("magic"));
        let mut bad = b.clone();
        bad[6] = 9;
        assert!(SaveFile::decode(&bad).unwrap_err().0.contains("format 9"));
        let mut bad = b.clone();
        bad[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(SaveFile::decode(&bad).unwrap_err().0.contains("out of range"));
        assert!(SaveFile::decode(b"GVSAVE").unwrap_err().0.contains("too short"));
        // The writer refuses what the reader would refuse.
        assert_eq!(s.try_encode().unwrap(), b);
        let big_label = SaveFile { header: SaveHeader { label: "x".repeat(MAX_HEADER_LEN), ..s.header.clone() }, ..s.clone() };
        assert!(big_label.try_encode().unwrap_err().0.contains("header"));
        assert!(SaveFile::decode(&big_label.encode()).is_err(), "unchecked encode is unreadable");
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(MAX_THUMBNAIL_LEN + 1, 0);
        let big_thumb = SaveFile { thumbnail: Some(png), ..s.clone() };
        assert!(big_thumb.try_encode().unwrap_err().0.contains("thumbnail"));
        // Unknown header fields are ignored (forward compatible); missing optional ones default.
        let mut hv = serde_json::to_value(&s.header).unwrap();
        hv["future_field"] = serde_json::json!(1);
        hv.as_object_mut().unwrap().remove("label");
        let h2: SaveHeader = serde_json::from_value(hv).unwrap();
        assert_eq!(h2.label, "");
    }

    #[test]
    fn base64() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar", &[0, 255, 128, 7]] {
            let e = base64_encode(data);
            assert_eq!(base64_decode(&e).unwrap(), data);
        }
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert!(base64_decode("Zm9").is_err());
        assert!(base64_decode("Zm=v").is_err());
        assert!(base64_decode("Zm9*").is_err());
    }
}
