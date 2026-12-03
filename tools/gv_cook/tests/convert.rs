//! Converter tests on synthetic SolidCraft-like GLBs (CAD mm, Z up, root rot(-90° X)·scale(0.001)).
use gv_cook::collider::{ColliderSettings, collider_contains};
use gv_cook::config::{AnchorSpec, AnchorsCfg, AutoAnchors};
use gv_cook::convert::{ConvertSettings, Converted, convert};
use gv_cook::cook::part_json_text;
use gv_cook::glb::{WriteMesh, solidcraft_root, write_glb};
use gv_cook::mesh::MeshSettings;
use std::f64::consts::TAU;

type P2 = [f64; 2];

/// A solid in CAD space: a planar region in CAD XZ (the front view; CCW triangles, boundary
/// loops with the material on the left) extruded along CAD Y over `[y0, y1]` (mm).
struct Solid {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
}

fn extrude(tris: &[[P2; 3]], loops: &[Vec<P2>], y0: f64, y1: f64) -> Solid {
    let mut s = Solid { positions: vec![], indices: vec![] };
    let mut tri = |a: [f64; 3], b: [f64; 3], c: [f64; 3]| {
        for p in [a, b, c] {
            s.indices.push(s.positions.len() as u32);
            s.positions.push([p[0] as f32, p[1] as f32, p[2] as f32]);
        }
    };
    let at = |p: P2, y: f64| [p[0], y, p[1]];
    for t in tris {
        tri(at(t[0], y0), at(t[1], y0), at(t[2], y0)); // front (normal -Y_cad = +Z engine)
        tri(at(t[0], y1), at(t[2], y1), at(t[1], y1)); // back
    }
    for l in loops {
        for i in 0..l.len() {
            let (p, q) = (l[i], l[(i + 1) % l.len()]);
            tri(at(p, y0), at(q, y1), at(q, y0));
            tri(at(p, y0), at(p, y1), at(q, y1));
        }
    }
    s
}

fn rect(x0: f64, z0: f64, x1: f64, z1: f64) -> (Vec<[P2; 3]>, Vec<Vec<P2>>) {
    let (a, b, c, d) = ([x0, z0], [x1, z0], [x1, z1], [x0, z1]);
    (vec![[a, b, c], [a, c, d]], vec![vec![a, b, c, d]])
}

/// Square [-20, 20]² mm with a round hole (centre `hc`, radius `r`, `n` segments), as a
/// triangle strip between the hole and the square (rays from the hole centre).
fn plate_with_hole(hc: P2, r: f64, n: usize) -> (Vec<[P2; 3]>, Vec<Vec<P2>>) {
    let half = 20.0;
    let ray = |a: f64| -> P2 {
        let d = [a.cos(), a.sin()];
        let t = [
            (if d[0] > 0.0 { half - hc[0] } else { -half - hc[0] }) / d[0],
            (if d[1] > 0.0 { half - hc[1] } else { -half - hc[1] }) / d[1],
        ];
        let t = t.iter().copied().filter(|x| x.is_finite() && *x > 0.0).fold(f64::INFINITY, f64::min);
        [hc[0] + t * d[0], hc[1] + t * d[1]]
    };
    let corners = [[half, half], [-half, half], [-half, -half], [half, -half]];
    let ang = |p: P2| (p[1] - hc[1]).atan2(p[0] - hc[0]).rem_euclid(TAU);
    let inner: Vec<P2> = (0..n).map(|i| TAU * i as f64 / n as f64).map(|a| [hc[0] + r * a.cos(), hc[1] + r * a.sin()]).collect();
    let mut tris = Vec::new();
    let mut outer = Vec::new();
    for i in 0..n {
        let (a0, a1) = (TAU * i as f64 / n as f64, TAU * (i + 1) as f64 / n as f64);
        let (o0, o1) = (ray(a0), ray(a1));
        outer.push(o0);
        let mut prev = o0;
        let mut cs: Vec<P2> = corners.iter().copied().filter(|c| ang(*c) > a0 && ang(*c) < a1).collect();
        cs.sort_by(|a, b| ang(*a).total_cmp(&ang(*b)));
        for c in cs {
            tris.push([inner[i], prev, c]);
            outer.push(c);
            prev = c;
        }
        tris.push([inner[i], prev, o1]);
        tris.push([inner[i], o1, inner[(i + 1) % n]]);
    }
    let hole: Vec<P2> = inner.iter().rev().copied().collect();
    (tris, vec![outer, hole])
}

fn glb(bodies: &[(&str, &Solid)]) -> Vec<u8> {
    let meshes: Vec<WriteMesh> = bodies
        .iter()
        .map(|(name, s)| WriteMesh { name, material: Some("pm/test"), positions: &s.positions, normals: None, indices: &s.indices })
        .collect();
    write_glb("design", solidcraft_root(), &meshes)
}

fn settings(name: &str) -> ConvertSettings {
    ConvertSettings {
        name: name.into(),
        mesh_asset: format!("core:/meshes/{name}.gvmesh"),
        collider_asset: format!("core:/colliders/{name}.gvcol"),
        bodies: None,
        mesh: MeshSettings::default(),
        collider: Some(ColliderSettings::default()),
        density: Some(1000.0),
        mass: None,
        anchors: AnchorsCfg::default(),
    }
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

#[test]
fn axis_and_unit_conversion() {
    // box: CAD x 10..30 mm, y (depth) -2..2 mm, z (up) 5..15 mm
    let (t, l) = rect(10.0, 5.0, 30.0, 15.0);
    let s = extrude(&t, &l, -2.0, 2.0);
    let c = convert(&glb(&[("Box", &s)]), None, &settings("box")).unwrap();
    // engine = (x, z, -y) / 1000
    let bb = c.mesh.aabb;
    let want = [[0.01, 0.005, -0.002], [0.03, 0.015, 0.002]];
    for k in 0..3 {
        assert!(close(bb[0][k] as f64, want[0][k], 1e-9) && close(bb[1][k] as f64, want[1][k], 1e-9), "aabb {bb:?}");
    }
    // the CAD front face (normal -Y) faces the camera (+Z engine); the top (+Z CAD) is +Y engine
    let has = |n: [f32; 3]| c.mesh.vertices.iter().any(|v| v.normal == n);
    assert!(has([0.0, 0.0, 1.0]) && has([0.0, 1.0, 0.0]) && has([0.0, 0.0, -1.0]), "normals");
    let col = c.collider.as_ref().unwrap();
    assert!(close(col.area as f64, 2e-4, 1e-10), "area {}", col.area);
    assert_eq!(col.z_range, [-0.002, 0.002]);
    assert_eq!(col.convex_parts.len(), 1);
    // mass: 20 × 10 × 4 mm³ × 1000 kg/m³
    let m = &c.report.mass;
    assert_eq!(m.source, "mesh");
    assert!(close(m.mass, 8e-4, 1e-12), "mass {}", m.mass);
    assert!(close(m.center_of_mass[0], 0.02, 1e-12) && close(m.center_of_mass[1], 0.01, 1e-12));
    let izz = m.mass * (0.02f64.powi(2) + 0.01f64.powi(2)) / 12.0;
    assert!(close(m.inertia, izz, 1e-9 * izz), "{} vs {izz}", m.inertia);
    assert_eq!(c.part.center_of_mass, Some([0.02, 0.01]));
}

fn plate() -> (Vec<u8>, P2, f64) {
    let (hc, r) = ([8.0, 3.0], 5.0);
    let (t, l) = plate_with_hole(hc, r, 48);
    let s = extrude(&t, &l, -2.0, 2.0);
    (glb(&[("Plate", &s)]), [hc[0] * 1e-3, hc[1] * 1e-3], r * 1e-3)
}

#[test]
fn hole_is_preserved_and_area_matches() {
    let (g, hc, r) = plate();
    let mut s = settings("plate");
    s.anchors = AnchorsCfg { auto: AutoAnchors::Index, ..Default::default() };
    let c: Converted = convert(&g, None, &s).unwrap();
    let col = c.collider.as_ref().unwrap();
    let rep = c.report.collider.as_ref().unwrap();
    assert_eq!(rep.holes, 1, "{rep:?}");
    assert!(col.convex_parts.len() > 1);
    // a point in the hole is outside every convex part
    assert!(!collider_contains(col, hc, 0.0), "hole centre is covered");
    // ... and so is every point just inside the tessellated hole wall (the CAD tessellation is
    // inscribed in the true circle; the collider circumscribes the fitted circle, never shrinks it)
    for k in 0..360 {
        let a = TAU * k as f64 / 360.0;
        let p = [hc[0] + (r - 1e-6) * a.cos(), hc[1] + (r - 1e-6) * a.sin()];
        assert!(!collider_contains(col, p, 0.0), "point at r-1µm, angle {k}° is covered");
    }
    // material just outside the hole (beyond the circumscribed polygon) is covered
    let s_ = ColliderSettings::default().sagitta;
    for k in 0..36 {
        let a = TAU * k as f64 / 36.0;
        let p = [hc[0] + (r + 2.0 * s_) * a.cos(), hc[1] + (r + 2.0 * s_) * a.sin()];
        assert!(collider_contains(col, p, 0.0), "material at angle {k}° is not covered");
    }
    // union of convex parts == outline area ≈ silhouette area ≈ analytic area
    let parts_area: f64 = col
        .convex_parts
        .iter()
        .map(|q| {
            let n = q.len();
            (0..n).map(|i| q[i][0] as f64 * q[(i + 1) % n][1] as f64 - q[(i + 1) % n][0] as f64 * q[i][1] as f64).sum::<f64>() * 0.5
        })
        .sum();
    assert!(close(parts_area, col.area as f64, 1e-6 * parts_area), "{parts_area} vs {}", col.area);
    let rel = (rep.area - rep.silhouette_area).abs() / rep.silhouette_area;
    assert!(rel < 2e-3, "collider {} vs silhouette {} ({rel})", rep.area, rep.silhouette_area);
    let analytic = 0.04 * 0.04 - std::f64::consts::PI * r * r;
    assert!((rep.area - analytic).abs() / analytic < 2e-3, "{} vs {analytic}", rep.area);
    // every convex part is CCW and convex
    for q in &col.convex_parts {
        let n = q.len();
        for i in 0..n {
            let (a, b, c) = (q[i], q[(i + 1) % n], q[(i + 2) % n]);
            let cr = (b[0] - a[0]) as f64 * (c[1] - b[1]) as f64 - (b[1] - a[1]) as f64 * (c[0] - b[0]) as f64;
            assert!(cr >= -1e-14, "part not convex/CCW: {q:?}");
        }
    }
    // the hole becomes an anchor at its centre
    let a = c.part.anchors["hole.0"];
    assert!(close(a[0] as f64, hc[0], 1e-7) && close(a[1] as f64, hc[1], 1e-7), "{a:?}");
    assert!(c.report.holes[0].radius > 0.0049 && c.report.holes[0].radius < 0.0050001);
}

#[test]
fn hole_clearance_enlarges_the_hole() {
    let (g, hc, r) = plate();
    let mut s = settings("plate");
    s.collider.as_mut().unwrap().hole_clearance = 1e-4;
    let c = convert(&g, None, &s).unwrap();
    let col = c.collider.as_ref().unwrap();
    for k in 0..72 {
        let a = TAU * k as f64 / 72.0;
        assert!(!collider_contains(col, [hc[0] + (r + 0.9e-4) * a.cos(), hc[1] + (r + 0.9e-4) * a.sin()], 0.0));
    }
}

#[test]
fn output_is_deterministic() {
    let (g, _, _) = plate();
    let mut s = settings("plate");
    s.anchors.points.insert("pin".into(), AnchorSpec::Near { near: [8.5, 3.0], max_distance_mm: None });
    let a = convert(&g, None, &s).unwrap();
    let b = convert(&plate().0, None, &s).unwrap();
    assert_eq!(a.mesh_bytes, b.mesh_bytes);
    assert_eq!(a.collider_bytes, b.collider_bytes);
    assert_eq!(part_json_text(&a.part), part_json_text(&b.part));
    assert_eq!(a.part.anchors["pin"], a.part.anchors["hole"]);
    // and the cooked files decode back to what was built
    assert_eq!(gv_assets::decode_mesh(&a.mesh_bytes).unwrap(), a.mesh);
    assert_eq!(gv_assets::decode_collider(a.collider_bytes.as_ref().unwrap()).unwrap(), *a.collider.as_ref().unwrap());
}

#[test]
fn lods_reduce_triangles_and_stay_valid() {
    let (g, _, _) = plate();
    let c = convert(&g, None, &settings("plate")).unwrap();
    c.mesh.validate().unwrap();
    let t: Vec<usize> = (0..c.mesh.lods.len()).map(|l| c.mesh.triangle_count(l)).collect();
    assert!(!t.is_empty() && t.windows(2).all(|w| w[1] as f64 <= 0.8 * w[0] as f64), "{t:?}");
    assert_eq!(c.mesh.lods[0][0].material, "pm/test");
    // glTF defaults for a material without PBR factors
    assert_eq!(c.report.material_params["pm/test"]["metallic"], 1.0);
    assert_eq!(c.report.material_params["pm/test"]["base_color"], serde_json::json!([1.0, 1.0, 1.0, 1.0]));
}

#[test]
fn slab_selects_depth_range() {
    // L-shaped part: plate A (depth -2..2 mm) and a tall post B behind it (depth 2..6 mm CAD y,
    // i.e. engine z -6..-2 mm)
    let (ta, la) = rect(0.0, 0.0, 40.0, 10.0);
    let (tb, lb) = rect(0.0, 0.0, 10.0, 30.0);
    let a = extrude(&ta, &la, -2.0, 2.0);
    let b = extrude(&tb, &lb, 2.0, 6.0);
    let g = glb(&[("A", &a), ("B", &b)]);
    let area = |slab: Option<[f64; 2]>| {
        let mut s = settings("l");
        s.collider.as_mut().unwrap().slab = slab;
        let c = convert(&g, None, &s).unwrap();
        (c.report.collider.unwrap().area * 1e6, c.collider.unwrap().z_range)
    };
    let (all, zr) = area(None);
    assert!(close(all, 40.0 * 10.0 + 10.0 * 20.0, 1e-4), "{all}");
    assert_eq!(zr, [-0.006, 0.002]);
    let (front, zr) = area(Some([0.0, 0.002]));
    assert!(close(front, 400.0, 1e-4), "{front}");
    assert_eq!(zr, [0.0, 0.002]);
    let (back, _) = area(Some([-0.005, -0.003]));
    assert!(close(back, 300.0, 1e-4), "{back}");
    // a slab that misses the part is an error with a hint
    let mut s = settings("l");
    s.collider.as_mut().unwrap().slab = Some([0.01, 0.02]);
    let e = convert(&g, None, &s).err().unwrap();
    assert!(e.message.contains("slab") && e.hint.is_some(), "{e}");
}

#[test]
fn body_selection_and_errors() {
    let (ta, la) = rect(0.0, 0.0, 40.0, 10.0);
    let a = extrude(&ta, &la, -2.0, 2.0);
    let g = glb(&[("A", &a)]);
    let mut s = settings("x");
    s.bodies = Some(vec!["Nope".into()]);
    let e = convert(&g, None, &s).err().unwrap();
    assert!(e.message.contains("Nope") && e.hint.as_deref().unwrap().contains("\"A\""), "{e}");
    let mut s = settings("x");
    s.anchors.points.insert("pin".into(), AnchorSpec::Near { near: [100.0, 0.0], max_distance_mm: None });
    let e = convert(&g, None, &s).err().unwrap();
    assert!(e.message.contains("no hole centre"), "{e}");
    assert!(convert(b"not a glb", None, &settings("x")).is_err());
    // no collider, explicit mass
    let mut s = settings("x");
    s.collider = None;
    s.mass = Some(2.0);
    let c = convert(&g, None, &s).unwrap();
    assert!(c.collider.is_none() && c.part.collider.is_none());
    assert_eq!(c.part.mass, Some(2.0));
}
