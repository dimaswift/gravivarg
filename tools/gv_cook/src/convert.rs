//! GLB + CAD results + settings → cooked mesh, collider, PartDef. Pure and deterministic (no IO),
//! so it is unit-tested with synthetic GLBs and its outputs are byte-identical across runs.
use crate::cad::{CadData, cad_to_engine};
use crate::collider::{ColliderReport, ColliderSettings, build_collider};
use crate::config::{AnchorSpec, AnchorsCfg, AutoAnchors, PartConfig};
use crate::glb::{GlbBody, read_glb, split_glb};
use crate::mass::{MassInput, MassProps};
use crate::mesh::{MeshReport, MeshSettings, build_mesh};
use crate::{CookError, Result, geom};
use gv_assets::{Collider2D, MeshData, PartDef};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Default snap distance for `{ near = [x, y] }` anchors, mm.
pub const NEAR_DEFAULT_MM: f64 = 2.0;

#[derive(Clone, Debug, PartialEq)]
pub struct ConvertSettings {
    pub name: String,
    pub mesh_asset: String,
    pub collider_asset: String,
    /// Bodies to cook (by GLB node name); `None` = every body in the GLB.
    pub bodies: Option<Vec<String>>,
    pub mesh: MeshSettings,
    /// `None` = no collider.
    pub collider: Option<ColliderSettings>,
    pub density: Option<f64>,
    pub mass: Option<f64>,
    pub anchors: AnchorsCfg,
}

impl ConvertSettings {
    pub fn from_part(p: &PartConfig, bodies: &[String]) -> ConvertSettings {
        let c = &p.collider;
        ConvertSettings {
            name: p.name.clone(),
            mesh_asset: p.mesh_asset(),
            collider_asset: p.collider_asset(),
            bodies: Some(bodies.to_vec()),
            mesh: MeshSettings {
                lod_errors: p.mesh.lod_errors_mm.iter().map(|e| e * 1e-3).collect(),
                min_reduction: p.mesh.min_reduction,
                material: p.material.clone(),
            },
            collider: c.enabled.then(|| ColliderSettings {
                sagitta: c.sagitta_mm * 1e-3,
                simplify: c.simplify_mm * 1e-3,
                hole_clearance: c.hole_clearance_mm * 1e-3,
                slab: c.slab_mm.map(|s| [s[0] * 1e-3, s[1] * 1e-3]),
                max_part_vertices: c.max_part_vertices,
                arc_tolerance: c.arc_tolerance_mm * 1e-3,
            }),
            density: p.density,
            mass: p.mass,
            anchors: p.anchors.clone(),
        }
    }
}

/// A circular hole (void) in the collider, engine metres.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hole {
    pub center: [f64; 2],
    pub radius: f64,
    /// CAD feature that cut it (from the matching cylinder face), if known.
    pub feature: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConvertReport {
    pub bodies: Vec<String>,
    pub mesh: MeshReport,
    pub collider: Option<ColliderReport>,
    pub mass: MassProps,
    pub holes: Vec<Hole>,
    /// PBR factors of the GLB materials used (SolidCraft appearance → glTF metallic-roughness):
    /// name → `{base_color (linear RGBA), metallic, roughness[, emissive]}`.
    pub material_params: BTreeMap<String, Value>,
    pub warnings: Vec<String>,
}

pub struct Converted {
    pub mesh: MeshData,
    pub mesh_bytes: Vec<u8>,
    pub collider: Option<Collider2D>,
    pub collider_bytes: Option<Vec<u8>>,
    /// `source` is left `null`; the cook step fills in provenance.
    pub part: PartDef,
    pub report: ConvertReport,
}

fn sanitize(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    if s.is_empty() { "hole".to_string() } else { s }
}

/// Holes (concave full circles) matched to CAD cylinders whose axis is the depth axis (CAD Y).
/// A matched hole takes the cylinder's exact centre and radius (a fit of the tessellated ring
/// is only good to ~1e-12 m).
fn find_holes(rep: &ColliderReport, cad: Option<&CadData>, bodies: &[String]) -> Vec<Hole> {
    let mut holes: Vec<Hole> = rep
        .full_circles
        .iter()
        .filter(|c| c.concave)
        .map(|c| {
            let matched = cad.and_then(|cad| {
                cad.cylinders
                    .iter()
                    .filter(|cy| bodies.contains(&cy.body) && cy.axis[1].abs() > 0.999)
                    .map(|cy| {
                        let e = cad_to_engine(cy.origin_mm);
                        (geom::dist([e[0], e[1]], c.center) + (cy.radius_mm * 1e-3 - c.radius).abs(), [e[0], e[1]], cy)
                    })
                    .filter(|(d, _, _)| *d < 2e-5)
                    .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.2.face.cmp(&b.2.face)))
            });
            match matched {
                Some((_, center, cy)) => Hole { center, radius: cy.radius_mm * 1e-3, feature: cy.feature.clone() },
                None => Hole { center: c.center, radius: c.radius, feature: None },
            }
        })
        .collect();
    holes.sort_by(|a, b| a.center[0].total_cmp(&b.center[0]).then(a.center[1].total_cmp(&b.center[1])));
    holes
}

fn anchors(cfg: &AnchorsCfg, holes: &[Hole]) -> Result<BTreeMap<String, [f64; 2]>> {
    let mut out = BTreeMap::new();
    match cfg.auto {
        AutoAnchors::None => {}
        AutoAnchors::Index => {
            for (i, h) in holes.iter().enumerate() {
                out.insert(format!("hole.{i}"), h.center);
            }
        }
        AutoAnchors::Features => {
            let mut groups: BTreeMap<String, Vec<[f64; 2]>> = BTreeMap::new();
            for h in holes {
                groups.entry(h.feature.as_deref().map(sanitize).unwrap_or_else(|| "hole".to_string())).or_default().push(h.center);
            }
            for (name, pts) in groups {
                if pts.len() == 1 {
                    out.insert(name, pts[0]);
                } else {
                    for (i, p) in pts.into_iter().enumerate() {
                        out.insert(format!("{name}.{i}"), p);
                    }
                }
            }
        }
    }
    for (name, spec) in &cfg.points {
        let p = match spec {
            AnchorSpec::Point(p) => [p[0] * 1e-3, p[1] * 1e-3],
            AnchorSpec::Near { near, max_distance_mm } => {
                let q = [near[0] * 1e-3, near[1] * 1e-3];
                let maxd = max_distance_mm.unwrap_or(NEAR_DEFAULT_MM) * 1e-3;
                let best = holes.iter().map(|h| (geom::dist(h.center, q), h.center)).min_by(|a, b| a.0.total_cmp(&b.0));
                match best {
                    Some((d, c)) if d <= maxd => c,
                    _ => {
                        let list: Vec<String> =
                            holes.iter().map(|h| format!("[{:.3}, {:.3}]", h.center[0] * 1e3, h.center[1] * 1e3)).collect();
                        return Err(CookError::new(format!("anchor '{name}': no hole centre within {:.3} mm of {near:?} mm", maxd * 1e3))
                            .hint(format!(
                                "hole centres (mm, engine XY): [{}]; use a plain [x, y] point or raise max_distance_mm",
                                list.join(", ")
                            )));
                    }
                }
            }
        };
        out.insert(name.clone(), p); // explicit points win over automatic names
    }
    Ok(out)
}

/// Round to 1 nm: removes tessellation/fit noise such as 1e-12 m (f32 holds ~10 nm at 0.1 m).
pub fn round_nm(x: f64) -> f64 {
    (x * 1e9).round() / 1e9 + 0.0 // `+ 0.0` turns -0.0 into 0.0
}

fn f32_2(p: [f64; 2]) -> [f32; 2] {
    [round_nm(p[0]) as f32, round_nm(p[1]) as f32]
}

/// glTF metallic-roughness factors (with glTF defaults) of the materials `bodies` use.
fn material_params(doc: &Value, bodies: &[&GlbBody]) -> BTreeMap<String, Value> {
    let used: BTreeSet<&str> = bodies.iter().flat_map(|b| b.primitives.iter().filter_map(|p| p.material.as_deref())).collect();
    let mut out = BTreeMap::new();
    for m in doc["materials"].as_array().into_iter().flatten() {
        let Some(name) = m["name"].as_str().filter(|n| used.contains(n)) else { continue };
        let pbr = &m["pbrMetallicRoughness"];
        let mut v = json!({
            "base_color": pbr.get("baseColorFactor").cloned().unwrap_or(json!([1.0, 1.0, 1.0, 1.0])),
            "metallic": pbr.get("metallicFactor").cloned().unwrap_or(json!(1.0)),
            "roughness": pbr.get("roughnessFactor").cloned().unwrap_or(json!(1.0)),
        });
        if let Some(e) = m.get("emissiveFactor") {
            v["emissive"] = e.clone();
        }
        out.insert(name.to_string(), v);
    }
    out
}

/// Convert a SolidCraft GLB (+ optional CAD results) into cooked assets.
pub fn convert(glb: &[u8], cad: Option<&CadData>, s: &ConvertSettings) -> Result<Converted> {
    let all = read_glb(glb)?;
    let (doc, _) = split_glb(glb)?;
    let selected: Vec<&GlbBody> = match &s.bodies {
        None => all.iter().collect(),
        Some(names) => {
            let mut v = Vec::new();
            for n in names {
                let b = all.iter().find(|b| &b.name == n).ok_or_else(|| {
                    let have: Vec<&str> = all.iter().map(|b| b.name.as_str()).collect();
                    CookError::new(format!("body '{n}' is not in the GLB"))
                        .hint(format!("bodies in the export: {have:?}; fix cook.toml `bodies`"))
                })?;
                v.push(b);
            }
            v
        }
    };
    if selected.is_empty() {
        return Err(CookError::new("no bodies to cook").hint("the GLB has no mesh nodes; check cook.toml `bodies`"));
    }
    let body_names: Vec<String> = selected.iter().map(|b| b.name.clone()).collect();
    let material_params = material_params(&doc, &selected);
    let (mesh, mesh_rep) = build_mesh(&selected, &s.mesh)?;
    let mut warnings = Vec::new();

    let tris: Vec<[[f64; 3]; 3]> = selected.iter().flat_map(|b| b.triangles()).collect();
    let (collider, col_rep) = match &s.collider {
        Some(cs) => {
            let (c, r) = build_collider(&tris, cs)?;
            (Some(c), Some(r))
        }
        None => (None, None),
    };
    let holes = col_rep.as_ref().map(|r| find_holes(r, cad, &body_names)).unwrap_or_default();
    let outline_shapes: Option<Vec<geom::Shape>> =
        collider.as_ref().map(|c| vec![c.outlines.iter().map(|r| r.iter().map(|p| [p[0] as f64, p[1] as f64]).collect()).collect()]);
    let mass = crate::mass::compute(&MassInput {
        bodies: &selected,
        cad,
        shapes: outline_shapes.as_deref().zip(col_rep.as_ref().map(|r| r.z_range)),
        density: s.density,
        mass: s.mass,
    })?;
    warnings.extend(mass.warnings.iter().cloned());
    let anchors = anchors(&s.anchors, &holes)?;

    let mesh_bytes = gv_assets::encode_mesh(&mesh);
    let collider_bytes = collider.as_ref().map(gv_assets::encode_collider);
    let part = PartDef {
        name: s.name.clone(),
        mesh: s.mesh_asset.clone(),
        collider: collider.as_ref().map(|_| s.collider_asset.clone()),
        mass: Some(mass.mass as f32),
        center_of_mass: Some(f32_2(mass.center_of_mass)),
        inertia: Some(mass.inertia as f32),
        anchors: anchors.into_iter().map(|(k, v)| (k, f32_2(v))).collect(),
        source: serde_json::Value::Null,
    };
    Ok(Converted {
        mesh,
        mesh_bytes,
        collider,
        collider_bytes,
        part,
        report: ConvertReport { bodies: body_names, mesh: mesh_rep, collider: col_rep, mass, holes, material_params, warnings },
    })
}
