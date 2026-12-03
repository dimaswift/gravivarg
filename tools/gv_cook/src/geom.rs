//! 2D geometry helpers (f64, metres): rings, areas, point tests, RDP, circle fits.
pub type P2 = [f64; 2];
/// A closed polygon ring (first point not repeated at the end).
pub type Ring = Vec<P2>;
/// `[outer (CCW), holes (CW)...]`
pub type Shape = Vec<Ring>;

pub fn sub(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}
pub fn cross(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
pub fn dist(a: P2, b: P2) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Signed area (CCW positive).
pub fn ring_area(r: &[P2]) -> f64 {
    let n = r.len();
    (0..n).map(|i| cross(r[i], r[(i + 1) % n])).sum::<f64>() * 0.5
}
pub fn shapes_area(s: &[Shape]) -> f64 {
    s.iter().map(|sh| sh.iter().map(|r| ring_area(r)).sum::<f64>()).sum()
}

/// Even-odd point-in-polygon over all rings of all shapes.
pub fn point_in_shapes(p: P2, shapes: &[Shape]) -> bool {
    let mut inside = false;
    for r in shapes.iter().flatten() {
        let n = r.len();
        for i in 0..n {
            let (a, b) = (r[i], r[(i + 1) % n]);
            if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]) {
                inside = !inside;
            }
        }
    }
    inside
}

/// Point inside (or on) a CCW convex polygon, with tolerance `eps` (positive = stricter).
pub fn point_in_convex(p: P2, poly: &[P2], eps: f64) -> bool {
    let n = poly.len();
    (0..n).all(|i| {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let e = sub(b, a);
        cross(e, sub(p, a)) / e[0].hypot(e[1]).max(1e-300) >= eps
    })
}

/// Distance from `p` to segment `ab`.
pub fn seg_dist(p: P2, a: P2, b: P2) -> f64 {
    let d = sub(b, a);
    let l2 = d[0] * d[0] + d[1] * d[1];
    let t = if l2 == 0.0 { 0.0 } else { ((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2 };
    let t = t.clamp(0.0, 1.0);
    dist(p, [a[0] + t * d[0], a[1] + t * d[1]])
}

/// Ramer–Douglas–Peucker on an open polyline; keeps both ends.
pub fn rdp_open(pts: &[P2], tol: f64) -> Vec<P2> {
    if pts.len() <= 2 || tol <= 0.0 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (mut imax, mut dmax) = (0, 0.0);
        for i in a + 1..b {
            let d = seg_dist(pts[i], pts[a], pts[b]);
            if d > dmax {
                dmax = d;
                imax = i;
            }
        }
        if dmax > tol {
            keep[imax] = true;
            stack.push((a, imax));
            stack.push((imax, b));
        }
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// Remove consecutive duplicates (closer than `eps`) and points on a straight line between their
/// neighbours (deviation below `eps`). Keeps ring orientation.
pub fn clean_ring(r: &[P2], eps: f64) -> Ring {
    let mut out: Ring = Vec::with_capacity(r.len());
    for &p in r {
        if out.last().is_none_or(|&q| dist(p, q) > eps) {
            out.push(p);
        }
    }
    while out.len() > 1 && dist(out[0], out[out.len() - 1]) <= eps {
        out.pop();
    }
    // collinear removal until stable (stepping back after a removal; wrap-around via the outer loop)
    loop {
        let before = out.len();
        let mut i = 0;
        while out.len() >= 4 && i < out.len() {
            let n = out.len();
            if seg_dist(out[i], out[(i + n - 1) % n], out[(i + 1) % n]) <= eps {
                out.remove(i);
                i = i.saturating_sub(1);
            } else {
                i += 1;
            }
        }
        if out.len() == before {
            break;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circle {
    pub center: P2,
    pub radius: f64,
}

/// Algebraic (Kåsa) least-squares circle fit, computed around the centroid for conditioning.
/// Returns the circle and the max |distance - r| over the points.
pub fn fit_circle(pts: &[P2]) -> Option<(Circle, f64)> {
    if pts.len() < 3 {
        return None;
    }
    let n = pts.len() as f64;
    let (mx, my) = (pts.iter().map(|p| p[0]).sum::<f64>() / n, pts.iter().map(|p| p[1]).sum::<f64>() / n);
    let (mut suu, mut svv, mut suv, mut suuu, mut svvv, mut suvv, mut svuu) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for p in pts {
        let (u, v) = (p[0] - mx, p[1] - my);
        suu += u * u;
        svv += v * v;
        suv += u * v;
        suuu += u * u * u;
        svvv += v * v * v;
        suvv += u * v * v;
        svuu += v * u * u;
    }
    let det = suu * svv - suv * suv;
    let scale = (suu + svv).max(1e-300);
    if det.abs() <= 1e-12 * scale * scale {
        return None; // collinear
    }
    let r1 = 0.5 * (suuu + suvv);
    let r2 = 0.5 * (svvv + svuu);
    let uc = (r1 * svv - r2 * suv) / det;
    let vc = (suu * r2 - suv * r1) / det;
    let radius = (uc * uc + vc * vc + (suu + svv) / n).sqrt();
    let center = [uc + mx, vc + my];
    if !radius.is_finite() || !center[0].is_finite() || !center[1].is_finite() {
        return None;
    }
    let dev = pts.iter().map(|p| (dist(*p, center) - radius).abs()).fold(0.0, f64::max);
    Some((Circle { center, radius }, dev))
}

/// Polygon centroid and second moment about the origin (∫ x² + y² dA) of shapes with holes.
pub fn shapes_moments(shapes: &[Shape]) -> (f64, P2, f64) {
    let (mut a, mut cx, mut cy, mut j) = (0.0, 0.0, 0.0, 0.0);
    for r in shapes.iter().flatten() {
        let n = r.len();
        for i in 0..n {
            let (p, q) = (r[i], r[(i + 1) % n]);
            let c = cross(p, q);
            a += c * 0.5;
            cx += (p[0] + q[0]) * c / 6.0;
            cy += (p[1] + q[1]) * c / 6.0;
            j += c * (p[0] * p[0] + p[0] * q[0] + q[0] * q[0] + p[1] * p[1] + p[1] * q[1] + q[1] * q[1]) / 12.0;
        }
    }
    let c = if a.abs() > 0.0 { [cx / a, cy / a] } else { [0.0, 0.0] };
    (a, c, j)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn circle_fit_exact() {
        let pts: Vec<P2> = (0..7)
            .map(|k| {
                let a = 0.3 + k as f64 * 0.2;
                [0.01 + 0.004 * a.cos(), -0.02 + 0.004 * a.sin()]
            })
            .collect();
        let (c, dev) = fit_circle(&pts).unwrap();
        assert!((c.radius - 0.004).abs() < 1e-12 && dev < 1e-12, "{c:?} {dev}");
        assert!(fit_circle(&[[0.0, 0.0], [1.0, 1.0], [2.0, 2.0]]).is_none());
    }
    #[test]
    fn moments_of_square() {
        let sq: Shape = vec![vec![[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]]];
        let (a, c, j) = shapes_moments(&[sq]);
        assert!((a - 4.0).abs() < 1e-12 && c == [0.0, 0.0]);
        assert!((j - 8.0 / 3.0).abs() < 1e-12); // ∫(x²+y²) over [-1,1]² = 8/3
    }
    #[test]
    fn rdp_and_clean() {
        let line: Vec<P2> = (0..10).map(|i| [i as f64, 0.0]).collect();
        assert_eq!(rdp_open(&line, 0.1).len(), 2);
        let sq = vec![[0.0, 0.0], [0.5, 0.0], [1.0, 0.0], [1.0, 1.0], [1.0, 1.0], [0.0, 1.0]];
        assert_eq!(clean_ring(&sq, 1e-9).len(), 4);
    }
}
