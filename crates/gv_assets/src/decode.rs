//! Decoders: file extension -> [`DecodeKind`] -> [`AssetData`]. Pure functions over bytes, `Send`,
//! so the native IO workers run them off the main thread; on web they run on the main thread
//! under the per-frame decode budget (`AssetsConfig::decode_budget_ms`).
use crate::types::{Collider2D, MeshData, PartDef, decode_collider, decode_mesh};
use serde::Serialize;
use std::sync::Arc;

/// What a file decodes into, chosen by its (lower-case) extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecodeKind {
    /// Everything else (scripts, audio, scenes, prefabs, json, text): raw bytes.
    Bytes,
    /// `.gvmesh` (cooked mesh) -> [`AssetData::Mesh`].
    Mesh,
    /// `.gvcol` (cooked 2D collider) -> [`AssetData::Collider`].
    Collider,
    /// `.part.json` ([`PartDef`]) -> [`AssetData::Part`].
    Part,
    /// `.glb` (SolidCraft / glTF binary) -> [`AssetData::Mesh`] in engine space.
    Glb,
}

impl DecodeKind {
    pub fn for_path(path: &str) -> DecodeKind {
        let l = path.to_ascii_lowercase();
        if l.ends_with(".gvmesh") {
            DecodeKind::Mesh
        } else if l.ends_with(".gvcol") {
            DecodeKind::Collider
        } else if l.ends_with(".part.json") {
            DecodeKind::Part
        } else if l.ends_with(".glb") {
            DecodeKind::Glb
        } else {
            DecodeKind::Bytes
        }
    }
}

/// Decoded asset payload held by the cache. Cheap to clone (`Arc`).
#[derive(Clone, Debug)]
pub enum AssetData {
    Bytes(Arc<[u8]>),
    Mesh(Arc<MeshData>),
    Collider(Arc<Collider2D>),
    Part(Arc<PartDef>),
}

impl AssetData {
    /// `"bytes" | "mesh" | "collider" | "part"`.
    pub fn kind(&self) -> &'static str {
        match self {
            AssetData::Bytes(_) => "bytes",
            AssetData::Mesh(_) => "mesh",
            AssetData::Collider(_) => "collider",
            AssetData::Part(_) => "part",
        }
    }
    /// Approximate heap size in bytes (memory budget accounting).
    pub fn approx_bytes(&self) -> usize {
        match self {
            AssetData::Bytes(b) => b.len(),
            AssetData::Mesh(m) => {
                m.vertices.len() * std::mem::size_of::<crate::types::Vertex>()
                    + m.indices.len() * 4
                    + m.lods.iter().flatten().map(|s| 16 + s.material.len()).sum::<usize>()
            }
            AssetData::Collider(c) => (c.convex_parts.iter().chain(&c.outlines).map(Vec::len).sum::<usize>()) * 8 + 32,
            AssetData::Part(p) => 256 + p.anchors.len() * 32 + p.source.to_string().len(),
        }
    }
}

/// Decode `bytes` as `kind`. Errors are human/agent-readable and name the format.
pub fn decode(kind: DecodeKind, bytes: Vec<u8>) -> Result<AssetData, String> {
    Ok(match kind {
        DecodeKind::Bytes => AssetData::Bytes(bytes.into()),
        DecodeKind::Mesh => AssetData::Mesh(Arc::new(decode_mesh(&bytes)?)),
        DecodeKind::Collider => AssetData::Collider(Arc::new(decode_collider(&bytes)?)),
        DecodeKind::Glb => AssetData::Mesh(Arc::new(crate::glb::decode_glb(&bytes)?)),
        DecodeKind::Part => AssetData::Part(Arc::new(decode_part(&bytes)?)),
    })
}

/// Parse and check a `.part.json`.
pub fn decode_part(bytes: &[u8]) -> Result<PartDef, String> {
    let p: PartDef = serde_json::from_slice(bytes).map_err(|e| format!("part.json: {e}"))?;
    crate::AssetPath::parse(&p.mesh).map_err(|e| format!("part.json mesh: {e}"))?;
    if let Some(c) = &p.collider {
        crate::AssetPath::parse(c).map_err(|e| format!("part.json collider: {e}"))?;
    }
    if p.mass.is_some_and(|m| !(m > 0.0 && m.is_finite())) {
        return Err("part.json: mass must be a positive number (kg)".into());
    }
    Ok(p)
}

/// Decode, turning a decoder panic into an error (a malformed file must never take down an IO
/// worker or the main thread).
pub fn decode_guarded(kind: DecodeKind, bytes: Vec<u8>) -> Result<AssetData, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode(kind, bytes)))
        .unwrap_or_else(|_| Err(format!("{kind:?} decoder panicked (engine bug; file is malformed)")))
}
