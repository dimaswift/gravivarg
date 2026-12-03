//! Silhouette → exact 2D collider (`gv_assets::Collider2D`), holes preserved.
//!
//! 1. **Silhouette**: union (i_overlay, NonZero) of every non-edge-on triangle projected onto the
//!    physics plane (engine XY), each oriented CCW. With a depth slab, triangles are clipped to the
//!    slab and planar cross-sections at the slab's depth levels are added (stepped parts).
//! 2. **Exact arcs**: each boundary ring is scanned for runs of vertices that lie on one circle
//!    (tessellated cylinders put their vertices exactly on the circle). Arcs that turn away from
//!    the material (holes, inner fillets, tooth roots) are re-emitted **circumscribed**: the
//!    polyline's edges are tangent to the true circle, so a void never shrinks and a pin with any
//!    positive clearance never jams (`hole_clearance` can enlarge them further). Arcs that turn
//!    toward the material (outer roundings) are re-emitted inscribed. Both at `sagitta`.
//! 3. Other boundary runs are simplified with RDP (`simplify`), arc ends fixed.
//! 4. **Exact convex decomposition** of the cleaned shapes (i_triangle constrained Delaunay →
//!    convex polygons). Never a VHACD-style approximation: those fill holes.
//!
//! Output is deterministic (f64 maths, i_overlay/i_triangle integer cores, no hash iteration).
use crate::geom::{self, Circle, P2, Ring, Shape};
use crate::{CookError, Result};
use gv_assets::Collider2D;
use i_overlay::core::fill_rule::FillRule;
use i_overlay::float::simplify::SimplifyShape;
use i_triangle::float::triangulatable::Triangulatable;
use serde::Serialize;
use std::collections::HashMap;

/// Collider settings (lengths in metres).
#[derive(Clone, Debug, PartialEq)]
pub struct ColliderSettings {
    /// Max distance between an arc and its polyline (both inscribed and circumscribed).
    pub sagitta: f64,
    /// RDP tolerance for boundary runs that are not arcs. 0 = keep every vertex.
    pub simplify: f64,
    /// Extra radius added to full circular holes (and outward offset of concave arcs' polylines).
    pub hole_clearance: f64,
    /// Only geometry with engine z in `[lo, hi]` (a depth slab); `None` = whole part.
    pub slab: Option<[f64; 2]>,
    /// Split convex parts with more vertices than this (0 = no limit).
    pub max_part_vertices: usize,
    /// Absolute part of the arc-fit tolerance (vertex distance from the fitted circle).
    pub arc_tolerance: f64,
}
impl Default for ColliderSettings {
    fn default() -> Self {
        ColliderSettings { sagitta: 5e-5, simplify: 2e-5, hole_clearance: 0.0, slab: None, max_part_vertices: 0, arc_tolerance: 1e-6 }
    }
}

/// A full circle found on the boundary (a hole if `concave`, else a round outer edge).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CircleInfo {
    pub center: [f64; 2],
    pub radius: f64,
    /// true = a void (hole): written circumscribed with `radius_written` ≥ radius.
    pub concave: bool,
    pub radius_written: f64,
    pub segments: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ColliderReport {
    pub triangles_in: usize,
    pub triangles_edge_on: usize,
    pub sections: usize,
    /// Area of the raw silhouette union, m².
    pub silhouette_area: f64,
    /// Area of the final collider (sum of convex parts), m².
    pub area: f64,
    pub shapes: usize,
    pub holes: usize,
    pub outline_vertices: usize,
    pub convex_parts: usize,
    pub max_part_vertices: usize,
    pub full_circles: Vec<CircleInfo>,
    pub arcs_concave: usize,
    pub arcs_convex: usize,
    pub z_range: [f64; 2],
}

fn norm3(n: [f64; 3]) -> f64 {
    (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt()
}
fn tri_normal(t: &[[f64; 3]; 3]) -> [f64; 3] {
    let (a, b, c) = (t[0], t[1], t[2]);
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
}

/// Clip a polygon to `lo <= z <= hi` (Sutherland–Hodgman, two planes).
fn clip_z(poly: &[[f64; 3]], lo: f64, hi: f64) -> Vec<[f64; 3]> {
    let clip = |pts: &[[f64; 3]], keep: &dyn Fn(f64) -> f64| -> Vec<[f64; 3]> {
        let mut out = Vec::with_capacity(pts.len() + 2);
        for i in 0..pts.len() {
            let (p, q) = (pts[i], pts[(i + 1) % pts.len()]);
            let (dp, dq) = (keep(p[2]), keep(q[2]));
            if dp >= 0.0 {
                out.push(p);
            }
            if (dp >= 0.0) != (dq >= 0.0) {
                let t = dp / (dp - dq);
                out.push([p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1]), p[2] + t * (q[2] - p[2])]);
            }
        }
        out
    };
    let a = clip(poly, &|z| z - lo);
    if a.len() < 3 {
        return a;
    }
    clip(&a, &|z| hi - z)
}

/// Planar cross-section of a closed mesh at engine z = `z0` → closed loops (unoriented).
/// Vertices are welded by exact position and crossing points computed per undirected edge, so
/// neighbouring triangles produce bit-identical points and loops chain exactly.
pub fn section(tris: &[[[f64; 3]; 3]], z0: f64) -> Vec<Ring> {
    let mut ids: HashMap<[u64; 3], u32> = HashMap::new();
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut id_of = |p: [f64; 3]| -> u32 {
        let key = [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
        *ids.entry(key).or_insert_with(|| {
            verts.push(p);
            verts.len() as u32 - 1
        })
    };
    let tri_ids: Vec<[u32; 3]> = tris.iter().map(|t| [id_of(t[0]), id_of(t[1]), id_of(t[2])]).collect();
    let above = |p: &[f64; 3]| p[2] >= z0;
    // segments as pairs of edge keys
    let mut segs: Vec<[(u32, u32); 2]> = Vec::new();
    for t in &tri_ids {
        let mut cut: Vec<(u32, u32)> = Vec::with_capacity(2);
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            if a == b {
                continue;
            }
            if above(&verts[a as usize]) != above(&verts[b as usize]) {
                cut.push((a.min(b), a.max(b)));
            }
        }
        if cut.len() == 2 && cut[0] != cut[1] {
            segs.push([cut[0], cut[1]]);
        }
    }
    let point = |e: (u32, u32)| -> P2 {
        let (p, q) = (verts[e.0 as usize], verts[e.1 as usize]);
        let t = (z0 - p[2]) / (q[2] - p[2]);
        [p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])]
    };
    let mut adj: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (k, s) in segs.iter().enumerate() {
        adj.entry(s[0]).or_default().push(k);
        adj.entry(s[1]).or_default().push(k);
    }
    let mut used = vec![false; segs.len()];
    let mut loops = Vec::new();
    for k0 in 0..segs.len() {
        if used[k0] {
            continue;
        }
        used[k0] = true;
        let start = segs[k0][0];
        let mut ring = vec![point(start)];
        let mut cur = segs[k0][1];
        let mut guard = 0;
        while cur != start && guard <= segs.len() {
            guard += 1;
            ring.push(point(cur));
            let next = adj.get(&cur).and_then(|v| v.iter().copied().find(|&k| !used[k]));
            match next {
                Some(k) => {
                    used[k] = true;
                    cur = if segs[k][0] == cur { segs[k][1] } else { segs[k][0] };
                }
                None => break, // open chain (mesh not closed here): dropped below if degenerate
            }
        }
        let ring = geom::clean_ring(&ring, 1e-12);
        if ring.len() >= 3 {
            loops.push(ring);
        }
    }
    loops
}

/// Arc-aware ring rewrite (see module docs). Material is on the left of the ring.
fn process_ring(r: &Ring, s: &ColliderSettings, circles: &mut Vec<CircleInfo>, counts: &mut (usize, usize)) -> Ring {
    let n = r.len();
    if n < 3 {
        return r.clone();
    }
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in r {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let r_max = 4.0 * geom::dist(lo, hi);
    let tol = |rad: f64| s.arc_tolerance + 1e-5 * rad;
    let turn = |i: usize| -> f64 {
        let (a, b, c) = (r[(i + n - 1) % n], r[i], r[(i + 1) % n]);
        let (u, v) = (geom::sub(b, a), geom::sub(c, b));
        geom::cross(u, v).atan2(u[0] * v[0] + u[1] * v[1])
    };
    let seg_ok = |a: P2, b: P2, rad: f64| geom::dist(a, b) <= 0.6 * rad; // ≤ ~34° per segment
    let step_for = |rad: f64| -> f64 {
        let s_ = s.sagitta.max(1e-9);
        let st = if s_ >= rad { std::f64::consts::FRAC_PI_3 } else { 2.0 * (1.0 - s_ / rad).acos() };
        st.clamp(1e-3, std::f64::consts::FRAC_PI_3)
    };

    // Whole ring = one circle?
    if n >= 8 {
        let turns: Vec<f64> = (0..n).map(turn).collect();
        let same_sign = turns.iter().all(|&t| t > 0.0) || turns.iter().all(|&t| t < 0.0);
        if let Some((c, dev)) = geom::fit_circle(r)
            && same_sign
            && dev <= tol(c.radius)
            && c.radius <= r_max
            && (0..n).all(|i| seg_ok(r[i], r[(i + 1) % n], c.radius))
        {
            let concave = turns[0] < 0.0;
            let segs = ((std::f64::consts::TAU / step_for(c.radius)).ceil() as usize).max(8);
            let h = std::f64::consts::PI / segs as f64;
            let rad = if concave { (c.radius + s.hole_clearance) / h.cos() } else { c.radius };
            let mut out: Ring = (0..segs)
                .map(|k| {
                    let a = std::f64::consts::TAU * k as f64 / segs as f64;
                    [c.center[0] + rad * a.cos(), c.center[1] + rad * a.sin()]
                })
                .collect();
            if concave {
                out.reverse(); // keep the ring's CW orientation
            }
            circles.push(CircleInfo { center: c.center, radius: c.radius, concave, radius_written: rad, segments: segs });
            return out;
        }
    }

    // Start at the sharpest corner so no arc wraps around the start.
    let start = (0..n).fold(0, |best, i| if turn(i).abs() > turn(best).abs() { i } else { best });
    let p = |i: usize| r[(start + i) % n];
    let fits = |a: usize, b: usize| -> Option<(Circle, f64)> {
        let pts: Vec<P2> = (a..=b).map(p).collect();
        let (c, dev) = geom::fit_circle(&pts)?;
        if dev > tol(c.radius) || c.radius > r_max {
            return None;
        }
        if !pts.windows(2).all(|w| seg_ok(w[0], w[1], c.radius)) {
            return None;
        }
        let sign = |i: usize| geom::cross(geom::sub(pts[i], pts[i - 1]), geom::sub(pts[i + 1], pts[i]));
        let s0 = sign(1);
        if s0 == 0.0 || !(1..pts.len() - 1).all(|i| sign(i) * s0 > 0.0) {
            return None;
        }
        Some((c, s0.signum()))
    };
    // (point, fixed) sequence
    let mut seq: Vec<(P2, bool)> = Vec::with_capacity(n);
    let mut a = 0usize;
    let mut after_arc = false; // an arc's end point stays fixed (RDP must not move it)
    while a < n {
        let mut best: Option<(usize, Circle, f64)> = None;
        if a + 3 <= n
            && let Some((c, d)) = fits(a, a + 3)
        {
            best = Some((a + 3, c, d));
            let mut b = a + 3;
            while b < n {
                match fits(a, b + 1) {
                    Some((c, d)) => {
                        b += 1;
                        best = Some((b, c, d));
                    }
                    None => break,
                }
            }
        }
        match best {
            Some((b, c, dir)) => {
                let (pa, pb) = (p(a), p(b));
                let a0 = (pa[1] - c.center[1]).atan2(pa[0] - c.center[0]);
                let a1 = (pb[1] - c.center[1]).atan2(pb[0] - c.center[0]);
                // sweep in the travel direction (dir > 0: CCW about the centre)
                let mut sweep = if dir > 0.0 { a1 - a0 } else { a0 - a1 };
                while sweep <= 0.0 {
                    sweep += std::f64::consts::TAU;
                }
                let segs = ((sweep / step_for(c.radius)).ceil() as usize).max(1);
                let h = sweep / (2.0 * segs as f64);
                let at = |ang: f64, rad: f64| [c.center[0] + rad * ang.cos(), c.center[1] + rad * ang.sin()];
                seq.push((pa, true));
                if dir > 0.0 {
                    // turns toward the material: inscribed chords
                    counts.1 += 1;
                    for k in 1..segs {
                        seq.push((at(a0 + 2.0 * h * k as f64, c.radius), true));
                    }
                } else {
                    // turns away from the material (void side): circumscribed tangent polyline
                    counts.0 += 1;
                    let rad = (c.radius + s.hole_clearance) / h.cos();
                    for k in 0..segs {
                        seq.push((at(a0 - h * (2 * k + 1) as f64, rad), true));
                    }
                }
                if b == n {
                    seq[0].1 = true;
                    break;
                }
                a = b;
                after_arc = true;
            }
            None => {
                seq.push((p(a), after_arc));
                after_arc = false;
                a += 1;
            }
        }
    }
    simplify_seq(&seq, s.simplify)
}

/// RDP over the runs between fixed points (cyclic).
fn simplify_seq(seq: &[(P2, bool)], tol: f64) -> Ring {
    let n = seq.len();
    if tol <= 0.0 || n < 4 {
        return seq.iter().map(|q| q.0).collect();
    }
    let mut fixed: Vec<usize> = (0..n).filter(|&i| seq[i].1).collect();
    if fixed.is_empty() {
        // index 0 is the sharpest corner; also fix the farthest vertex from it
        let far = (0..n).fold(0, |b, i| if geom::dist(seq[i].0, seq[0].0) > geom::dist(seq[b].0, seq[0].0) { i } else { b });
        fixed = if far == 0 { vec![0] } else { vec![0, far] };
    }
    let mut out = Ring::with_capacity(n);
    for k in 0..fixed.len() {
        let (f0, f1) = (fixed[k], fixed[(k + 1) % fixed.len()]);
        let len = if f1 > f0 { f1 - f0 } else { f1 + n - f0 };
        let stretch: Vec<P2> = (0..=len).map(|i| seq[(f0 + i) % n].0).collect();
        let simp = geom::rdp_open(&stretch, tol);
        out.extend_from_slice(&simp[..simp.len() - 1]);
    }
    out
}

fn to_f32(p: P2) -> [f32; 2] {
    [p[0] as f32, p[1] as f32]
}

/// Build the collider of a set of world-space (engine) triangles.
pub fn build_collider(tris: &[[[f64; 3]; 3]], s: &ColliderSettings) -> Result<(Collider2D, ColliderReport)> {
    let mut rep = ColliderReport { triangles_in: tris.len(), ..Default::default() };
    if tris.iter().flatten().flatten().any(|x| !x.is_finite()) {
        return Err(CookError::new("collider input has non-finite coordinates").hint("check the GLB (re-export it)"));
    }
    let valid = s.sagitta > 0.0 && s.sagitta.is_finite() && s.simplify >= 0.0 && s.hole_clearance >= 0.0;
    if !valid {
        return Err(
            CookError::new(format!("invalid collider settings {s:?}")).hint("sagitta must be > 0; simplify and hole_clearance >= 0")
        );
    }
    let (mut zlo, mut zhi) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in tris.iter().flatten() {
        zlo = zlo.min(p[2]);
        zhi = zhi.max(p[2]);
    }
    if tris.is_empty() {
        return Err(CookError::new("no triangles to build a collider from").hint("check the cook.toml `bodies` list"));
    }
    let mut contours: Vec<Ring> = Vec::new();
    match s.slab {
        None => {
            for t in tris {
                let nrm = tri_normal(t);
                if nrm[2].abs() <= 1e-4 * norm3(nrm) {
                    rep.triangles_edge_on += 1;
                    continue;
                }
                let mut c: Ring = t.iter().map(|q| [q[0], q[1]]).collect();
                if nrm[2] < 0.0 {
                    c.reverse();
                }
                contours.push(c);
            }
            rep.z_range = [zlo, zhi];
        }
        Some([lo, hi]) => {
            let nonempty = lo < hi; // false for NaN too
            if !nonempty {
                return Err(CookError::new(format!("collider slab [{lo}, {hi}] is empty"))
                    .hint("slab_mm = [lo, hi] with lo < hi (engine z = -CAD y)"));
            }
            let (lo, hi) = (lo.max(zlo), hi.min(zhi));
            let overlaps = lo < hi;
            if !overlaps {
                return Err(CookError::new(format!("collider slab does not overlap the part (part z range {zlo:.6}..{zhi:.6} m)"))
                    .hint("slab_mm is in engine z (mm) = -CAD y; check the part's depth extent with `gv_cook inspect`"));
            }
            let mut levels = vec![lo, hi];
            for t in tris {
                let nrm = tri_normal(t);
                if nrm[2].abs() <= 1e-4 * norm3(nrm) {
                    rep.triangles_edge_on += 1;
                    continue;
                }
                if nrm[2].abs() >= 0.999 * norm3(nrm) && t[0][2] > lo && t[0][2] < hi {
                    levels.push(t[0][2]);
                }
                let clipped = clip_z(t, lo, hi);
                if clipped.len() >= 3 {
                    let mut c: Ring = clipped.iter().map(|q| [q[0], q[1]]).collect();
                    if nrm[2] < 0.0 {
                        c.reverse();
                    }
                    contours.push(c);
                }
            }
            levels.sort_by(f64::total_cmp);
            levels.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
            for w in levels.windows(2) {
                let loops = section(tris, 0.5 * (w[0] + w[1]));
                rep.sections += 1;
                for sh in loops.simplify_shape(FillRule::EvenOdd) {
                    contours.extend(sh);
                }
            }
            rep.z_range = [lo, hi];
        }
    }
    if contours.is_empty() {
        return Err(CookError::new("nothing projects onto the physics plane (every face is edge-on)")
            .hint("parts must be modelled in the CAD front view: game plane = CAD XZ, depth = CAD Y"));
    }
    let union: Vec<Shape> = contours.simplify_shape(FillRule::NonZero);
    rep.silhouette_area = geom::shapes_area(&union);

    let mut counts = (0usize, 0usize);
    let mut rings: Vec<Ring> = Vec::new();
    for sh in &union {
        for r in sh {
            let c = geom::clean_ring(r, 1e-12);
            if c.len() < 3 {
                continue;
            }
            let pr = process_ring(&c, s, &mut rep.full_circles, &mut counts);
            if pr.len() >= 3 {
                rings.push(pr);
            }
        }
    }
    (rep.arcs_concave, rep.arcs_convex) = counts;
    let shapes: Vec<Shape> = rings.simplify_shape(FillRule::NonZero);
    if shapes.is_empty() {
        return Err(CookError::new("collider outline vanished after simplification").hint("lower collider.simplify_mm / sagitta_mm"));
    }
    let mut parts: Vec<Vec<P2>> = Vec::new();
    for sh in &shapes {
        // Constrained Delaunay → greedy merge into convex polygons. Long thin parts between
        // holes are kept on purpose: circumcentre refinement removes them but multiplies the
        // part count (beam: 70 → 239), which costs more in the physics broad/narrow phase.
        let del = sh.as_slice().triangulate().into_delaunay();
        let polys = if s.max_part_vertices >= 3 {
            del.to_convex_polygons_with_max_vertices(s.max_part_vertices, Default::default())
        } else {
            del.to_convex_polygons()
        };
        for mut poly in polys {
            poly = geom::clean_ring(&poly, 1e-12);
            if poly.len() < 3 {
                continue;
            }
            let a = geom::ring_area(&poly);
            if a < 0.0 {
                poly.reverse();
            }
            if a.abs() <= 1e-16 {
                continue; // sub-µm² sliver
            }
            parts.push(poly);
        }
    }
    if parts.is_empty() {
        return Err(CookError::new("convex decomposition produced no parts").hint("the silhouette is degenerate; inspect the GLB"));
    }
    rep.area = parts.iter().map(|q| geom::ring_area(q)).sum();
    rep.shapes = shapes.len();
    rep.holes = shapes.iter().map(|s| s.len() - 1).sum();
    rep.outline_vertices = shapes.iter().flatten().map(Vec::len).sum();
    rep.convex_parts = parts.len();
    rep.max_part_vertices = parts.iter().map(Vec::len).max().unwrap_or(0);
    let col = Collider2D {
        convex_parts: parts.iter().map(|q| q.iter().copied().map(to_f32).collect()).collect(),
        outlines: shapes.iter().flatten().map(|r| r.iter().copied().map(to_f32).collect()).collect(),
        z_range: [rep.z_range[0] as f32, rep.z_range[1] as f32],
        area: rep.area as f32,
    };
    Ok((col, rep))
}

/// Is `p` inside any convex part (with tolerance `eps` ≥ 0 meaning strictly inside by eps)?
pub fn collider_contains(c: &Collider2D, p: P2, eps: f64) -> bool {
    c.convex_parts.iter().any(|q| {
        let poly: Vec<P2> = q.iter().map(|v| [v[0] as f64, v[1] as f64]).collect();
        geom::point_in_convex(p, &poly, eps)
    })
}
