//! # gv_cook — SolidCraft designs → cooked engine assets
//!
//! Native-only tool (never built for wasm). Pipeline per part (docs/systems/cooking.md):
//!
//! ```text
//! packages/<pkg>/src/parts/<name>.sc + <name>.cook.toml
//!   └─ solidcraft-cli run <generated script> --in <name>.sc --param … --results --json-out
//!        → model.glb (bodies, mm, root node = rot(-90° X)·scale(0.001)) + results.json (CAD data)
//!   └─ glb      : parse, apply node transforms in f64 with exact axis snapping (engine = glTF space)
//!   └─ mesh     : weld, normals, meshopt LODs, vertex cache/fetch order → MeshData → .gvmesh
//!   └─ collider : silhouette union (i_overlay) → exact arcs (holes circumscribed, never shrink)
//!                 → convex decomposition (i_triangle) → Collider2D → .gvcol
//!   └─ mass     : CAD volume/COM/inertia (or closed-mesh integrals, or the 2D polygon) + density
//!   └─ anchors  : hole centres named after the CAD features that cut them, plus cook.toml points
//!   └─ part     : PartDef → <name>.part.json (with provenance + hashes in `source`)
//!   └─ prefab   : prefabs/parts/<name>.prefab.json (Transform2D, Visual, RigidBody, Collider,
//!                 MassProps; vars x/y/rot/z/kind/layer/mask/name; anchors), from the part.json
//! ```
//!
//! Everything below the CLI is deterministic: the same GLB + results JSON + settings give
//! byte-identical outputs (tested), so cooked files can be committed and checked (`gv_cook check`).
pub mod cad;
pub mod collider;
pub mod config;
pub mod convert;
pub mod cook;
pub mod geom;
pub mod glb;
pub mod inspect;
pub mod mass;
pub mod mesh;
pub mod prefab;
pub mod raster;

use std::fmt;

/// Tool version (provenance in `part.json`).
pub const GV_COOK_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Bump when converter output changes for the same inputs: every part is then re-cooked and
/// `gv_cook check` reports cooked assets as stale until they are.
/// History: 2 = part.json `source.material_params` (PBR factors of the CAD appearances).
pub const CONVERTER_VERSION: &str = "gv_cook-converter/2";

/// Error with an actionable hint (printed as `error: … / hint: …`). Never a panic.
#[derive(Debug, Clone, PartialEq)]
pub struct CookError {
    pub message: String,
    pub hint: Option<String>,
}

impl CookError {
    pub fn new(message: impl Into<String>) -> Self {
        CookError { message: message.into(), hint: None }
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    /// Prefix the message with context ("spur_gear: …").
    pub fn context(mut self, ctx: impl fmt::Display) -> Self {
        self.message = format!("{ctx}: {}", self.message);
        self
    }
}

impl fmt::Display for CookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        if let Some(h) = &self.hint {
            write!(f, "\n  hint: {h}")?;
        }
        Ok(())
    }
}
impl std::error::Error for CookError {}

pub type Result<T, E = CookError> = std::result::Result<T, E>;

/// Lower-case hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let d = sha2::Sha256::digest(bytes);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// JSON with object keys sorted recursively (independent of serde_json's `preserve_order`),
/// so hashes and written files never depend on insertion order or crate features.
pub fn canonical_json(v: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for k in keys {
                out.insert(k.clone(), canonical_json(&m[k]));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(canonical_json).collect()),
        _ => v.clone(),
    }
}

/// SHA-256 of the canonical compact JSON text of `v`.
pub fn json_hash(v: &serde_json::Value) -> String {
    sha256_hex(canonical_json(v).to_string().as_bytes())
}
