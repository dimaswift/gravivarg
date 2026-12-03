//! Primitive meshes so scenes work without CAD assets. Every primitive is addressable as an asset
//! path `builtin:/prim/<name>` (defaults, registered when the plugin is built) or with parameters
//! `builtin:/prim/<name>?k=v&...` (generated on first use by the extraction system).
//!
//! Orientation follows the 2.5D game: the XY plane is the game plane, +Z points at the camera.
//! Round things (cylinder, tube, gear) have their axis along Z, so they are seen face-on.
//! Unit-ish sizes (≈1 m across); scale with `render.Visual.scale`.
use glam::{Vec2, Vec3};
use gv_assets::{MeshData, SubMesh, Vertex};
use std::f32::consts::{PI, TAU};

/// `(name, parameters with defaults, summary)` for every primitive. `render.prims` returns this.
pub const PRIMS: &[(&str, &str, &str)] = &[
    ("box", "w=1 h=1 d=1 bevel=0.03", "Cuboid centred on the origin with chamfered edges (bevel=0 for sharp)."),
    ("cylinder", "r=0.5 h=1 seg=48 bevel=0.02", "Cylinder along Z (axis toward the camera), chamfered rims."),
    ("sphere", "r=0.5 seg=32", "UV sphere."),
    ("tube", "r=0.5 inner=0.35 h=1 seg=48", "Hollow cylinder along Z (bushings, pulleys, rings)."),
    (
        "gear",
        "teeth=16 bore=0.08 t=0.2 hub=1",
        "Spur gear in the XY plane, outside diameter 1 (module = 1/(teeth+2), pitch radius = teeth/(2*(teeth+2))), with bore, raised hub and recessed web (hub=0: solid disc).",
    ),
    (
        "plate",
        "w=1 h=0.5 t=0.06 holes=4x2 hole_r=0.06",
        "Flat plate in XY with a grid of through-holes (holes=0 for none; holes=8x1 makes a Meccano strip).",
    ),
    ("arrow", "len=1 w=0.08 t=0.04", "Flat arrow from the origin along +X (gizmos, forces)."),
    ("quad", "w=1 h=1", "Single-sided quad in XY facing +Z (signs, backdrops)."),
];

/// Asset path prefix of all primitives.
pub const PREFIX: &str = "builtin:/prim/";

/// Material baked into primitive submeshes (used when `Visual.material` is empty).
pub const PRIM_MATERIAL: &str = "pm/steel_brushed";

/// Most triangles one generated primitive may have. Generation runs synchronously inside the
/// Frame-stage extraction, so bigger requests are refused (an error naming the limit) instead
/// of stalling the frame for seconds and allocating hundreds of MB (an OOM abort on wasm).
pub const MAX_PRIM_TRIANGLES: usize = 200_000;

/// Triangles a plate with an `nx × ny` hole grid has, at most (per cell: 36 hole-polygon
/// segments × 2 faces × 2 triangles + 36 wall quads; plus the outer walls).
fn plate_triangles(nx: u32, ny: u32) -> usize {
    nx as usize * ny as usize * 216 + 8
}

struct Builder {
    v: Vec<Vertex>,
    i: Vec<u32>,
}

impl Builder {
    fn new() -> Self {
        Builder { v: Vec::new(), i: Vec::new() }
    }
    fn vert(&mut self, p: Vec3, n: Vec3) -> u32 {
        self.v.push(Vertex { pos: p.to_array(), normal: n.normalize_or_zero().to_array() });
        (self.v.len() - 1) as u32
    }
    /// Triangle with per-vertex normals; winding fixed so the face is CCW seen from `out`.
    fn tri_n(&mut self, p: [Vec3; 3], n: [Vec3; 3], out: Vec3) {
        let face = (p[1] - p[0]).cross(p[2] - p[0]);
        if face.length_squared() < 1e-20 {
            return;
        }
        let order = if face.dot(out) >= 0.0 { [0, 1, 2] } else { [0, 2, 1] };
        for k in order {
            let id = self.vert(p[k], n[k]);
            self.i.push(id);
        }
    }
    /// Flat triangle facing `out`.
    fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, out: Vec3) {
        let n = out.normalize_or_zero();
        self.tri_n([a, b, c], [n, n, n], out);
    }
    /// Quad a-b-c-d (cycle order) with per-vertex normals, facing `out`.
    fn quad_n(&mut self, p: [Vec3; 4], n: [Vec3; 4], out: Vec3) {
        self.tri_n([p[0], p[1], p[2]], [n[0], n[1], n[2]], out);
        self.tri_n([p[0], p[2], p[3]], [n[0], n[2], n[3]], out);
    }
    fn quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, out: Vec3) {
        let n = out.normalize_or_zero();
        self.quad_n([a, b, c, d], [n; 4], out);
    }
    fn finish(self) -> MeshData {
        MeshData::single(self.v, self.i, PRIM_MATERIAL)
    }
}

fn axis(i: usize) -> Vec3 {
    Vec3::AXES[i]
}

/// Cuboid with half extents `h` and 45° chamfers of width `bevel` on every edge.
pub fn beveled_box(size: Vec3, bevel: f32) -> MeshData {
    let h = (size * 0.5).abs();
    let b = bevel.clamp(0.0, h.min_element() * 0.95);
    let hi = h - Vec3::splat(b);
    let mut m = Builder::new();
    let at = |vals: [(usize, f32); 3]| {
        let mut p = Vec3::ZERO;
        for (ax, v) in vals {
            p[ax] = v;
        }
        p
    };
    for a in 0..3 {
        let (u, v) = ((a + 1) % 3, (a + 2) % 3);
        for s in [-1.0f32, 1.0] {
            let c = |su: f32, sv: f32| at([(a, s * h[a]), (u, su * hi[u]), (v, sv * hi[v])]);
            m.quad(c(-1.0, -1.0), c(1.0, -1.0), c(1.0, 1.0), c(-1.0, 1.0), axis(a) * s);
        }
    }
    if b > 0.0 {
        for a in 0..3 {
            for bx in (a + 1)..3 {
                let c = 3 - a - bx;
                for sa in [-1.0f32, 1.0] {
                    for sb in [-1.0f32, 1.0] {
                        let pa = |sc: f32| at([(a, sa * h[a]), (bx, sb * hi[bx]), (c, sc * hi[c])]);
                        let pb = |sc: f32| at([(a, sa * hi[a]), (bx, sb * h[bx]), (c, sc * hi[c])]);
                        m.quad(pa(-1.0), pa(1.0), pb(1.0), pb(-1.0), axis(a) * sa + axis(bx) * sb);
                    }
                }
            }
        }
        for sx in [-1.0f32, 1.0] {
            for sy in [-1.0f32, 1.0] {
                for sz in [-1.0f32, 1.0] {
                    let s = Vec3::new(sx, sy, sz);
                    let p0 = Vec3::new(h.x, hi.y, hi.z) * s;
                    let p1 = Vec3::new(hi.x, h.y, hi.z) * s;
                    let p2 = Vec3::new(hi.x, hi.y, h.z) * s;
                    m.tri(p0, p1, p2, s);
                }
            }
        }
    }
    m.finish()
}

/// One segment of a lathe profile in (radius, z) with normals (nr, nz) at both ends.
#[derive(Clone, Copy)]
struct Seg {
    a: Vec2,
    b: Vec2,
    na: Vec2,
    nb: Vec2,
}
fn flat(a: Vec2, b: Vec2, n: Vec2) -> Seg {
    Seg { a, b, na: n, nb: n }
}

/// Revolve a profile around Z. Smooth around the axis, as given across the profile.
fn lathe(m: &mut Builder, segs: &[Seg], seg_count: usize) {
    let n = seg_count.max(3);
    let ring = |r: Vec2, i: usize| {
        let t = TAU * (i % n) as f32 / n as f32;
        Vec3::new(r.x * t.cos(), r.x * t.sin(), r.y)
    };
    let nrm = |nn: Vec2, i: usize| {
        let t = TAU * (i % n) as f32 / n as f32;
        Vec3::new(nn.x * t.cos(), nn.x * t.sin(), nn.y)
    };
    for s in segs {
        for i in 0..n {
            let p = [ring(s.a, i), ring(s.a, i + 1), ring(s.b, i + 1), ring(s.b, i)];
            let nn = [nrm(s.na, i), nrm(s.na, i + 1), nrm(s.nb, i + 1), nrm(s.nb, i)];
            let mid = (s.na + s.nb) * 0.5;
            let tc = TAU * (i as f32 + 0.5) / n as f32;
            let out = Vec3::new(mid.x * tc.cos(), mid.x * tc.sin(), mid.y);
            m.quad_n(p, nn, out);
        }
    }
}

pub fn cylinder(r: f32, h: f32, seg: usize, bevel: f32) -> MeshData {
    let (r, hz) = (r.abs().max(1e-4), (h * 0.5).abs().max(1e-4));
    let b = bevel.clamp(0.0, r.min(hz) * 0.9);
    let d = std::f32::consts::FRAC_1_SQRT_2;
    let mut segs = vec![flat(Vec2::new(0.0, -hz), Vec2::new(r - b, -hz), Vec2::new(0.0, -1.0))];
    if b > 0.0 {
        segs.push(flat(Vec2::new(r - b, -hz), Vec2::new(r, -hz + b), Vec2::new(d, -d)));
    }
    segs.push(flat(Vec2::new(r, -hz + b), Vec2::new(r, hz - b), Vec2::new(1.0, 0.0)));
    if b > 0.0 {
        segs.push(flat(Vec2::new(r, hz - b), Vec2::new(r - b, hz), Vec2::new(d, d)));
    }
    segs.push(flat(Vec2::new(r - b, hz), Vec2::new(0.0, hz), Vec2::new(0.0, 1.0)));
    let mut m = Builder::new();
    lathe(&mut m, &segs, seg);
    m.finish()
}

pub fn sphere(r: f32, seg: usize) -> MeshData {
    let r = r.abs().max(1e-4);
    let rings = (seg / 2).max(4);
    let pt = |k: usize| {
        let phi = PI * k as f32 / rings as f32 - PI * 0.5;
        Vec2::new(phi.cos(), phi.sin())
    };
    let segs: Vec<Seg> = (0..rings).map(|k| Seg { a: pt(k) * r, b: pt(k + 1) * r, na: pt(k), nb: pt(k + 1) }).collect();
    let mut m = Builder::new();
    lathe(&mut m, &segs, seg.max(8));
    m.finish()
}

pub fn tube(r: f32, inner: f32, h: f32, seg: usize) -> MeshData {
    let ro = r.abs().max(1e-4);
    // never `clamp` with input-derived bounds (it panics when min > max): ro * 0.98 < 1e-4 for
    // tiny radii
    let ri = inner.abs().max(1e-4).min(ro * 0.98);
    let hz = (h * 0.5).abs().max(1e-4);
    let segs = [
        flat(Vec2::new(ro, -hz), Vec2::new(ro, hz), Vec2::new(1.0, 0.0)),
        flat(Vec2::new(ro, hz), Vec2::new(ri, hz), Vec2::new(0.0, 1.0)),
        flat(Vec2::new(ri, hz), Vec2::new(ri, -hz), Vec2::new(-1.0, 0.0)),
        flat(Vec2::new(ri, -hz), Vec2::new(ro, -hz), Vec2::new(0.0, -1.0)),
    ];
    let mut m = Builder::new();
    lathe(&mut m, &segs, seg);
    m.finish()
}

/// Closed CCW outline `outer` (star-shaped around the origin) and the inner circle of radius
/// `ri`: emits the annulus face between them at height `z` facing `dir` (+1/-1 along Z).
fn star_annulus(m: &mut Builder, outer: &[Vec2], ri: f32, z: f32, dir: f32) {
    let n = outer.len();
    let out = Vec3::Z * dir;
    for k in 0..n {
        let (o0, o1) = (outer[k], outer[(k + 1) % n]);
        let (i0, i1) = (o0.normalize_or_zero() * ri, o1.normalize_or_zero() * ri);
        let v = |p: Vec2| Vec3::new(p.x, p.y, z);
        m.quad(v(i0), v(o0), v(o1), v(i1), out);
    }
}

/// Vertical walls along a closed outline between z0 and z1, flat-shaded per segment.
/// `outward` = +1 for outer boundaries (normals away from the origin side), -1 for holes.
fn walls(m: &mut Builder, outline: &[Vec2], z0: f32, z1: f32, outward: f32) {
    let n = outline.len();
    for k in 0..n {
        let (a, b) = (outline[k], outline[(k + 1) % n]);
        let e = b - a;
        // For a CCW outline the outward normal is the right-hand perpendicular.
        let nrm = Vec2::new(e.y, -e.x).normalize_or_zero() * outward;
        let out = Vec3::new(nrm.x, nrm.y, 0.0);
        m.quad(Vec3::new(a.x, a.y, z0), Vec3::new(b.x, b.y, z0), Vec3::new(b.x, b.y, z1), Vec3::new(a.x, a.y, z1), out);
    }
}

fn circle(r: f32, n: usize) -> Vec<Vec2> {
    (0..n).map(|i| Vec2::from_angle(TAU * i as f32 / n as f32) * r).collect()
}

/// Spur gear, outside diameter 1, axis Z. `bore` radius, thickness `t`, `hub` adds a raised hub
/// and a recessed web between hub and rim.
pub fn gear(teeth: u32, bore: f32, t: f32, hub: bool) -> MeshData {
    let n = teeth.clamp(4, 400) as usize;
    let module = 1.0 / (n as f32 + 2.0);
    let r_tip = 0.5;
    let r_pitch = module * n as f32 * 0.5;
    let r_root = (r_pitch - 1.25 * module).max(0.05);
    let pitch = TAU / n as f32;
    // Tooth outline (CCW): root arc, rising flank, tip, falling flank.
    let mut prof: Vec<Vec2> = Vec::with_capacity(n * 10);
    let (a_root, a_pitch, a_tip) = (0.27 * pitch, 0.25 * pitch, 0.14 * pitch);
    let r_mid_lo = r_root + (r_pitch - r_root) * 0.5;
    for k in 0..n {
        let c = pitch * k as f32;
        let pol = |r: f32, a: f32| Vec2::from_angle(c + a) * r;
        // root arc from the previous tooth's falling flank to this tooth's rising flank
        prof.push(pol(r_root, -0.5 * pitch));
        prof.push(pol(r_root, -a_root - 0.06 * pitch));
        prof.push(pol(r_root, -a_root));
        prof.push(pol(r_mid_lo, -a_root + 0.005 * pitch));
        prof.push(pol(r_pitch, -a_pitch));
        prof.push(pol(r_tip, -a_tip));
        prof.push(pol(r_tip, a_tip));
        prof.push(pol(r_pitch, a_pitch));
        prof.push(pol(r_mid_lo, a_root - 0.005 * pitch));
        prof.push(pol(r_root, a_root));
        prof.push(pol(r_root, a_root + 0.06 * pitch));
    }
    let hz = (t * 0.5).abs().max(1e-3);
    let bore = bore.abs().clamp(0.0, r_root * 0.8);
    let mut m = Builder::new();
    let rim_in = (r_root - 0.07).max(bore + 0.02);
    let hub_r = (bore + 0.09).min(rim_in - 0.02);
    let use_hub = hub && hub_r > bore + 0.01 && rim_in > hub_r + 0.04;
    let web_hz = hz * 0.55;
    let rad = 64usize;

    // Teeth band: between the rim-in circle and the tooth outline, full thickness.
    let inner_r = if use_hub { rim_in } else { bore.max(1e-3) };
    for dir in [-1.0f32, 1.0] {
        star_annulus(&mut m, &prof, inner_r, hz * dir, dir);
    }
    walls(&mut m, &prof, -hz, hz, 1.0);
    if use_hub {
        let rim_c = circle(rim_in, rad);
        let hub_c = circle(hub_r, rad);
        for dir in [-1.0f32, 1.0] {
            // web (recessed) and hub (full thickness) faces
            star_annulus(&mut m, &rim_c, hub_r, web_hz * dir, dir);
            star_annulus(&mut m, &hub_c, bore.max(1e-3), hz * dir, dir);
            // step walls: rim inner wall (faces the axis), hub outer wall (faces away)
            let (lo, hi) = if dir > 0.0 { (web_hz, hz) } else { (-hz, -web_hz) };
            walls(&mut m, &rim_c, lo, hi, -1.0);
            walls(&mut m, &hub_c, lo, hi, 1.0);
        }
    }
    if bore > 1e-3 {
        walls(&mut m, &circle(bore, rad.max(n)), -hz, hz, -1.0);
    }
    m.finish()
}

/// Plate `w × h × t` in XY with an `nx × ny` grid of holes of radius `hole_r`.
pub fn plate(w: f32, h: f32, t: f32, nx: u32, ny: u32, hole_r: f32) -> MeshData {
    let (w, h) = (w.abs().max(1e-3), h.abs().max(1e-3));
    let hz = (t * 0.5).abs().max(1e-4);
    let mut m = Builder::new();
    let outline = [Vec2::new(-w / 2.0, -h / 2.0), Vec2::new(w / 2.0, -h / 2.0), Vec2::new(w / 2.0, h / 2.0), Vec2::new(-w / 2.0, h / 2.0)];
    walls(&mut m, &outline, -hz, hz, 1.0);
    if nx == 0 || ny == 0 {
        for dir in [-1.0f32, 1.0] {
            let v = |p: Vec2| Vec3::new(p.x, p.y, hz * dir);
            m.quad(v(outline[0]), v(outline[1]), v(outline[2]), v(outline[3]), Vec3::Z * dir);
        }
        return m.finish();
    }
    let (nx, ny) = (nx.min(256), ny.min(256));
    let (cw, ch) = (w / nx as f32, h / ny as f32);
    // at most 45% of the cell; the 1 mm floor gives way in cells under ~2.2 mm (no clamp panic)
    let r_max = 0.45 * cw.min(ch);
    let r = hole_r.abs().max(1e-3).min(r_max);
    // Angle set symmetric under x/y mirroring (multiple of 4) + the cell corners, so the points
    // on shared cell edges coincide (no T-junctions between neighbouring cells).
    let k = 32usize;
    let corner = (ch / 2.0).atan2(cw / 2.0);
    let mut angles: Vec<f32> = (0..k).map(|i| TAU * i as f32 / k as f32).collect();
    angles.extend([corner, PI - corner, PI + corner, TAU - corner]);
    angles.sort_by(|a, b| a.total_cmp(b));
    angles.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
    let square: Vec<Vec2> = angles
        .iter()
        .map(|&a| {
            let d = Vec2::from_angle(a);
            let s = (cw / 2.0 / d.x.abs().max(1e-9)).min(ch / 2.0 / d.y.abs().max(1e-9));
            d * s
        })
        .collect();
    let hole: Vec<Vec2> = angles.iter().map(|&a| Vec2::from_angle(a) * r).collect();
    for iy in 0..ny {
        for ix in 0..nx {
            let c = Vec2::new(-w / 2.0 + cw * (ix as f32 + 0.5), -h / 2.0 + ch * (iy as f32 + 0.5));
            for dir in [-1.0f32, 1.0] {
                let v = |p: Vec2| Vec3::new(c.x + p.x, c.y + p.y, hz * dir);
                for j in 0..square.len() {
                    let j1 = (j + 1) % square.len();
                    m.quad(v(hole[j]), v(square[j]), v(square[j1]), v(hole[j1]), Vec3::Z * dir);
                }
            }
            let ring: Vec<Vec2> = hole.iter().map(|p| *p + c).collect();
            walls(&mut m, &ring, -hz, hz, -1.0);
        }
    }
    m.finish()
}

/// Flat arrow from the origin to (+len, 0).
pub fn arrow(len: f32, w: f32, t: f32) -> MeshData {
    let len = len.abs().max(1e-3);
    let w = w.abs().clamp(1e-3, len);
    let head_l = (len * 0.25).min(w * 4.0);
    let head_w = w * 2.6;
    let sx = len - head_l;
    let hw = w / 2.0;
    let hz = (t * 0.5).abs().max(1e-4);
    let o = [
        Vec2::new(0.0, -hw),
        Vec2::new(sx, -hw),
        Vec2::new(sx, -head_w / 2.0),
        Vec2::new(len, 0.0),
        Vec2::new(sx, head_w / 2.0),
        Vec2::new(sx, hw),
        Vec2::new(0.0, hw),
    ];
    let mut m = Builder::new();
    for dir in [-1.0f32, 1.0] {
        let v = |p: Vec2| Vec3::new(p.x, p.y, hz * dir);
        m.quad(v(o[0]), v(o[1]), v(o[5]), v(o[6]), Vec3::Z * dir);
        m.tri(v(o[2]), v(o[3]), v(o[4]), Vec3::Z * dir);
    }
    walls(&mut m, &o, -hz, hz, 1.0);
    m.finish()
}

pub fn quad(w: f32, h: f32) -> MeshData {
    let (x, y) = (w.abs() / 2.0, h.abs() / 2.0);
    let mut m = Builder::new();
    m.quad(Vec3::new(-x, -y, 0.0), Vec3::new(x, -y, 0.0), Vec3::new(x, y, 0.0), Vec3::new(-x, y, 0.0), Vec3::Z);
    m.finish()
}

/// Build a primitive from `name?k=v&...` (the part after `builtin:/prim/`). Errors name the
/// offending parameter and list valid ones.
pub fn generate(spec: &str) -> Result<MeshData, String> {
    let (name, query) = spec.split_once('?').unwrap_or((spec, ""));
    let Some(&(_, defaults, _)) = PRIMS.iter().find(|p| p.0 == name) else {
        let names: Vec<&str> = PRIMS.iter().map(|p| p.0).collect();
        return Err(format!("unknown primitive '{name}'; available: {}", names.join(", ")));
    };
    let mut kv: Vec<(String, String)> =
        defaults.split(' ').filter_map(|d| d.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = pair.split_once('=').ok_or_else(|| format!("primitive parameter '{pair}' has no value (use k=v)"))?;
        match kv.iter_mut().find(|(n, _)| n == k) {
            Some(slot) => slot.1 = v.to_string(),
            None => return Err(format!("primitive '{name}' has no parameter '{k}'; parameters: {defaults}")),
        }
    }
    let get = |k: &str| kv.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()).unwrap_or("");
    let num = |k: &str| -> Result<f32, String> {
        let v: f32 = get(k).parse().map_err(|_| format!("primitive parameter {k}={} is not a number", get(k)))?;
        if !v.is_finite() || !(0.0..=1000.0).contains(&v) {
            return Err(format!("primitive parameter {k}={v} out of range 0..1000"));
        }
        Ok(v)
    };
    let int = |k: &str, lo: u32, hi: u32| -> Result<u32, String> {
        let v: u32 = get(k).parse().map_err(|_| format!("primitive parameter {k}={} is not an integer", get(k)))?;
        if v < lo || v > hi {
            return Err(format!("primitive parameter {k}={v} out of range {lo}..{hi}"));
        }
        Ok(v)
    };
    let mesh = match name {
        "box" => beveled_box(Vec3::new(num("w")?, num("h")?, num("d")?), num("bevel")?),
        "cylinder" => cylinder(num("r")?, num("h")?, int("seg", 3, 512)? as usize, num("bevel")?),
        "sphere" => sphere(num("r")?, int("seg", 6, 256)? as usize),
        "tube" => tube(num("r")?, num("inner")?, num("h")?, int("seg", 3, 512)? as usize),
        "gear" => gear(int("teeth", 4, 400)?, num("bore")?, num("t")?, int("hub", 0, 1)? == 1),
        "plate" => {
            let holes = get("holes");
            let (nx, ny) = if holes == "0" {
                (0, 0)
            } else {
                let (a, b) = holes.split_once('x').ok_or_else(|| format!("holes={holes}: expected '<nx>x<ny>' (e.g. 4x2) or 0"))?;
                let p = |s: &str| s.parse::<u32>().map_err(|_| format!("holes={holes}: '{s}' is not an integer"));
                (p(a)?.min(256), p(b)?.min(256))
            };
            let tris = plate_triangles(nx, ny);
            if tris > MAX_PRIM_TRIANGLES {
                let max_cells = (MAX_PRIM_TRIANGLES - 8) / 216;
                return Err(format!(
                    "primitive '{spec}' would have about {tris} triangles (limit {MAX_PRIM_TRIANGLES} per primitive): use fewer holes (nx*ny <= {max_cells}, e.g. holes=30x30) or several plates"
                ));
            }
            plate(num("w")?, num("h")?, num("t")?, nx, ny, num("hole_r")?)
        }
        "arrow" => arrow(num("len")?, num("w")?, num("t")?),
        "quad" => quad(num("w")?, num("h")?),
        _ => unreachable!("listed in PRIMS"),
    };
    if mesh.vertices.is_empty() {
        return Err(format!("primitive '{spec}' produced no geometry (degenerate parameters)"));
    }
    if mesh.indices.len() / 3 > MAX_PRIM_TRIANGLES {
        return Err(format!("primitive '{spec}' has {} triangles (limit {MAX_PRIM_TRIANGLES}): lower seg/teeth", mesh.indices.len() / 3));
    }
    mesh.validate()?;
    Ok(mesh)
}

/// Register the default variant of every primitive (`builtin:/prim/<name>`).
pub fn register_defaults(assets: &mut gv_assets::Assets) {
    for (name, _, _) in PRIMS {
        let path = format!("{PREFIX}{name}");
        if assets.mesh(gv_assets::AssetPath::parse(&path).map(|p| p.id()).unwrap_or(gv_assets::AssetId(0))).is_some() {
            continue;
        }
        match generate(name).and_then(|m| assets.insert_mesh(&path, m)) {
            Ok(_) => {}
            Err(e) => log::error!(target: "render", "primitive {path}: {e}"),
        }
    }
}

/// Convenience for tests and tools: one submesh with a given material.
pub fn with_material(mut m: MeshData, material: &str) -> MeshData {
    for lod in &mut m.lods {
        for s in lod.iter_mut() {
            *s = SubMesh { material: material.to_string(), ..s.clone() };
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Signed volume via the divergence theorem: positive ⇔ consistently outward-wound.
    fn volume(m: &MeshData) -> f32 {
        m.indices
            .chunks(3)
            .map(|t| {
                let p = |i: u32| Vec3::from(m.vertices[i as usize].pos);
                p(t[0]).dot(p(t[1]).cross(p(t[2]))) / 6.0
            })
            .sum()
    }

    #[test]
    fn primitives_are_valid_closed_and_outward() {
        for (name, _, _) in PRIMS {
            let m = generate(name).unwrap();
            m.validate().unwrap();
            assert!(m.triangle_count(0) > 0, "{name}");
            if *name != "quad" {
                assert!(volume(&m) > 0.0, "{name} is inside-out (volume {})", volume(&m));
            }
            // normals point away from the triangle's back side
            for t in m.indices.chunks(3) {
                let p = |i: u32| Vec3::from(m.vertices[i as usize].pos);
                let face = (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0]));
                let n = Vec3::from(m.vertices[t[0] as usize].normal);
                assert!(face.dot(n) >= -1e-6, "{name}: normal disagrees with winding");
            }
        }
    }

    #[test]
    fn volumes_match_geometry() {
        let b = beveled_box(Vec3::ONE, 0.0);
        assert!((volume(&b) - 1.0).abs() < 1e-5);
        let c = cylinder(0.5, 1.0, 256, 0.0);
        assert!((volume(&c) - PI * 0.25).abs() < 2e-3, "{}", volume(&c));
        let t = tube(0.5, 0.25, 1.0, 256);
        assert!((volume(&t) - PI * (0.25 - 0.0625)).abs() < 3e-3);
        let p = plate(1.0, 0.5, 0.1, 0, 0, 0.0);
        assert!((volume(&p) - 0.05).abs() < 1e-5);
        let ph = plate(1.0, 0.5, 0.1, 2, 1, 0.1);
        let expect = 0.05 - 2.0 * PI * 0.01 * 0.1;
        assert!((volume(&ph) - expect).abs() < 1e-3, "{} vs {expect}", volume(&ph));
        let g = gear(16, 0.1, 0.2, false);
        assert!((g.aabb[1][0] - 0.5).abs() < 0.02 && (g.aabb[1][2] - 0.1).abs() < 1e-5, "{:?}", g.aabb);
    }

    #[test]
    fn parametric_paths() {
        let g = generate("gear?teeth=24&bore=0.1").unwrap();
        assert!(g.triangle_count(0) > generate("gear?teeth=8").unwrap().triangle_count(0));
        let e = generate("gear?teth=24").unwrap_err();
        assert!(e.contains("teeth"), "{e}");
        assert!(generate("gear?teeth=2").is_err());
        assert!(generate("cylinder?r=abc").is_err());
        assert!(generate("plate?holes=3").is_err());
        assert!(generate("blob").unwrap_err().contains("available"));
        let b = generate("box?w=2&h=0.5&d=0.25&bevel=0").unwrap();
        assert_eq!(b.aabb, [[-1.0, -0.25, -0.125], [1.0, 0.25, 0.125]]);
    }

    /// Agent/mod input never panics the generator (it runs inside render.extract): every
    /// primitive with boundary values gives Ok or Err. Regression: `tube?r=0` and dense plates
    /// panicked in `f32::clamp` (min > max).
    #[test]
    fn boundary_parameters_never_panic() {
        let values = ["0", "0.0001", "0.000101", "0.001", "0.5", "1000"];
        let ints = |lo: &str, hi: &str| vec![lo.to_string(), hi.to_string()];
        for (name, defaults, _) in PRIMS {
            let keys: Vec<&str> = defaults.split(' ').filter_map(|d| d.split_once('=')).map(|(k, _)| k).collect();
            for k in &keys {
                let vals: Vec<String> = match (*name, *k) {
                    (_, "seg") => ints("3", "512"),
                    ("gear", "teeth") => ints("4", "400"),
                    ("gear", "hub") => ints("0", "1"),
                    ("plate", "holes") => vec!["0".into(), "1x1".into(), "16x1".into(), "30x30".into(), "256x256".into()],
                    _ => values.iter().map(|v| v.to_string()).collect(),
                };
                for v in vals {
                    for others in ["", "0", "1000"] {
                        let mut q = format!("{name}?{k}={v}");
                        if !others.is_empty() {
                            for o in keys.iter().filter(|o| *o != k && !matches!(**o, "seg" | "teeth" | "hub" | "holes")) {
                                q.push_str(&format!("&{o}={others}"));
                            }
                        }
                        match std::panic::catch_unwind(|| generate(&q)) {
                            Ok(Ok(m)) => assert!(m.indices.len() / 3 <= MAX_PRIM_TRIANGLES, "{q}"),
                            Ok(Err(e)) => assert!(!e.is_empty(), "{q}"),
                            Err(_) => panic!("generate({q}) panicked"),
                        }
                    }
                }
            }
        }
        // the reported cases now produce (tiny) geometry
        assert!(generate("tube?r=0").is_ok());
        assert!(generate("tube?r=0.0001").is_ok());
        assert!(generate("plate?w=0.03&h=0.01&holes=16x1").is_ok());
    }

    /// Output size is bounded: a dense plate is refused quickly with the limit in the message
    /// instead of generating millions of triangles on the main thread.
    #[test]
    fn triangle_budget_refuses_huge_primitives() {
        let e = generate("plate?w=1000&h=1000&holes=256x256").unwrap_err();
        assert!(e.contains("limit") && e.contains("fewer holes"), "{e}");
        assert!(generate("plate?holes=64x64").unwrap_err().contains(&MAX_PRIM_TRIANGLES.to_string()));
        let ok = generate("plate?w=3&h=3&holes=30x30").unwrap();
        assert!(ok.indices.len() / 3 <= MAX_PRIM_TRIANGLES);
        assert!(plate_triangles(30, 30) <= MAX_PRIM_TRIANGLES && plate_triangles(31, 31) > MAX_PRIM_TRIANGLES);
        // the estimate is an upper bound of what plate() emits
        for (nx, ny, w, h) in [(4, 2, 1.0, 0.5), (3, 3, 1.0, 1.0), (7, 1, 2.0, 0.1)] {
            let m = plate(w, h, 0.05, nx, ny, 0.02);
            assert!(m.indices.len() / 3 <= plate_triangles(nx, ny), "{nx}x{ny}: {} > {}", m.indices.len() / 3, plate_triangles(nx, ny));
        }
        // the largest seg/teeth variants stay within the budget
        for q in ["sphere?seg=256", "cylinder?seg=512", "tube?seg=512", "gear?teeth=400"] {
            assert!(generate(q).unwrap().indices.len() / 3 <= MAX_PRIM_TRIANGLES, "{q}");
        }
    }
}
