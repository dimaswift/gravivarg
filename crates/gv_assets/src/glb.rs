//! Minimal binary glTF (`.glb`) mesh import, aimed at SolidCraft exports.
//!
//! SolidCraft writes vertices in CAD millimetres, Z up, and puts the conversion on the root node
//! (rotation -90° about X, scale 0.001). We apply every node transform (matrix or TRS), so the
//! output is in engine space (ARCHITECTURE §5): metres, X right, Y up, Z toward the camera, i.e.
//! `engine = (x_cad, z_cad, -y_cad) / 1000` for a SolidCraft file. Normals are transformed by
//! the inverse-transpose and renormalized; mirrored transforms flip the triangle winding.
//!
//! Supported: POSITION (f32 VEC3), NORMAL (f32 VEC3, optional: flat normals are generated when
//! absent), indices u8/u16/u32 (optional), TRIANGLES mode, embedded BIN chunk, any node
//! hierarchy. Primitives are merged into one mesh with one submesh per material (material
//! `name` is used verbatim as the material key, e.g. `"pm/brushed_steel?tint=#b0b4ba"`; no
//! material -> `"pm/default"`). Nodes or meshes named `col.*`, `collider_*` or `ref_*` are CAD
//! helper bodies (collider proxies / references) and are skipped. Not supported: external
//! buffers (`.gltf` + `.bin`), sparse accessors, quantized attributes, skins, morph targets.
//!
//! All math is f64 with plain IEEE ops (no transcendental functions), so output is bit-identical
//! natively and in wasm. Integers from the JSON (indices, counts, offsets) above `u32::MAX` are
//! rejected the same way on both (never truncated to a 32-bit `usize`), and the decoded output is
//! capped ([`MAX_VERTICES`], [`MAX_INDICES`], [`MAX_WORK`]) so a small file that instances one
//! mesh many times cannot expand into gigabytes.
use crate::MeshData;
use crate::types::{SubMesh, Vertex};
use serde_json::Value;

const MAGIC: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;
/// Material key used for primitives without a material.
pub const DEFAULT_MATERIAL: &str = "pm/default";
/// Most vertices one `.glb` may decode to (all instances together; about 100 MB).
pub const MAX_VERTICES: usize = 1 << 22;
/// Most triangle indices one `.glb` may decode to (all instances together).
pub const MAX_INDICES: usize = 3 << 22;
/// Most accessor elements read while decoding one file (counted per instance), bounding the
/// decode time of files that reference the same accessors over and over.
pub const MAX_WORK: usize = 1 << 25;

/// A glTF integer as `usize`. Values above `u32::MAX` are rejected identically natively and on
/// wasm32 (where `as usize` would silently wrap 2^32 to 0).
fn small(x: u64, what: &dyn Fn() -> String) -> Result<usize, String> {
    u32::try_from(x).map(|v| v as usize).map_err(|_| format!("glb: {} {x} is too large (at most {})", what(), u32::MAX))
}
/// A glTF index used for an array lookup: `None` when it cannot exist (no 32-bit wrapping).
fn lookup(x: u64) -> Option<usize> {
    u32::try_from(x).ok().map(|v| v as usize)
}

type Mat = [f64; 16]; // column-major, like glTF

const IDENTITY: Mat = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut r = [0.0; 16];
    for c in 0..4 {
        for row in 0..4 {
            r[c * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[c * 4 + k]).sum();
        }
    }
    r
}

fn num(v: &Value) -> Result<f64, String> {
    v.as_f64().ok_or_else(|| format!("glb: expected a number, got {v}"))
}
fn nums<const N: usize>(v: &Value, what: &str) -> Result<[f64; N], String> {
    let a = v.as_array().filter(|a| a.len() == N).ok_or_else(|| format!("glb: node {what} must be an array of {N} numbers"))?;
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(a) {
        *o = num(x)?;
    }
    Ok(out)
}

fn node_matrix(node: &Value) -> Result<Mat, String> {
    if let Some(m) = node.get("matrix") {
        return nums::<16>(m, "matrix");
    }
    let t = node.get("translation").map(|v| nums::<3>(v, "translation")).transpose()?.unwrap_or([0.0; 3]);
    let q = node.get("rotation").map(|v| nums::<4>(v, "rotation")).transpose()?.unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let s = node.get("scale").map(|v| nums::<3>(v, "scale")).transpose()?.unwrap_or([1.0; 3]);
    let [x, y, z, w] = q;
    // rotation matrix columns from the unit quaternion
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
        [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
        [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let mut m = IDENTITY;
    for c in 0..3 {
        for row in 0..3 {
            m[c * 4 + row] = r[c][row] * s[c];
        }
    }
    m[12] = t[0];
    m[13] = t[1];
    m[14] = t[2];
    Ok(m)
}

/// Cofactor matrix of the upper-left 3x3 (= det * inverse-transpose) and the determinant.
fn normal_matrix(m: &Mat) -> ([[f64; 3]; 3], f64) {
    let a = |r: usize, c: usize| m[c * 4 + r];
    let mut cof = [[0.0; 3]; 3];
    for (r, row) in cof.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
            let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
            *v = a(r1, c1) * a(r2, c2) - a(r1, c2) * a(r2, c1);
        }
    }
    let det = a(0, 0) * cof[0][0] + a(0, 1) * cof[0][1] + a(0, 2) * cof[0][2];
    (cof, det)
}

fn normalize(v: [f64; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 0.0 && l.is_finite() { [(v[0] / l) as f32, (v[1] / l) as f32, (v[2] / l) as f32] } else { [0.0, 0.0, 1.0] }
}

struct Accessor<'a> {
    count: usize,
    ncomp: usize,
    ctype: u64,
    stride: usize,
    data: &'a [u8],
}

fn accessor<'a>(j: &Value, bin: &'a [u8], idx: &Value) -> Result<Accessor<'a>, String> {
    let i = small(idx.as_u64().ok_or("glb: accessor index must be an integer")?, &|| "accessor index".into())?;
    let a = j["accessors"].get(i).ok_or_else(|| format!("glb: accessor {i} does not exist"))?;
    if a.get("sparse").is_some() {
        return Err(format!("glb: accessor {i} is sparse (not supported)"));
    }
    let count = small(a["count"].as_u64().ok_or_else(|| format!("glb: accessor {i} has no count"))?, &|| format!("accessor {i} count"))?;
    let ctype = a["componentType"].as_u64().unwrap_or(0);
    let csize = match ctype {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        t => return Err(format!("glb: accessor {i} has unsupported componentType {t}")),
    };
    let ncomp = match a["type"].as_str().unwrap_or("") {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        t => return Err(format!("glb: accessor {i} has unsupported type '{t}'")),
    };
    let bv_i = small(a["bufferView"].as_u64().ok_or_else(|| format!("glb: accessor {i} has no bufferView (not supported)"))?, &|| {
        format!("accessor {i} bufferView")
    })?;
    let bv = j["bufferViews"].get(bv_i).ok_or_else(|| format!("glb: bufferView {bv_i} does not exist"))?;
    if bv["buffer"].as_u64().unwrap_or(0) != 0 {
        return Err("glb: only the embedded BIN buffer (buffer 0) is supported".into());
    }
    let view_off = small(bv["byteOffset"].as_u64().unwrap_or(0), &|| format!("bufferView {bv_i} byteOffset"))?;
    let view_len = small(bv["byteLength"].as_u64().ok_or_else(|| format!("glb: bufferView {bv_i} has no byteLength"))?, &|| {
        format!("bufferView {bv_i} byteLength")
    })?;
    let elem = csize * ncomp;
    let stride = match bv["byteStride"].as_u64() {
        Some(s) => small(s, &|| format!("bufferView {bv_i} byteStride"))?,
        None => elem,
    };
    if stride < elem {
        return Err(format!("glb: bufferView {bv_i} byteStride {stride} < element size {elem}"));
    }
    let too_big = || format!("glb: accessor {i} is out of range");
    let acc_off = small(a["byteOffset"].as_u64().unwrap_or(0), &|| format!("accessor {i} byteOffset"))?;
    let start = view_off.checked_add(acc_off).ok_or_else(too_big)?;
    let need = if count == 0 { 0 } else { stride.checked_mul(count - 1).and_then(|n| n.checked_add(elem)).ok_or_else(too_big)? };
    let view_end = view_off.checked_add(view_len).ok_or("glb: bufferView overflow")?;
    if start.checked_add(need).is_none_or(|e| e > view_end || e > bin.len()) {
        return Err(format!("glb: accessor {i} reads past the end of its buffer"));
    }
    Ok(Accessor { count, ncomp, ctype, stride, data: &bin[start..start + need] })
}

impl Accessor<'_> {
    fn vec3_f32(&self, what: &str) -> Result<Vec<[f64; 3]>, String> {
        if self.ctype != 5126 || self.ncomp != 3 {
            return Err(format!("glb: {what} must be float VEC3 (quantized attributes are not supported)"));
        }
        Ok((0..self.count)
            .map(|k| {
                let o = k * self.stride;
                let f = |c: usize| f32::from_le_bytes(self.data[o + c * 4..o + c * 4 + 4].try_into().unwrap()) as f64;
                [f(0), f(1), f(2)]
            })
            .collect())
    }
    fn indices(&self) -> Result<Vec<u32>, String> {
        if self.ncomp != 1 {
            return Err("glb: indices accessor must be SCALAR".into());
        }
        (0..self.count)
            .map(|k| {
                let o = k * self.stride;
                Ok(match self.ctype {
                    5121 => self.data[o] as u32,
                    5123 => u16::from_le_bytes([self.data[o], self.data[o + 1]]) as u32,
                    5125 => u32::from_le_bytes(self.data[o..o + 4].try_into().unwrap()),
                    t => return Err(format!("glb: indices componentType {t} not supported (use u8/u16/u32)")),
                })
            })
            .collect()
    }
}

fn is_helper(name: &str) -> bool {
    name.starts_with("col.") || name.starts_with("collider_") || name.starts_with("ref_")
}

struct Builder {
    vertices: Vec<Vertex>,
    /// (material, triangle indices) in first-appearance order
    groups: Vec<(String, Vec<u32>)>,
    /// Indices emitted so far (all groups).
    index_count: usize,
    /// Accessor elements read so far (see [`MAX_WORK`]).
    work: usize,
}

impl Builder {
    /// Account for reading `n` accessor elements; fails once the file has cost too much.
    fn charge(&mut self, n: usize) -> Result<(), String> {
        self.work = self.work.saturating_add(n);
        if self.work > MAX_WORK {
            return Err(format!(
                "glb: decoding reads more than {MAX_WORK} accessor elements (a mesh instanced too many times?); simplify or split the file"
            ));
        }
        Ok(())
    }
    /// Check that emitting `verts` vertices and `idx` indices stays within the output caps.
    fn room(&mut self, verts: usize, idx: usize) -> Result<(), String> {
        let v = self.vertices.len().saturating_add(verts);
        let i = self.index_count.saturating_add(idx);
        if v > MAX_VERTICES || i > MAX_INDICES {
            return Err(format!(
                "glb: decoded mesh would exceed {MAX_VERTICES} vertices / {MAX_INDICES} indices ({v} / {i} with instancing); simplify or split the file"
            ));
        }
        self.index_count = i;
        Ok(())
    }
    fn group(&mut self, material: String) -> &mut Vec<u32> {
        let i = match self.groups.iter().position(|(m, _)| *m == material) {
            Some(i) => i,
            None => {
                self.groups.push((material, Vec::new()));
                self.groups.len() - 1
            }
        };
        &mut self.groups[i].1
    }
}

fn add_primitive(j: &Value, bin: &[u8], prim: &Value, world: &Mat, out: &mut Builder) -> Result<(), String> {
    if prim["mode"].as_u64().unwrap_or(4) != 4 {
        return Ok(()); // points/lines: not renderable as a solid mesh
    }
    let attrs = &prim["attributes"];
    let pos_acc = attrs.get("POSITION").ok_or("glb: primitive without POSITION")?;
    let pos_a = accessor(j, bin, pos_acc)?;
    out.charge(pos_a.count)?;
    let pos = pos_a.vec3_f32("POSITION")?;
    let nrm = match attrs.get("NORMAL") {
        Some(n) => {
            let a = accessor(j, bin, n)?;
            out.charge(a.count)?;
            Some(a.vec3_f32("NORMAL")?)
        }
        None => None,
    };
    if nrm.as_ref().is_some_and(|n| n.len() != pos.len()) {
        return Err("glb: NORMAL count differs from POSITION count".into());
    }
    let idx = match prim.get("indices") {
        Some(i) => {
            let a = accessor(j, bin, i)?;
            out.charge(a.count)?;
            a.indices()?
        }
        None => (0..pos.len() as u32).collect(),
    };
    if !idx.len().is_multiple_of(3) {
        return Err(format!("glb: triangle primitive has {} indices (not a multiple of 3)", idx.len()));
    }
    if let Some(bad) = idx.iter().find(|&&i| i as usize >= pos.len()) {
        return Err(format!("glb: index {bad} out of range ({} vertices)", pos.len()));
    }
    // Vertices emitted: one per position with normals, one per triangle corner without.
    out.room(if nrm.is_some() { pos.len() } else { idx.len() }, idx.len())?;
    let material = match prim["material"].as_u64() {
        Some(m) => lookup(m)
            .and_then(|m| j["materials"].get(m))
            .and_then(|mt| mt["name"].as_str())
            .map_or_else(|| format!("material_{m}"), str::to_string),
        None => DEFAULT_MATERIAL.to_string(),
    };
    let (cof, det) = normal_matrix(world);
    let flip = det < 0.0;
    let xf = |p: &[f64; 3]| -> [f64; 3] {
        let m = world;
        [
            m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
            m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
            m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
        ]
    };
    let sign = if flip { -1.0 } else { 1.0 };
    let xn = |n: &[f64; 3]| -> [f32; 3] {
        normalize([
            sign * (cof[0][0] * n[0] + cof[0][1] * n[1] + cof[0][2] * n[2]),
            sign * (cof[1][0] * n[0] + cof[1][1] * n[1] + cof[1][2] * n[2]),
            sign * (cof[2][0] * n[0] + cof[2][1] * n[1] + cof[2][2] * n[2]),
        ])
    };
    let wpos: Vec<[f64; 3]> = pos.iter().map(xf).collect();
    let to_f32 = |p: [f64; 3]| [p[0] as f32, p[1] as f32, p[2] as f32];
    match nrm {
        Some(n) => {
            let base = out.vertices.len() as u32;
            out.vertices.extend(wpos.iter().zip(&n).map(|(p, n)| Vertex { pos: to_f32(*p), normal: xn(n) }));
            let g = out.group(material);
            for t in idx.chunks_exact(3) {
                let (a, b, c) = if flip { (t[0], t[2], t[1]) } else { (t[0], t[1], t[2]) };
                g.extend([base + a, base + b, base + c]);
            }
        }
        None => {
            // Flat normals: one vertex per triangle corner.
            let mut tris = Vec::with_capacity(idx.len());
            for t in idx.chunks_exact(3) {
                let (a, b, c) = if flip { (t[0], t[2], t[1]) } else { (t[0], t[1], t[2]) };
                let (pa, pb, pc) = (wpos[a as usize], wpos[b as usize], wpos[c as usize]);
                let u = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
                let v = [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]];
                let fnrm = normalize([u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]);
                let base = out.vertices.len() as u32;
                for p in [pa, pb, pc] {
                    out.vertices.push(Vertex { pos: to_f32(p), normal: fnrm });
                }
                tris.extend([base, base + 1, base + 2]);
            }
            out.group(material).extend(tris);
        }
    }
    Ok(())
}

/// Decode a `.glb` file into an engine-space [`MeshData`] (one LOD, one submesh per material).
pub fn decode_glb(b: &[u8]) -> Result<MeshData, String> {
    if b.len() < 20 {
        return Err("glb: file too short".into());
    }
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    if u32_at(0) != MAGIC {
        return Err("glb: bad magic (not a binary glTF file; .gltf + .bin is not supported, export .glb)".into());
    }
    if u32_at(4) != 2 {
        return Err(format!("glb: glTF version {} not supported (expected 2)", u32_at(4)));
    }
    let total = (u32_at(8) as usize).min(b.len());
    let mut json: Option<&[u8]> = None;
    let mut bin: &[u8] = &[];
    let mut o = 12;
    while o + 8 <= total {
        let len = u32_at(o) as usize;
        let ty = u32_at(o + 4);
        // Checked: on wasm32 `o + 8 + len` can overflow a 32-bit usize.
        let end = (o + 8).checked_add(len).filter(|&e| e <= b.len()).ok_or("glb: chunk extends past end of file")?;
        let body = &b[o + 8..end];
        match ty {
            CHUNK_JSON if json.is_none() => json = Some(body),
            CHUNK_BIN if bin.is_empty() => bin = body,
            _ => {}
        }
        o = end.saturating_add((4 - len % 4) % 4);
    }
    let j: Value = serde_json::from_slice(json.ok_or("glb: missing JSON chunk")?).map_err(|e| format!("glb: bad JSON chunk: {e}"))?;
    if j["buffers"].as_array().is_some_and(|bs| bs.iter().any(|b| b.get("uri").is_some())) {
        return Err("glb: external buffer URIs are not supported (export a self-contained .glb)".into());
    }
    let nodes = j["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    // Root nodes: the default scene's, else every node that is nobody's child.
    // Node indices stay u64 until looked up, so an index of 2^32 is "missing" on every platform.
    let roots: Vec<u64> = match lookup(j["scene"].as_u64().unwrap_or(0)).and_then(|s| j["scenes"].get(s)) {
        Some(sc) => sc["nodes"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default(),
        None => {
            let children: std::collections::BTreeSet<u64> =
                nodes.iter().flat_map(|n| n["children"].as_array().into_iter().flatten().filter_map(Value::as_u64)).collect();
            (0..nodes.len() as u64).filter(|i| !children.contains(i)).collect()
        }
    };
    let mut out = Builder { vertices: Vec::new(), groups: Vec::new(), index_count: 0, work: 0 };
    let mut stack: Vec<(u64, Mat, usize)> = roots.into_iter().rev().map(|r| (r, IDENTITY, 0)).collect();
    let mut visits = 0usize;
    while let Some((ni, parent, depth)) = stack.pop() {
        visits += 1;
        if depth > 64 || visits > 100_000 {
            return Err("glb: node hierarchy too deep or cyclic".into());
        }
        let node = lookup(ni).and_then(|i| nodes.get(i)).ok_or_else(|| format!("glb: node {ni} does not exist"))?;
        if node["name"].as_str().is_some_and(is_helper) {
            continue;
        }
        let world = mul(&parent, &node_matrix(node)?);
        if let Some(mi) = node["mesh"].as_u64() {
            let mesh = lookup(mi).and_then(|m| j["meshes"].get(m)).ok_or_else(|| format!("glb: mesh {mi} does not exist"))?;
            if !mesh["name"].as_str().is_some_and(is_helper) {
                for prim in mesh["primitives"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
                    add_primitive(&j, bin, prim, &world, &mut out)?;
                }
            }
        }
        if let Some(ch) = node["children"].as_array() {
            for c in ch.iter().rev().filter_map(Value::as_u64) {
                stack.push((c, world, depth + 1));
            }
        }
    }
    if out.vertices.is_empty() {
        return Err("glb: no triangle geometry found (helper bodies col.*/collider_*/ref_* are skipped)".into());
    }
    let mut indices = Vec::new();
    let mut lod0 = Vec::new();
    for (material, tri) in out.groups {
        lod0.push(SubMesh { first_index: indices.len() as u32, index_count: tri.len() as u32, material });
        indices.extend(tri);
    }
    let mut m = MeshData { vertices: out.vertices, indices, lods: vec![lod0], aabb: [[0.0; 3]; 2] };
    m.compute_aabb();
    m.validate()?;
    Ok(m)
}

/// Build a `.glb` from a glTF JSON document and the BIN chunk (tests, tools). Both chunks are
/// padded to 4 bytes as the spec requires.
pub fn encode_glb(gltf_json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut js = serde_json::to_vec(gltf_json).expect("json");
    while !js.len().is_multiple_of(4) {
        js.push(b' ');
    }
    let mut bn = bin.to_vec();
    while !bn.len().is_multiple_of(4) {
        bn.push(0);
    }
    let total = 12 + 8 + js.len() + if bn.is_empty() { 0 } else { 8 + bn.len() };
    let mut out = Vec::with_capacity(total);
    out.extend(MAGIC.to_le_bytes());
    out.extend(2u32.to_le_bytes());
    out.extend((total as u32).to_le_bytes());
    out.extend((js.len() as u32).to_le_bytes());
    out.extend(CHUNK_JSON.to_le_bytes());
    out.extend(js);
    if !bn.is_empty() {
        out.extend((bn.len() as u32).to_le_bytes());
        out.extend(CHUNK_BIN.to_le_bytes());
        out.extend(bn);
    }
    out
}
