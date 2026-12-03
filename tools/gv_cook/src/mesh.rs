//! GLB bodies → `gv_assets::MeshData` (metres, engine axes): weld/dedupe, normals, meshopt LODs,
//! vertex-cache and vertex-fetch ordering, validation.
//!
//! SolidCraft splits vertices at creases (sharp edges) and tessellates planar faces densely.
//! Vertices are deduplicated on exact (position, normal) bits; LODs are produced by meshopt's
//! simplifier on the crease-split index buffer (it keeps attribute seams, i.e. sharp edges) with
//! an *absolute* error in metres. LOD0 itself is usually simplified with a tiny error (0.01 mm by
//! default), which removes the planar-face interior vertices without visible change.
use crate::glb::GlbBody;
use crate::{CookError, Result};
use gv_assets::{MeshData, SubMesh, Vertex};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq)]
pub struct MeshSettings {
    /// Target geometric error per LOD, metres. `[0]` is LOD0 (0 = keep the CAD tessellation).
    pub lod_errors: Vec<f64>,
    /// A LOD is kept only if it has at most this fraction of the previous LOD's triangles.
    pub min_reduction: f64,
    /// Material key for every submesh; `None` = the GLB material names (SolidCraft appearance).
    pub material: Option<String>,
}
impl Default for MeshSettings {
    fn default() -> Self {
        MeshSettings { lod_errors: vec![1e-5, 1e-4, 4e-4], min_reduction: 0.8, material: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LodInfo {
    pub triangles: usize,
    /// Requested error, m.
    pub target_error: f64,
    /// Error meshopt reports for the result, m.
    pub error: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MeshReport {
    pub input_triangles: usize,
    pub input_vertices: usize,
    pub degenerate_dropped: usize,
    pub vertices: usize,
    pub lods: Vec<LodInfo>,
    pub materials: Vec<String>,
    pub aabb: [[f32; 3]; 2],
    /// LODs dropped because they did not reduce the triangle count enough.
    pub lods_skipped: usize,
}

fn face_normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<[f32; 3]> {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    (l > 1e-30 && l.is_finite()).then(|| [(n[0] / l) as f32, (n[1] / l) as f32, (n[2] / l) as f32])
}

fn key(v: &Vertex) -> [u32; 6] {
    let z = |x: f32| if x == 0.0 { 0u32 } else { x.to_bits() }; // -0.0 == 0.0
    [z(v.pos[0]), z(v.pos[1]), z(v.pos[2]), z(v.normal[0]), z(v.normal[1]), z(v.normal[2])]
}

/// Build the cooked mesh of `bodies` (already in engine space).
pub fn build_mesh(bodies: &[&GlbBody], s: &MeshSettings) -> Result<(MeshData, MeshReport)> {
    if s.lod_errors.is_empty() || s.lod_errors.iter().any(|e| !(e.is_finite() && *e >= 0.0)) {
        return Err(
            CookError::new(format!("invalid LOD errors {:?}", s.lod_errors)).hint("mesh.lod_errors_mm = [lod0, lod1, ...], each >= 0")
        );
    }
    let mut rep = MeshReport::default();
    let mut verts: Vec<Vertex> = Vec::new();
    let mut lookup: HashMap<[u32; 6], u32> = HashMap::new();
    let mut groups: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut add = |v: Vertex, verts: &mut Vec<Vertex>| -> u32 {
        *lookup.entry(key(&v)).or_insert_with(|| {
            verts.push(v);
            verts.len() as u32 - 1
        })
    };
    for b in bodies {
        for p in &b.primitives {
            rep.input_triangles += p.indices.len() / 3;
            rep.input_vertices += p.positions.len();
            let mat = s.material.clone().or_else(|| p.material.clone()).unwrap_or_else(|| "default".to_string());
            let normals = p.normals.as_ref().filter(|ns| ns.iter().all(|n| n.iter().any(|x| *x != 0.0)));
            let out = groups.entry(mat).or_default();
            for t in p.indices.chunks_exact(3) {
                let c = [p.positions[t[0] as usize], p.positions[t[1] as usize], p.positions[t[2] as usize]];
                let pos = c.map(|q| [q[0] as f32, q[1] as f32, q[2] as f32]);
                let fpos = pos.map(|q| [q[0] as f64, q[1] as f64, q[2] as f64]);
                let Some(fnrm) = face_normal(fpos[0], fpos[1], fpos[2]) else {
                    rep.degenerate_dropped += 1;
                    continue;
                };
                let tri: [u32; 3] = std::array::from_fn(|k| {
                    let normal = normals.map_or(fnrm, |ns| ns[t[k] as usize]);
                    add(Vertex { pos: pos[k], normal }, &mut verts)
                });
                if tri[0] == tri[1] || tri[1] == tri[2] || tri[0] == tri[2] {
                    rep.degenerate_dropped += 1;
                    continue;
                }
                out.extend_from_slice(&tri);
            }
        }
    }
    groups.retain(|_, ix| !ix.is_empty());
    if groups.is_empty() {
        return Err(
            CookError::new("no triangles to build a mesh from").hint("check the cook.toml `bodies` list against the design's bodies")
        );
    }
    let vb: Vec<u8> = verts.iter().flat_map(|v| v.pos.iter().flat_map(|x| x.to_le_bytes())).collect();
    let adapter = meshopt::VertexDataAdapter::new(&vb, 12, 0).map_err(|e| CookError::new(format!("meshopt adapter: {e:?}")))?;
    let opts = meshopt::SimplifyOptions::ErrorAbsolute;
    // per LOD, per group indices
    let mut lods: Vec<(Vec<Vec<u32>>, LodInfo)> = Vec::new();
    let full: Vec<Vec<u32>> = groups.values().cloned().collect();
    let mut base: Vec<Vec<u32>> = Vec::new();
    for (li, &target) in s.lod_errors.iter().enumerate() {
        let src: &Vec<Vec<u32>> = if li == 0 { &full } else { &base };
        let mut err_max = 0.0f32;
        let lod: Vec<Vec<u32>> = src
            .iter()
            .map(|ix| {
                if target == 0.0 {
                    return ix.clone();
                }
                let mut e = 0.0f32;
                let out = meshopt::simplify(ix, &adapter, 0, target as f32, opts, Some(&mut e));
                err_max = err_max.max(e);
                if out.is_empty() { ix.clone() } else { out }
            })
            .collect();
        let tris: usize = lod.iter().map(|ix| ix.len() / 3).sum();
        if li > 0 {
            let prev = lods.last().map_or(usize::MAX, |l| l.1.triangles);
            if tris as f64 > s.min_reduction * prev as f64 {
                rep.lods_skipped = s.lod_errors.len() - li;
                break;
            }
        } else {
            base = lod.clone();
        }
        lods.push((lod, LodInfo { triangles: tris, target_error: target, error: err_max as f64 }));
    }
    let names: Vec<String> = groups.keys().cloned().collect();
    let mut indices: Vec<u32> = Vec::new();
    let mut lod_subs: Vec<Vec<SubMesh>> = Vec::new();
    for (lod, info) in &lods {
        let mut subs = Vec::new();
        for (ix, name) in lod.iter().zip(&names) {
            let opt = meshopt::optimize_vertex_cache(ix, verts.len());
            subs.push(SubMesh { first_index: indices.len() as u32, index_count: opt.len() as u32, material: name.clone() });
            indices.extend(opt);
        }
        lod_subs.push(subs);
        rep.lods.push(info.clone());
    }
    let vertices = meshopt::optimize_vertex_fetch(&mut indices, &verts);
    let mut mesh = MeshData { vertices, indices, lods: lod_subs, aabb: [[0.0; 3]; 2] };
    mesh.compute_aabb();
    mesh.validate().map_err(|e| CookError::new(format!("cooked mesh failed validation: {e}")))?;
    rep.vertices = mesh.vertices.len();
    rep.materials = names;
    rep.aabb = mesh.aabb;
    Ok((mesh, rep))
}

/// Closed-mesh mass integrals of world triangles (divergence theorem), per unit density:
/// volume (m³), centre of mass, and ∫(x²+y²) dV about the origin (for inertia about engine Z).
pub fn volume_integrals(tris: impl Iterator<Item = [[f64; 3]; 3]>) -> (f64, [f64; 3], f64) {
    let (mut v, mut m1, mut jz) = (0.0, [0.0; 3], 0.0);
    for [a, b, c] in tris {
        // signed tetrahedron (0, a, b, c)
        let d = a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]);
        v += d / 6.0;
        for k in 0..3 {
            m1[k] += d / 24.0 * (a[k] + b[k] + c[k]);
        }
        let sq = |k: usize| a[k] * a[k] + b[k] * b[k] + c[k] * c[k] + a[k] * b[k] + a[k] * c[k] + b[k] * c[k];
        jz += d / 60.0 * (sq(0) + sq(1));
    }
    let com = if v.abs() > 0.0 { [m1[0] / v, m1[1] / v, m1[2] / v] } else { [0.0; 3] };
    (v, com, jz)
}
