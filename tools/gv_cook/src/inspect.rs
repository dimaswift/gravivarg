//! `gv_cook inspect <file>`: stats (and optional PNG) for `.gvmesh`, `.gvcol`, `.part.json`, `.glb`.
use crate::geom::{self, P2};
use crate::glb::read_glb;
use crate::raster::{self, Image};
use crate::{CookError, Result};
use gv_assets::{Collider2D, MeshData, PartDef};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// A part.json with the mesh and collider it references (when they resolve and decode).
pub struct PartAsset {
    pub part: PartDef,
    pub mesh: Option<MeshData>,
    pub collider: Option<Collider2D>,
    pub notes: Vec<String>,
}

pub enum Asset {
    Mesh(MeshData),
    Collider(Collider2D),
    Part(Box<PartAsset>),
    Glb(Vec<crate::glb::GlbBody>),
}

fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| CookError::new(format!("{}: {e}", path.display())))
}

/// Resolve `<pkg>:/<rel>` relative to the package that holds `part_json` (`<pkg dir>/parts/x.part.json`).
pub fn resolve_asset(part_json: &Path, asset: &str) -> Option<PathBuf> {
    let (pkg, rel) = asset.split_once(":/")?;
    let pkg_dir = part_json.parent()?.parent()?;
    let own_id = std::fs::read_to_string(pkg_dir.join("package.toml"))
        .ok()
        .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
        .and_then(|t| t.get("package")?.get("id")?.as_str().map(str::to_string));
    if own_id.as_deref().is_none_or(|id| id == pkg) {
        return Some(pkg_dir.join(rel));
    }
    // another package: siblings of this package's directory
    let parent = pkg_dir.parent()?;
    std::fs::read_dir(parent).ok()?.flatten().map(|e| e.path()).find_map(|d| {
        let t = std::fs::read_to_string(d.join("package.toml")).ok()?;
        let id = toml::from_str::<toml::Table>(&t).ok()?.get("package")?.get("id")?.as_str()?.to_string();
        (id == pkg).then(|| d.join(rel))
    })
}

pub fn load(path: &Path) -> Result<Asset> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let bytes = read(path)?;
    let bad = |e: String| CookError::new(format!("{}: {e}", path.display()));
    if name.ends_with(".part.json") || (name.ends_with(".json") && bytes.starts_with(b"{")) {
        let part: PartDef =
            serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()).hint("a part.json must match gv_assets::PartDef"))?;
        let mut notes = Vec::new();
        let mesh = match resolve_asset(path, &part.mesh) {
            Some(p) => match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| gv_assets::decode_mesh(&b)) {
                Ok(m) => Some(m),
                Err(e) => {
                    notes.push(format!("mesh {}: {e}", p.display()));
                    None
                }
            },
            None => None,
        };
        let collider = match part.collider.as_deref().and_then(|c| resolve_asset(path, c)) {
            Some(p) => match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| gv_assets::decode_collider(&b)) {
                Ok(c) => Some(c),
                Err(e) => {
                    notes.push(format!("collider {}: {e}", p.display()));
                    None
                }
            },
            None => None,
        };
        return Ok(Asset::Part(Box::new(PartAsset { part, mesh, collider, notes })));
    }
    if bytes.starts_with(gv_assets::MESH_MAGIC) {
        return gv_assets::decode_mesh(&bytes).map(Asset::Mesh).map_err(bad);
    }
    if bytes.starts_with(gv_assets::COLLIDER_MAGIC) {
        return gv_assets::decode_collider(&bytes).map(Asset::Collider).map_err(bad);
    }
    if bytes.starts_with(b"glTF") {
        return read_glb(&bytes).map(Asset::Glb);
    }
    Err(CookError::new(format!("{}: unknown file type", path.display())).hint("inspect takes .gvmesh, .gvcol, .part.json or .glb"))
}

pub fn mesh_stats(m: &MeshData) -> Value {
    let lods: Vec<Value> = m
        .lods
        .iter()
        .enumerate()
        .map(|(i, l)| {
            json!({
                "lod": i,
                "triangles": m.triangle_count(i),
                "submeshes": l.iter().map(|s| json!({"material": s.material, "triangles": s.index_count / 3})).collect::<Vec<_>>(),
            })
        })
        .collect();
    let size = [0, 1, 2].map(|k| (m.aabb[1][k] - m.aabb[0][k]) as f64);
    json!({
        "kind": "mesh",
        "vertices": m.vertices.len(),
        "indices": m.indices.len(),
        "lods": lods,
        "aabb_m": m.aabb,
        "size_mm": size.map(|s| (s * 1e3 * 1e3).round() / 1e3),
    })
}

/// Circle fit of a hole ring (if it is round): (centre, radius).
fn ring_circle(r: &[[f32; 2]]) -> Option<(P2, f64)> {
    let pts: Vec<P2> = r.iter().map(|p| [p[0] as f64, p[1] as f64]).collect();
    let (c, dev) = geom::fit_circle(&pts)?;
    (pts.len() >= 8 && dev <= 0.02 * c.radius).then_some((c.center, c.radius))
}

pub fn collider_stats(c: &Collider2D) -> Value {
    let parts_area: f64 =
        c.convex_parts.iter().map(|p| geom::ring_area(&p.iter().map(|q| [q[0] as f64, q[1] as f64]).collect::<Vec<_>>())).sum();
    let rings: Vec<(f64, &Vec<[f32; 2]>)> =
        c.outlines.iter().map(|r| (geom::ring_area(&r.iter().map(|q| [q[0] as f64, q[1] as f64]).collect::<Vec<_>>()), r)).collect();
    let holes: Vec<Value> = rings
        .iter()
        .filter(|(a, _)| *a < 0.0)
        .map(|(a, r)| {
            let circ = ring_circle(r);
            json!({
                "vertices": r.len(),
                "area_mm2": -a * 1e6,
                "circle_center_mm": circ.map(|(c, _)| [c[0] * 1e3, c[1] * 1e3]),
                "circle_radius_mm": circ.map(|(_, r)| r * 1e3),
            })
        })
        .collect();
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in c.outlines.iter().flatten() {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k] as f64);
            hi[k] = hi[k].max(p[k] as f64);
        }
    }
    json!({
        "kind": "collider",
        "convex_parts": c.convex_parts.len(),
        "part_vertices": c.convex_parts.iter().map(Vec::len).sum::<usize>(),
        "max_part_vertices": c.convex_parts.iter().map(Vec::len).max().unwrap_or(0),
        "outlines": c.outlines.len(),
        "outer_loops": rings.iter().filter(|(a, _)| *a > 0.0).count(),
        "holes": holes.len(),
        "hole_list": holes,
        "area_m2": c.area,
        "area_mm2": c.area as f64 * 1e6,
        "parts_area_mm2": parts_area * 1e6,
        "outline_area_mm2": rings.iter().map(|(a, _)| a).sum::<f64>() * 1e6,
        "bounds_mm": [[lo[0] * 1e3, lo[1] * 1e3], [hi[0] * 1e3, hi[1] * 1e3]],
        "z_range_mm": [c.z_range[0] as f64 * 1e3, c.z_range[1] as f64 * 1e3],
    })
}

/// f32 metres → mm rounded to 1e-5 mm (10 nm) for display (hides f32 representation noise).
fn mm(x: f32) -> f64 {
    (x as f64 * 1e8).round() / 1e5 + 0.0
}

pub fn stats(a: &Asset) -> Value {
    match a {
        Asset::Mesh(m) => mesh_stats(m),
        Asset::Collider(c) => collider_stats(c),
        Asset::Part(p) => json!({
            "kind": "part",
            "name": p.part.name,
            "mesh": p.part.mesh,
            "collider": p.part.collider,
            "mass_kg": p.part.mass,
            "center_of_mass_mm": p.part.center_of_mass.map(|c| [mm(c[0]), mm(c[1])]),
            "inertia_kg_m2": p.part.inertia,
            "anchors_mm": p.part.anchors.iter().map(|(k, v)| (k.clone(), json!([mm(v[0]), mm(v[1])]))).collect::<serde_json::Map<_, _>>(),
            "source": p.part.source,
            "mesh_stats": p.mesh.as_ref().map(mesh_stats),
            "collider_stats": p.collider.as_ref().map(collider_stats),
            "notes": p.notes,
        }),
        Asset::Glb(bodies) => json!({
            "kind": "glb",
            "bodies": bodies.iter().map(|b| json!({
                "name": b.name,
                "triangles": b.triangle_count(),
                "materials": b.primitives.iter().map(|p| p.material.clone()).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        }),
    }
}

fn f(v: &Value) -> String {
    match v {
        Value::Number(n) => {
            let x = n.as_f64().unwrap_or(0.0);
            if x.fract() == 0.0 && x.abs() < 1e15 { format!("{x}") } else { format!("{x:.4}") }
        }
        Value::Array(a) => format!("[{}]", a.iter().map(f).collect::<Vec<_>>().join(", ")),
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Human-readable summary of [`stats`].
pub fn text(s: &Value) -> String {
    let mut o = String::new();
    let mesh = |o: &mut String, m: &Value| {
        let tris: Vec<String> = m["lods"].as_array().into_iter().flatten().map(|l| f(&l["triangles"])).collect();
        let _ = writeln!(o, "mesh: {} vertices, triangles per LOD [{}]", f(&m["vertices"]), tris.join(", "));
        let _ = writeln!(o, "  aabb (m): {}  size (mm): {}", f(&m["aabb_m"]), f(&m["size_mm"]));
        if let Some(l0) = m["lods"].get(0) {
            for sm in l0["submeshes"].as_array().into_iter().flatten() {
                let _ = writeln!(o, "  material {}: {} tris (LOD0)", f(&sm["material"]), f(&sm["triangles"]));
            }
        }
    };
    let col = |o: &mut String, c: &Value| {
        let _ = writeln!(
            o,
            "collider: {} convex parts ({} vertices, max {}/part), {} outer loop(s), {} hole(s)",
            f(&c["convex_parts"]),
            f(&c["part_vertices"]),
            f(&c["max_part_vertices"]),
            f(&c["outer_loops"]),
            f(&c["holes"])
        );
        let _ = writeln!(
            o,
            "  area: {} mm² (parts {} mm², outlines {} mm²)",
            f(&c["area_mm2"]),
            f(&c["parts_area_mm2"]),
            f(&c["outline_area_mm2"])
        );
        let _ = writeln!(o, "  bounds (mm): {}  z range (mm): {}", f(&c["bounds_mm"]), f(&c["z_range_mm"]));
        for h in c["hole_list"].as_array().into_iter().flatten() {
            let _ = writeln!(
                o,
                "  hole: {} vertices, area {} mm², circle centre {} r {} mm",
                f(&h["vertices"]),
                f(&h["area_mm2"]),
                f(&h["circle_center_mm"]),
                f(&h["circle_radius_mm"])
            );
        }
    };
    match s["kind"].as_str() {
        Some("mesh") => mesh(&mut o, s),
        Some("collider") => col(&mut o, s),
        Some("part") => {
            let _ = writeln!(o, "part {}: mesh {}  collider {}", f(&s["name"]), f(&s["mesh"]), f(&s["collider"]));
            let _ = writeln!(
                o,
                "  mass {} kg  com {} mm  inertia {} kg·m²  ({})",
                f(&s["mass_kg"]),
                f(&s["center_of_mass_mm"]),
                s["inertia_kg_m2"].as_f64().map(|x| format!("{x:.4e}")).unwrap_or("-".into()),
                f(&s["source"]["mass_source"])
            );
            for (k, v) in s["anchors_mm"].as_object().into_iter().flatten() {
                let _ = writeln!(o, "  anchor {k}: {} mm", f(v));
            }
            let _ = writeln!(
                o,
                "  source: {} params {} (SolidCraft {})",
                f(&s["source"]["design"]),
                s["source"]["params"],
                f(&s["source"]["solidcraft"])
            );
            if !s["mesh_stats"].is_null() {
                mesh(&mut o, &s["mesh_stats"]);
            }
            if !s["collider_stats"].is_null() {
                col(&mut o, &s["collider_stats"]);
            }
            for n in s["notes"].as_array().into_iter().flatten() {
                let _ = writeln!(o, "  note: {}", f(n));
            }
        }
        Some("glb") => {
            for b in s["bodies"].as_array().into_iter().flatten() {
                let _ = writeln!(o, "body {}: {} triangles, materials {}", f(&b["name"]), f(&b["triangles"]), b["materials"]);
            }
        }
        _ => {}
    }
    o
}

/// PNG of the asset: collider (convex parts), mesh (front view), part (mesh + collider outline |
/// convex parts + anchors, side by side). `size` = height in pixels.
pub fn render(a: &Asset, lod: usize, size: u32) -> Result<Vec<u8>> {
    let none = BTreeMap::new();
    let img = match a {
        Asset::Collider(c) => raster::render_collider(c, &none, size, size),
        Asset::Mesh(m) => raster::render_mesh(m, lod, None, &none, size, size),
        Asset::Part(p) => {
            let PartAsset { part, mesh, collider, .. } = p.as_ref();
            let left = mesh.as_ref().map(|m| raster::render_mesh(m, lod, collider.as_ref(), &part.anchors, size, size));
            let right = collider.as_ref().map(|c| raster::render_collider(c, &part.anchors, size, size));
            match (left, right) {
                (Some(l), Some(r)) => {
                    let mut img = Image::new(2 * size, size, [255; 4]);
                    for y in 0..size {
                        for x in 0..size {
                            img.px[(y * 2 * size + x) as usize] = l.px[(y * size + x) as usize];
                            img.px[(y * 2 * size + size + x) as usize] = r.px[(y * size + x) as usize];
                        }
                    }
                    img
                }
                (Some(i), None) | (None, Some(i)) => i,
                (None, None) => return Err(CookError::new("part has neither a readable mesh nor a collider to render")),
            }
        }
        Asset::Glb(_) => return Err(CookError::new("--png is not supported for .glb").hint("cook it, then inspect the .gvmesh")),
    };
    Ok(img.png())
}
