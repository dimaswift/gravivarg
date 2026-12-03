//! Mass, centre of mass (engine XY) and inertia about engine Z through the COM.
//!
//! Sources, best first (the one used is reported as `mass_source`):
//! 1. `cad_exact` — SolidCraft `assembly.mass_properties` of the design's own bodies (exact B-rep
//!    integrals) when they are exactly the cooked bodies. Engine `Izz` = CAD `Iyy` (front view).
//! 2. `cad_volume` — per body: CAD volume and material density, COM and inertia from the closed
//!    render mesh (inertia scaled by `V_cad / V_mesh`); used when the cooked bodies are a
//!    subset of the design's bodies, or per-body densities differ under a `density` override.
//! 3. `mesh` — closed-mesh integrals (divergence theorem) of the GLB triangles, per body.
//! 4. `polygon` — collider area × depth extent (open meshes, synthetic inputs).
//!
//! `density` (kg/m³) in cook.toml replaces the CAD materials (uniformly); `mass` (kg) rescales
//! the result. Without either, the CAD materials' densities are used.
use crate::cad::{CadData, cad_to_engine};
use crate::geom::{self, Shape};
use crate::glb::GlbBody;
use crate::mesh::volume_integrals;
use crate::{CookError, Result};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

/// Density used when nothing else is known (water), with a warning.
pub const FALLBACK_DENSITY: f64 = 1000.0;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MassProps {
    /// kg
    pub mass: f64,
    /// Engine XY, m.
    pub center_of_mass: [f64; 2],
    /// Engine z of the COM (not stored in PartDef), m.
    pub center_of_mass_z: f64,
    /// kg·m² about engine Z through the COM.
    pub inertia: f64,
    /// m³ (of the source used)
    pub volume: f64,
    /// kg/m³ actually applied (mass / volume)
    pub density: f64,
    pub source: &'static str,
    /// Closed render-mesh volume, m³ (cross-check against CAD), if the mesh is closed.
    pub mesh_volume: Option<f64>,
    pub warnings: Vec<String>,
}

/// Is the triangle soup a closed, consistently oriented surface? Vertices are welded by exact
/// position (SolidCraft splits vertices at creases but shares bit-identical positions).
pub fn is_closed(tris: &[[[f64; 3]; 3]]) -> bool {
    if tris.is_empty() {
        return false;
    }
    let mut ids: HashMap<[u64; 3], u32> = HashMap::new();
    let mut id = |p: [f64; 3]| -> u32 {
        let n = ids.len() as u32;
        *ids.entry([p[0].to_bits(), p[1].to_bits(), p[2].to_bits()]).or_insert(n)
    };
    // directed edge balance: every (a,b) must be matched by a (b,a)
    let mut bal: HashMap<(u32, u32), i64> = HashMap::new();
    for t in tris {
        let v = [id(t[0]), id(t[1]), id(t[2])];
        for k in 0..3 {
            let (a, b) = (v[k], v[(k + 1) % 3]);
            if a == b {
                continue;
            }
            *bal.entry((a.min(b), a.max(b))).or_insert(0) += if a < b { 1 } else { -1 };
        }
    }
    bal.values().all(|&c| c == 0) // order-independent reduction: deterministic
}

pub struct MassInput<'a> {
    pub bodies: &'a [&'a GlbBody],
    pub cad: Option<&'a CadData>,
    /// Collider shapes (engine XY) and depth extent for the polygon fallback.
    pub shapes: Option<(&'a [Shape], [f64; 2])>,
    pub density: Option<f64>,
    pub mass: Option<f64>,
}

/// Closed-mesh integrals of one body per unit density: volume, COM, ∫(x²+y²)dV about the origin.
fn body_integrals(b: &GlbBody) -> Option<(f64, [f64; 3], f64)> {
    let tris: Vec<[[f64; 3]; 3]> = b.triangles().collect();
    if !is_closed(&tris) {
        return None;
    }
    let (v, c, j) = volume_integrals(tris.iter().copied());
    (v > 0.0 && v.is_finite()).then_some((v, c, j))
}

/// Combine bodies `(mass, com, ∫(x²+y²)dm about the origin)` → (mass, com, Izz about the COM).
fn combine(items: &[(f64, [f64; 3], f64)]) -> (f64, [f64; 3], f64) {
    let m: f64 = items.iter().map(|i| i.0).sum();
    let mut c = [0.0; 3];
    for (mi, ci, _) in items {
        for k in 0..3 {
            c[k] += mi * ci[k] / m;
        }
    }
    let j0: f64 = items.iter().map(|i| i.2).sum();
    (m, c, j0 - m * (c[0] * c[0] + c[1] * c[1]))
}

pub fn compute(inp: &MassInput) -> Result<MassProps> {
    let mut warnings = Vec::new();
    let names: BTreeSet<&str> = inp.bodies.iter().map(|b| b.name.as_str()).collect();
    let ints: Vec<Option<(f64, [f64; 3], f64)>> = inp.bodies.iter().map(|b| body_integrals(b)).collect();
    let all_closed = ints.iter().all(Option::is_some);
    let mesh_volume = all_closed.then(|| ints.iter().flatten().map(|i| i.0).sum::<f64>());

    let cad_body = |name: &str| inp.cad.and_then(|c| c.bodies.iter().find(|b| b.name == name));
    let cad_density = |name: &str| cad_body(name).and_then(|b| b.density_g_cm3).map(|d| d * 1000.0);
    let have_cad = inp.bodies.iter().all(|b| cad_body(&b.name).is_some_and(|c| c.volume_mm3.is_some_and(|v| v > 0.0)));
    for b in inp.bodies {
        if let Some(cb) = cad_body(&b.name)
            && inp.density.is_none()
            && inp.mass.is_none()
            && cb.material.as_deref().is_none_or(|m| m.eq_ignore_ascii_case("default"))
        {
            warnings.push(format!(
                "body '{}' has no CAD material (density {:?} g/cm³); set `density` in cook.toml or a material in the design",
                b.name, cb.density_g_cm3
            ));
        }
    }
    let uniform_cad_density = {
        let ds: Vec<f64> = inp.bodies.iter().filter_map(|b| cad_density(&b.name)).collect();
        (!ds.is_empty() && ds.len() == inp.bodies.len() && ds.iter().all(|d| (d - ds[0]).abs() <= 1e-9 * ds[0])).then(|| ds[0])
    };
    let rho_of = |name: &str| inp.density.or_else(|| cad_density(name)).unwrap_or(FALLBACK_DENSITY);
    if inp.density.is_none() && inp.mass.is_none() && inp.bodies.iter().any(|b| cad_density(&b.name).is_none()) {
        warnings.push(format!("no density known for some bodies: using {FALLBACK_DENSITY} kg/m³; set `density` or `mass` in cook.toml"));
    }
    let cad_volume = |name: &str| cad_body(name).and_then(|b| b.volume_mm3).unwrap_or(0.0) * 1e-9;

    // (mass, com, inertia about the COM, volume, source)
    let mut result: Option<(f64, [f64; 3], f64, f64, &'static str)> = None;
    // 1. CAD exact
    if let Some(cad) = inp.cad
        && let Some(o) = &cad.occurrence0
        && let Some(it) = o.inertia_kg_mm2
        && o.bodies.iter().map(String::as_str).collect::<BTreeSet<_>>() == names
        && have_cad
        && o.mass_kg > 0.0
    {
        let volume: f64 = inp.bodies.iter().map(|b| cad_volume(&b.name)).sum();
        let com = cad_to_engine(o.center_of_mass_mm);
        let izz = it[1][1] * 1e-6; // engine Z = CAD -Y: Izz(engine) = Iyy(CAD)
        match (inp.density, uniform_cad_density) {
            (None, _) => result = Some((o.mass_kg, com, izz, volume, "cad_exact")),
            (Some(rho), Some(_)) => result = Some((rho * volume, com, izz * rho * volume / o.mass_kg, volume, "cad_exact")),
            _ => {} // mixed CAD densities + one override density: the COM moves; per-body route below
        }
    }
    // 2. CAD volumes, mesh shape (each body's mesh integrals scaled to its CAD volume)
    if result.is_none() && have_cad && all_closed {
        let items: Vec<_> = inp
            .bodies
            .iter()
            .zip(ints.iter().flatten())
            .map(|(b, (vm, c, j))| {
                let (vc, rho) = (cad_volume(&b.name), rho_of(&b.name));
                (rho * vc, *c, rho * j * vc / vm)
            })
            .collect();
        let (m, c, i) = combine(&items);
        result = Some((m, c, i, inp.bodies.iter().map(|b| cad_volume(&b.name)).sum(), "cad_volume"));
    }
    // 3. closed meshes
    if result.is_none() && all_closed {
        let items: Vec<_> =
            inp.bodies.iter().zip(ints.iter().flatten()).map(|(b, (v, c, j))| (rho_of(&b.name) * v, *c, rho_of(&b.name) * j)).collect();
        let (m, c, i) = combine(&items);
        result = Some((m, c, i, mesh_volume.unwrap_or(0.0), "mesh"));
    }
    // 4. collider polygon × depth
    if result.is_none()
        && let Some((shapes, [z0, z1])) = inp.shapes
    {
        let (a, c, j) = geom::shapes_moments(shapes);
        let t = z1 - z0;
        if a > 0.0 && t > 0.0 {
            let rho = inp.density.or(uniform_cad_density).unwrap_or(FALLBACK_DENSITY);
            let v = a * t;
            let j_com = j - a * (c[0] * c[0] + c[1] * c[1]);
            result = Some((rho * v, [c[0], c[1], 0.5 * (z0 + z1)], rho * t * j_com, v, "polygon"));
            warnings.push("mass from the collider polygon × depth (render mesh is not closed): approximate".to_string());
        }
    }
    let Some((mut mass, com, mut inertia, volume, source)) = result else {
        return Err(CookError::new("cannot compute mass: no CAD mass data, the mesh is not closed and there is no collider")
            .hint("enable the collider or export closed bodies; or set `mass` and accept a polygon estimate"));
    };
    if let Some(m) = inp.mass {
        inertia *= m / mass;
        mass = m;
    }
    if let (Some(vm), true) = (mesh_volume, source.starts_with("cad")) {
        let rel = (vm - volume).abs() / volume.max(1e-300);
        if rel > 0.02 {
            warnings.push(format!("render mesh volume differs from CAD volume by {:.1}% (coarse tessellation?)", rel * 100.0));
        }
    }
    if !(mass.is_finite() && mass > 0.0 && inertia.is_finite() && inertia > 0.0 && com.iter().all(|x| x.is_finite())) {
        return Err(CookError::new(format!("invalid mass properties: mass {mass}, inertia {inertia}, com {com:?} ({source})"))
            .hint("check that the cooked bodies are closed solids and the density/mass settings are positive"));
    }
    Ok(MassProps {
        mass,
        center_of_mass: [com[0], com[1]],
        center_of_mass_z: com[2],
        inertia,
        volume,
        density: mass / volume,
        source,
        mesh_volume,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glb::GlbPrimitive;

    /// Axis-aligned box [x0,x1]×[y0,y1]×[z0,z1], outward CCW triangles.
    pub fn box_body(lo: [f64; 3], hi: [f64; 3]) -> GlbBody {
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        let c = |i: usize| {
            [if i & 1 == 0 { lo[0] } else { hi[0] }, if i & 2 == 0 { lo[1] } else { hi[1] }, if i & 4 == 0 { lo[2] } else { hi[2] }]
        };
        for i in 0..8 {
            positions.push(c(i));
        }
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        for q in quads {
            indices.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
        }
        GlbBody {
            name: "Box".into(),
            path: "Box".into(),
            primitives: vec![GlbPrimitive { material: None, positions, normals: None, indices }],
        }
    }

    #[test]
    fn mesh_box_mass() {
        let b = box_body([0.0, 0.0, -0.005], [0.02, 0.01, 0.005]);
        let tris: Vec<_> = b.triangles().collect();
        assert!(is_closed(&tris));
        let (v, _, _) = volume_integrals(tris.iter().copied());
        assert!((v - 0.02 * 0.01 * 0.01).abs() < 1e-15, "{v}");
        let p = compute(&MassInput { bodies: &[&b], cad: None, shapes: None, density: Some(1000.0), mass: None }).unwrap();
        assert_eq!(p.source, "mesh");
        assert!((p.mass - 2e-3).abs() < 1e-12);
        assert!((p.center_of_mass[0] - 0.01).abs() < 1e-12 && (p.center_of_mass[1] - 0.005).abs() < 1e-12);
        let expect = p.mass * (0.02f64.powi(2) + 0.01f64.powi(2)) / 12.0;
        assert!((p.inertia - expect).abs() < 1e-12 * expect.max(1e-12) + 1e-18, "{} vs {expect}", p.inertia);
        // mass override rescales inertia
        let q = compute(&MassInput { bodies: &[&b], cad: None, shapes: None, density: None, mass: Some(4e-3) }).unwrap();
        assert!((q.inertia - 2.0 * expect).abs() < 1e-15);
    }

    #[test]
    fn open_mesh_falls_back_to_polygon() {
        let mut b = box_body([0.0, 0.0, -0.005], [0.02, 0.01, 0.005]);
        b.primitives[0].indices.truncate(30); // drop one face
        let sq: Shape = vec![vec![[0.0, 0.0], [0.02, 0.0], [0.02, 0.01], [0.0, 0.01]]];
        let p = compute(&MassInput { bodies: &[&b], cad: None, shapes: Some((&[sq], [-0.005, 0.005])), density: Some(1000.0), mass: None })
            .unwrap();
        assert_eq!(p.source, "polygon");
        assert!((p.mass - 2e-3).abs() < 1e-12);
        let expect = p.mass * (0.02f64.powi(2) + 0.01f64.powi(2)) / 12.0;
        assert!((p.inertia - expect).abs() < 1e-12 * expect);
    }
}
