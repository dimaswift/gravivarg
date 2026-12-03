//! Minimal binary glTF (GLB) reader/writer for the cooker.
//!
//! Reads what SolidCraft (and any conformant exporter) writes: triangle primitives with POSITION,
//! optional NORMAL and u8/u16/u32 (or no) indices, node hierarchies with TRS or matrix transforms.
//! Node transforms are composed in **f64** from the JSON numbers, and the rotation/scale part of
//! every matrix is snapped to exact values near 0, ±0.5 and ±1 (rotation noise), so
//! SolidCraft's root node `rot(-90° X)·scale(0.001)` maps CAD millimetres to engine metres exactly:
//! `engine = (x_cad, z_cad, -y_cad) / 1000` (docs/ARCHITECTURE.md §5).
//!
//! The writer ([`write_glb`]) produces small GLBs for tests and tools.
use crate::{CookError, Result};
use serde_json::{Value, json};

/// Column-major 4x4 (glTF convention), f64.
pub type Mat4 = [[f64; 4]; 4];
pub const IDENTITY: Mat4 = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.], [0., 0., 0., 1.]];

/// One mesh node (= one CAD body) in engine space.
#[derive(Clone, Debug, PartialEq)]
pub struct GlbBody {
    /// Node name (SolidCraft: the body name, verbatim).
    pub name: String,
    /// `/`-joined node names from the scene root.
    pub path: String,
    /// Material name per primitive range (SolidCraft: the appearance name), `None` if unnamed.
    pub primitives: Vec<GlbPrimitive>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlbPrimitive {
    pub material: Option<String>,
    /// World (engine) positions, metres, f64 (computed from the f32 source in f64).
    pub positions: Vec<[f64; 3]>,
    /// World normals (unit) if the primitive has NORMAL.
    pub normals: Option<Vec<[f32; 3]>>,
    /// Triangle list (indices into `positions`).
    pub indices: Vec<u32>,
}

impl GlbBody {
    pub fn triangle_count(&self) -> usize {
        self.primitives.iter().map(|p| p.indices.len() / 3).sum()
    }
    /// All triangles as world-space f64 corner triples.
    pub fn triangles(&self) -> impl Iterator<Item = [[f64; 3]; 3]> + '_ {
        self.primitives.iter().flat_map(|p| {
            p.indices.chunks_exact(3).map(move |t| [p.positions[t[0] as usize], p.positions[t[1] as usize], p.positions[t[2] as usize]])
        })
    }
}

fn err(msg: impl Into<String>) -> CookError {
    CookError::new(msg)
        .hint("the file is not a valid binary glTF 2.0 (GLB); re-export it from SolidCraft (`file.export {format: \"glb\"}`)")
}

fn u32_at(b: &[u8], off: usize) -> Result<u32> {
    b.get(off..off + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| err("GLB truncated"))
}

/// Split a GLB into its JSON document and BIN chunk.
pub fn split_glb(bytes: &[u8]) -> Result<(Value, Vec<u8>)> {
    if bytes.len() < 12 || &bytes[0..4] != b"glTF" {
        return Err(err("not a GLB file (missing 'glTF' magic)"));
    }
    let version = u32_at(bytes, 4)?;
    if version != 2 {
        return Err(err(format!("unsupported glTF container version {version} (expected 2)")));
    }
    let total = (u32_at(bytes, 8)? as usize).min(bytes.len());
    let mut off = 12;
    let (mut json, mut bin) = (None, Vec::new());
    while off + 8 <= total {
        let len = u32_at(bytes, off)? as usize;
        let kind = u32_at(bytes, off + 4)?;
        let data = bytes.get(off + 8..off + 8 + len).ok_or_else(|| err("GLB chunk runs past the end of the file"))?;
        match kind {
            0x4E4F_534A => json = Some(serde_json::from_slice::<Value>(data).map_err(|e| err(format!("GLB JSON chunk: {e}")))?),
            0x004E_4942 => bin = data.to_vec(),
            _ => {}
        }
        off += 8 + len.div_ceil(4) * 4;
    }
    Ok((json.ok_or_else(|| err("GLB has no JSON chunk"))?, bin))
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}
fn nums<const N: usize>(v: Option<&Value>) -> Result<Option<[f64; N]>> {
    let Some(v) = v else { return Ok(None) };
    let a = v.as_array().ok_or_else(|| err("node transform is not an array"))?;
    if a.len() != N {
        return Err(err(format!("node transform has {} numbers, expected {N}", a.len())));
    }
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(a) {
        *o = num(x).filter(|x| x.is_finite()).ok_or_else(|| err("node transform has a non-number"))?;
    }
    Ok(Some(out))
}

/// Snap rotation entries that are within 1e-9 of 0, ±0.5 or ±1 so axis-aligned rotations are exact.
/// (Scales are used as written: JSON `0.001` parses to the f64 nearest 0.001.)
fn snap(x: f64) -> f64 {
    for t in [0.0, 0.5, -0.5, 1.0, -1.0] {
        if (x - t).abs() < 1e-9 {
            return t;
        }
    }
    x
}

pub fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut r = [[0.0; 4]; 4];
    for (c, rc) in r.iter_mut().enumerate() {
        for (row, v) in rc.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][row] * b[c][k]).sum();
        }
    }
    r
}

/// Local matrix of a glTF node (matrix, or T·R·S), snapped.
pub fn node_matrix(node: &Value) -> Result<Mat4> {
    if let Some(m) = nums::<16>(node.get("matrix"))? {
        let mut out = [[0.0; 4]; 4];
        for c in 0..4 {
            for r in 0..4 {
                out[c][r] = if r < 3 && c < 3 { snap(m[c * 4 + r]) } else { m[c * 4 + r] };
            }
        }
        return Ok(out);
    }
    let t = nums::<3>(node.get("translation"))?.unwrap_or([0.0; 3]);
    let q = nums::<4>(node.get("rotation"))?.unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let s = nums::<3>(node.get("scale"))?.unwrap_or([1.0; 3]);
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n < 1e-12 {
        return Err(err("node rotation quaternion has zero length"));
    }
    let (x, y, z, w) = (q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    // Rotation matrix, columns.
    let rot = [
        [1. - 2. * (y * y + z * z), 2. * (x * y + z * w), 2. * (x * z - y * w)],
        [2. * (x * y - z * w), 1. - 2. * (x * x + z * z), 2. * (y * z + x * w)],
        [2. * (x * z + y * w), 2. * (y * z - x * w), 1. - 2. * (x * x + y * y)],
    ];
    let mut m = [[0.0; 4]; 4];
    for c in 0..3 {
        for r in 0..3 {
            m[c][r] = snap(rot[c][r]) * s[c];
        }
    }
    m[3] = [t[0], t[1], t[2], 1.0];
    Ok(m)
}

pub fn xform_point(m: &Mat4, p: [f64; 3]) -> [f64; 3] {
    let mut o = [0.0; 3];
    for (r, v) in o.iter_mut().enumerate() {
        *v = m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    }
    o
}

/// Normal transform: inverse-transpose of the 3x3 part (via the cofactor matrix), normalised.
fn normal_matrix(m: &Mat4) -> [[f64; 3]; 3] {
    let a = |r: usize, c: usize| m[c][r];
    // cofactor matrix C (C^T / det = inverse; inverse^T = C / det; normalise later, keep sign of det)
    let mut cof = [[0.0; 3]; 3];
    for (r, row) in cof.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
            let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
            *v = a(r1, c1) * a(r2, c2) - a(r1, c2) * a(r2, c1);
        }
    }
    let det = a(0, 0) * cof[0][0] + a(0, 1) * cof[0][1] + a(0, 2) * cof[0][2];
    if det < 0.0 {
        for row in cof.iter_mut() {
            for v in row.iter_mut() {
                *v = -*v;
            }
        }
    }
    cof // row-major: n' = cof · n
}

struct Accessor<'a> {
    data: &'a [u8],
    count: usize,
    comps: usize,
    ctype: u64,
    stride: usize,
    normalized: bool,
}

fn accessor<'a>(doc: &Value, bin: &'a [u8], idx: u64) -> Result<Accessor<'a>> {
    let a = doc["accessors"].get(idx as usize).ok_or_else(|| err(format!("accessor {idx} missing")))?;
    if a.get("sparse").is_some() {
        return Err(err(format!("accessor {idx} is sparse (not supported)")));
    }
    let count = a["count"].as_u64().ok_or_else(|| err(format!("accessor {idx} has no count")))? as usize;
    let comps = match a["type"].as_str() {
        Some("SCALAR") => 1,
        Some("VEC2") => 2,
        Some("VEC3") => 3,
        Some("VEC4") => 4,
        t => return Err(err(format!("accessor {idx}: unsupported type {t:?}"))),
    };
    let ctype = a["componentType"].as_u64().unwrap_or(0);
    let csize = match ctype {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        c => return Err(err(format!("accessor {idx}: unsupported componentType {c}"))),
    };
    let bv_idx = a["bufferView"].as_u64().ok_or_else(|| err(format!("accessor {idx} has no bufferView")))?;
    let bv = doc["bufferViews"].get(bv_idx as usize).ok_or_else(|| err(format!("bufferView {bv_idx} missing")))?;
    if bv["buffer"].as_u64().unwrap_or(0) != 0 {
        return Err(err("only the GLB's embedded buffer 0 is supported"));
    }
    let bv_off = bv["byteOffset"].as_u64().unwrap_or(0) as usize;
    let acc_off = a["byteOffset"].as_u64().unwrap_or(0) as usize;
    let len = bv["byteLength"].as_u64().unwrap_or(0) as usize;
    let stride = bv["byteStride"].as_u64().map(|s| s as usize).unwrap_or(csize * comps);
    let need = if count == 0 { 0 } else { (count - 1) * stride + csize * comps };
    let view = bin.get(bv_off..bv_off.saturating_add(len)).ok_or_else(|| err(format!("bufferView {bv_idx} runs past the BIN chunk")))?;
    let data = view.get(acc_off..acc_off.saturating_add(need)).ok_or_else(|| err(format!("accessor {idx} runs past its bufferView")))?;
    Ok(Accessor { data, count, comps, ctype, stride, normalized: a["normalized"].as_bool().unwrap_or(false) })
}

impl Accessor<'_> {
    fn get(&self, i: usize, c: usize) -> f64 {
        let o = i * self.stride;
        let d = self.data;
        match self.ctype {
            5126 => {
                let p = o + c * 4;
                f32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as f64
            }
            5125 => {
                let p = o + c * 4;
                u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as f64
            }
            5123 => {
                let p = o + c * 2;
                let v = u16::from_le_bytes([d[p], d[p + 1]]) as f64;
                if self.normalized { v / 65535.0 } else { v }
            }
            5122 => {
                let p = o + c * 2;
                let v = i16::from_le_bytes([d[p], d[p + 1]]) as f64;
                if self.normalized { (v / 32767.0).max(-1.0) } else { v }
            }
            5121 => {
                let v = d[o + c] as f64;
                if self.normalized { v / 255.0 } else { v }
            }
            _ => {
                let v = d[o + c] as i8 as f64;
                if self.normalized { (v / 127.0).max(-1.0) } else { v }
            }
        }
    }
    fn vec3(&self) -> Result<Vec<[f64; 3]>> {
        if self.comps != 3 {
            return Err(err("POSITION/NORMAL accessor is not VEC3"));
        }
        Ok((0..self.count).map(|i| [self.get(i, 0), self.get(i, 1), self.get(i, 2)]).collect())
    }
    fn indices(&self) -> Result<Vec<u32>> {
        if self.comps != 1 || !matches!(self.ctype, 5121 | 5123 | 5125) {
            return Err(err("index accessor must be SCALAR u8/u16/u32"));
        }
        Ok((0..self.count).map(|i| self.get(i, 0) as u32).collect())
    }
}

/// Parse a GLB into bodies (mesh nodes) with world transforms applied (engine space for
/// SolidCraft exports). Bodies come in scene traversal order (deterministic).
pub fn read_glb(bytes: &[u8]) -> Result<Vec<GlbBody>> {
    let (doc, bin) = split_glb(bytes)?;
    let scene_idx = doc["scene"].as_u64().unwrap_or(0) as usize;
    let roots: Vec<u64> = match doc["scenes"].get(scene_idx) {
        Some(s) => s["nodes"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default(),
        // No scenes: every node that is nobody's child is a root.
        None => {
            let n = doc["nodes"].as_array().map_or(0, Vec::len) as u64;
            let mut is_child = vec![false; n as usize];
            for node in doc["nodes"].as_array().into_iter().flatten() {
                for c in node["children"].as_array().into_iter().flatten().filter_map(Value::as_u64) {
                    if let Some(f) = is_child.get_mut(c as usize) {
                        *f = true;
                    }
                }
            }
            (0..n).filter(|&i| !is_child[i as usize]).collect()
        }
    };
    let mut out = Vec::new();
    let mut stack: Vec<(u64, Mat4, String, usize)> = roots.iter().rev().map(|&r| (r, IDENTITY, String::new(), 0)).collect();
    while let Some((ni, parent, ppath, depth)) = stack.pop() {
        if depth > 64 {
            return Err(err("node hierarchy deeper than 64 (cycle?)"));
        }
        let node = doc["nodes"].get(ni as usize).ok_or_else(|| err(format!("node {ni} missing")))?;
        let world = mat_mul(&parent, &node_matrix(node)?);
        let name = node["name"].as_str().map(str::to_string).unwrap_or_else(|| format!("node{ni}"));
        let path = if ppath.is_empty() { name.clone() } else { format!("{ppath}/{name}") };
        if let Some(mi) = node["mesh"].as_u64() {
            let mesh = doc["meshes"].get(mi as usize).ok_or_else(|| err(format!("mesh {mi} missing")))?;
            let nm = normal_matrix(&world);
            let mut prims = Vec::new();
            for p in mesh["primitives"].as_array().into_iter().flatten() {
                let mode = p["mode"].as_u64().unwrap_or(4);
                if mode != 4 {
                    continue; // points/lines: not geometry we cook
                }
                let attrs = &p["attributes"];
                let pos_i = attrs["POSITION"].as_u64().ok_or_else(|| err(format!("mesh '{name}' primitive without POSITION")))?;
                let positions: Vec<[f64; 3]> = accessor(&doc, &bin, pos_i)?.vec3()?.into_iter().map(|q| xform_point(&world, q)).collect();
                if positions.iter().any(|q| q.iter().any(|x| !x.is_finite())) {
                    return Err(err(format!("mesh '{name}' has non-finite positions")));
                }
                let normals = match attrs["NORMAL"].as_u64() {
                    Some(ni) => {
                        let ns = accessor(&doc, &bin, ni)?.vec3()?;
                        if ns.len() != positions.len() {
                            return Err(err(format!("mesh '{name}': NORMAL count differs from POSITION count")));
                        }
                        Some(
                            ns.into_iter()
                                .map(|n| {
                                    let v = [
                                        nm[0][0] * n[0] + nm[0][1] * n[1] + nm[0][2] * n[2],
                                        nm[1][0] * n[0] + nm[1][1] * n[1] + nm[1][2] * n[2],
                                        nm[2][0] * n[0] + nm[2][1] * n[1] + nm[2][2] * n[2],
                                    ];
                                    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                                    if l > 1e-20 && l.is_finite() {
                                        [(v[0] / l) as f32, (v[1] / l) as f32, (v[2] / l) as f32]
                                    } else {
                                        [0.0, 0.0, 0.0] // recomputed by the mesh builder
                                    }
                                })
                                .collect(),
                        )
                    }
                    None => None,
                };
                let indices = match p["indices"].as_u64() {
                    Some(ii) => accessor(&doc, &bin, ii)?.indices()?,
                    None => (0..positions.len() as u32).collect(),
                };
                if indices.len() % 3 != 0 {
                    return Err(err(format!("mesh '{name}': index count {} is not a multiple of 3", indices.len())));
                }
                if let Some(bad) = indices.iter().find(|&&i| i as usize >= positions.len()) {
                    return Err(err(format!("mesh '{name}': index {bad} out of range ({} vertices)", positions.len())));
                }
                let material = p["material"]
                    .as_u64()
                    .and_then(|m| doc["materials"].get(m as usize))
                    .and_then(|m| m["name"].as_str())
                    .map(str::to_string);
                prims.push(GlbPrimitive { material, positions, normals, indices });
            }
            out.push(GlbBody { name: name.clone(), path: path.clone(), primitives: prims });
        }
        if let Some(ch) = node["children"].as_array() {
            for c in ch.iter().rev().filter_map(Value::as_u64) {
                stack.push((c, world, path.clone(), depth + 1));
            }
        }
    }
    Ok(out)
}

/// A mesh to write with [`write_glb`]: positions in the node's local space.
pub struct WriteMesh<'a> {
    pub name: &'a str,
    pub material: Option<&'a str>,
    pub positions: &'a [[f32; 3]],
    pub normals: Option<&'a [[f32; 3]]>,
    pub indices: &'a [u32],
}

/// Write a GLB with one root node (`root_name`, transform `root` as TRS JSON object fields, e.g.
/// `{"rotation": [...], "scale": [...]}`) whose children are the given meshes. Used by tests and
/// to synthesise SolidCraft-like files (`solidcraft_root()`).
pub fn write_glb(root_name: &str, root: Value, meshes: &[WriteMesh]) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let (mut accessors, mut views, mut gmeshes, mut nodes, mut materials) = (vec![], vec![], vec![], vec![], vec![]);
    let mut root_node = root;
    root_node["name"] = json!(root_name);
    root_node["children"] = json!((1..=meshes.len()).collect::<Vec<_>>());
    nodes.push(root_node);
    let mut push_view = |bin: &mut Vec<u8>, data: Vec<u8>, target: u32| -> usize {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let off = bin.len();
        bin.extend_from_slice(&data);
        views.push(json!({"buffer": 0, "byteOffset": off, "byteLength": data.len(), "target": target}));
        views.len() - 1
    };
    for (mi, m) in meshes.iter().enumerate() {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for p in m.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let pv = push_view(&mut bin, m.positions.iter().flat_map(|p| p.iter().flat_map(|x| x.to_le_bytes())).collect(), 34962);
        accessors.push(json!({"bufferView": pv, "componentType": 5126, "count": m.positions.len(), "type": "VEC3", "min": lo, "max": hi}));
        let mut attrs = json!({"POSITION": accessors.len() - 1});
        if let Some(ns) = m.normals {
            let nv = push_view(&mut bin, ns.iter().flat_map(|p| p.iter().flat_map(|x| x.to_le_bytes())).collect(), 34962);
            accessors.push(json!({"bufferView": nv, "componentType": 5126, "count": ns.len(), "type": "VEC3"}));
            attrs["NORMAL"] = json!(accessors.len() - 1);
        }
        let iv = push_view(&mut bin, m.indices.iter().flat_map(|i| i.to_le_bytes()).collect(), 34963);
        accessors.push(json!({"bufferView": iv, "componentType": 5125, "count": m.indices.len(), "type": "SCALAR"}));
        let mut prim = json!({"attributes": attrs, "indices": accessors.len() - 1});
        if let Some(mat) = m.material {
            materials.push(json!({"name": mat}));
            prim["material"] = json!(materials.len() - 1);
        }
        gmeshes.push(json!({"name": m.name, "primitives": [prim]}));
        nodes.push(json!({"name": m.name, "mesh": mi}));
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let doc = json!({
        "asset": {"version": "2.0", "generator": "gv_cook test writer"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": nodes,
        "meshes": gmeshes,
        "materials": materials,
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len()}],
    });
    let mut js = doc.to_string().into_bytes();
    while !js.len().is_multiple_of(4) {
        js.push(b' ');
    }
    let total = 12 + 8 + js.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(js.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&js);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    out
}

/// The root transform SolidCraft writes: rotation -90° about X (as the f64 quaternion it emits)
/// and scale 0.001 (mm → m).
pub fn solidcraft_root() -> Value {
    json!({"rotation": [-std::f64::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f64::consts::FRAC_1_SQRT_2], "scale": [0.001, 0.001, 0.001]})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solidcraft_root_is_exact_axis_swap() {
        let m = mat_mul(&IDENTITY, &node_matrix(&solidcraft_root()).unwrap());
        // engine = (x, z, -y) / 1000 exactly
        assert_eq!(xform_point(&m, [30.0, 5.0, 40.0]), [0.03, 0.04, -0.005]);
        assert_eq!(xform_point(&m, [-12.0, -11.0, 20.0]), [-0.012, 0.02, 0.011]);
        // the f32-rounded quaternion SolidCraft might also write snaps the same way
        let q = -0.70710677f32 as f64;
        let s = 0.001f32 as f64;
        let m2 = node_matrix(&json!({"rotation": [q, 0.0, 0.0, -q], "scale": [s, s, s]})).unwrap();
        assert_eq!(xform_point(&m2, [1000.0, 0.0, 0.0])[0], 1000.0 * s); // scale stays as written
        assert_eq!(xform_point(&m2, [0.0, 1.0, 0.0])[1], 0.0);
    }

    #[test]
    fn roundtrip_and_errors() {
        let pos = [[0.0f32, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 0.0, 10.0]];
        let glb = write_glb(
            "r",
            solidcraft_root(),
            &[WriteMesh { name: "Tri", material: Some("pm/x"), positions: &pos, normals: None, indices: &[0, 1, 2] }],
        );
        let bodies = read_glb(&glb).unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0].name, "Tri");
        assert_eq!(bodies[0].path, "r/Tri");
        assert_eq!(bodies[0].primitives[0].material.as_deref(), Some("pm/x"));
        assert_eq!(bodies[0].primitives[0].positions[2], [0.0, 0.01, 0.0]);
        assert!(read_glb(b"nope").is_err());
        assert!(read_glb(&glb[..40]).is_err());
        let mut bad = glb.clone();
        bad[4] = 1;
        assert!(read_glb(&bad).is_err());
    }
}
