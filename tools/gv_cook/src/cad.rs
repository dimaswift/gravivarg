//! SolidCraft side: locate/run `solidcraft-cli`, generate the cook script, parse its results.
//!
//! The cook script (one headless run per part and parameter set) is:
//! ```text
//! 0 document.metadata          3 model.body_features (feature id → name)
//! 1 parameters.list            4 file.export {path: model.glb, format: glb, quality, bodies}
//! 2 assembly.mass_properties   5.. model.faces {body} per cooked body (cylinders → hole names)
//! ```
//! `assembly.mass_properties` gives every body's volume/material/density and the exact mass,
//! COM and inertia tensor of the design's own bodies (occurrence 0). Wall time is dominated by
//! opening (rebuilding) the design; `inspect.measure` is not used because it repeats the
//! B-rep integration (~3 s for the gear).
//! CAD coordinates are mm, Z up; the game view is the CAD front view, so engine
//! `(x, y, z) = (x_cad, z_cad, -y_cad) / 1000` and inertia about engine Z = CAD `Iyy`.
use crate::config::Quality;
use crate::{CookError, Result};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Index of the first `model.faces` step in [`cook_script`].
pub const FIRST_FACES_STEP: usize = 5;

/// Placeholder for the GLB path in the canonical (hashed) script.
pub const GLB_PLACEHOLDER: &str = "@GLB@";

pub struct SolidCraft {
    pub exe: PathBuf,
    /// e.g. "0.48.1"
    pub version: String,
}

fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(name)).find(|p| p.is_file()))
}

impl SolidCraft {
    /// `explicit`, else `$GV_SOLIDCRAFT_CLI`, else `solidcraft-cli` on PATH, else the macOS app bundle.
    pub fn locate(explicit: Option<&Path>) -> Result<SolidCraft> {
        let exe = explicit
            .map(Path::to_path_buf)
            .or_else(|| std::env::var_os("GV_SOLIDCRAFT_CLI").map(PathBuf::from))
            .or_else(|| which("solidcraft-cli"))
            .or_else(|| {
                let p = PathBuf::from("/Applications/SolidCraft.app/Contents/MacOS/solidcraft-cli");
                p.is_file().then_some(p)
            })
            .ok_or_else(|| {
                CookError::new("solidcraft-cli not found").hint(
                    "install SolidCraft (macOS) or set GV_SOLIDCRAFT_CLI=/path/to/solidcraft-cli; cooked assets in packages/ work without it",
                )
            })?;
        let out = Command::new(&exe)
            .arg("--version")
            .output()
            .map_err(|e| CookError::new(format!("cannot run {}: {e}", exe.display())).hint("check GV_SOLIDCRAFT_CLI / PATH"))?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let version = text.rsplit(' ').next().unwrap_or("").to_string();
        if !out.status.success() || version.is_empty() {
            return Err(CookError::new(format!("`{} --version` failed: {text}", exe.display())));
        }
        Ok(SolidCraft { exe, version })
    }

    /// `solidcraft-cli run <script> --in <design> --param K=V… --results --json-out <results> --quiet`.
    pub fn run(&self, script: &Path, design: &Path, params: &BTreeMap<String, String>, results: &Path) -> Result<()> {
        let mut cmd = Command::new(&self.exe);
        cmd.arg("run").arg(script).arg("--in").arg(design);
        for (k, v) in params {
            cmd.arg("--param").arg(format!("{k}={v}"));
        }
        cmd.arg("--results").arg("--json-out").arg(results).arg("--quiet");
        let out = cmd.output().map_err(|e| CookError::new(format!("cannot run {}: {e}", self.exe.display())))?;
        if !out.status.success() {
            let mut msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if let Ok(txt) = std::fs::read_to_string(results)
                && let Ok(v) = serde_json::from_str::<Value>(&txt)
                && let Some(e) = v.get("error")
            {
                msg = format!("step {} ({}): {}", e["step"], e["command"].as_str().unwrap_or("?"), e["error"].as_str().unwrap_or("?"));
            }
            return Err(CookError::new(format!("solidcraft-cli failed on {}: {msg}", design.display())).hint(
                "check the cook.toml [params] names/expressions against the design (`solidcraft-cli run` with `parameters.list`), and the `bodies` list",
            ));
        }
        Ok(())
    }
}

/// Script that lists the design's bodies (used when cook.toml has no `bodies`).
pub fn list_bodies_script() -> Value {
    json!({"commands": [{"command": "inspect.measure", "params": {"names_only": true}}]})
}

pub fn parse_body_list(results: &Value) -> Result<Vec<String>> {
    let r = results.as_array().and_then(|a| a.first()).ok_or_else(|| CookError::new("solidcraft-cli returned no results"))?;
    Ok(r["bodies"].as_array().into_iter().flatten().filter_map(|b| b["name"].as_str().map(str::to_string)).collect())
}

/// The cook script for `bodies` (GLB path = [`GLB_PLACEHOLDER`] in the hashed canonical form).
pub fn cook_script(bodies: &[String], quality: Quality, glb_path: &str) -> Value {
    let mut cmds = vec![
        json!({"command": "document.metadata", "params": {}}),
        json!({"command": "parameters.list", "params": {}}),
        json!({"command": "assembly.mass_properties", "params": {}}),
        json!({"command": "model.body_features", "params": {}}),
        json!({"command": "file.export", "params": {"path": glb_path, "format": "glb", "quality": quality.as_str(), "bodies": bodies}}),
    ];
    for b in bodies {
        cmds.push(json!({"command": "model.faces", "params": {"body": b}}));
    }
    json!({ "commands": cmds })
}

#[derive(Clone, Debug, PartialEq)]
pub struct CadBody {
    pub name: String,
    pub volume_mm3: Option<f64>,
    pub density_g_cm3: Option<f64>,
    pub mass_kg: Option<f64>,
    pub material: Option<String>,
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CadMass {
    /// Closed bodies of occurrence 0 (the design's own bodies).
    pub bodies: Vec<String>,
    pub mass_kg: f64,
    pub center_of_mass_mm: [f64; 3],
    /// About the COM, world axes, kg·mm².
    pub inertia_kg_mm2: Option<[[f64; 3]; 3]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CadCylinder {
    pub body: String,
    pub face: String,
    pub feature: Option<String>,
    pub origin_mm: [f64; 3],
    pub axis: [f64; 3],
    pub radius_mm: f64,
}

/// What the cooker uses from the CAD run.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct CadData {
    pub metadata: Value,
    /// name → (expression, value, unit)
    pub parameters: BTreeMap<String, (String, f64, String)>,
    pub bodies: Vec<CadBody>,
    pub occurrence0: Option<CadMass>,
    pub cylinders: Vec<CadCylinder>,
}

fn arr3(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    if a.len() != 3 {
        return None;
    }
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

/// Parse the results of [`cook_script`] (a JSON array, one entry per step).
pub fn parse_results(results: &Value, bodies: &[String]) -> Result<CadData> {
    let bad = |what: &str| {
        CookError::new(format!("unexpected solidcraft-cli results: {what}"))
            .hint("the SolidCraft JSON contract changed? compare with `solidcraft-cli commands --id <command>` and update gv_cook::cad")
    };
    let r = results.as_array().ok_or_else(|| bad("not an array"))?;
    if r.len() < FIRST_FACES_STEP + bodies.len() {
        return Err(bad(&format!("{} step results, expected {}", r.len(), FIRST_FACES_STEP + bodies.len())));
    }
    let mut cad = CadData { metadata: r[0]["metadata"].clone(), ..Default::default() };
    // user parameters only (sketch dimensions `d<N>` have another `source`)
    for p in r[1]["parameters"].as_array().into_iter().flatten().filter(|p| p["source"].as_str().is_none_or(|s| s == "user")) {
        if let Some(name) = p["name"].as_str() {
            cad.parameters.insert(
                name.to_string(),
                (
                    p["expression"].as_str().unwrap_or("").to_string(),
                    p["value"].as_f64().unwrap_or(f64::NAN),
                    p["unit"].as_str().unwrap_or("").to_string(),
                ),
            );
        }
    }
    let occurrences = r[2]["occurrences"].as_array().ok_or_else(|| bad("assembly.mass_properties has no occurrences"))?;
    // bodies of the design itself (occurrence 0; other occurrences are linked components)
    for b in occurrences.iter().filter(|o| o["occurrence"].as_u64() == Some(0)).filter_map(|o| o["bodies"].as_array()).flatten() {
        cad.bodies.push(CadBody {
            name: b["name"].as_str().unwrap_or("").to_string(),
            volume_mm3: b["volume_mm3"].as_f64(),
            density_g_cm3: b["density_g_cm3"].as_f64(),
            mass_kg: b["mass_kg"].as_f64(),
            material: b["material"].as_str().map(str::to_string),
            closed: b["closed"].as_bool().unwrap_or(false),
        });
    }
    if let Some(o) = occurrences.iter().find(|o| o["occurrence"].as_u64() == Some(0))
        && let Some(m) = o.get("mass").filter(|m| !m.is_null())
    {
        let inertia = m["inertia_world_kg_mm2"].as_array().and_then(|rows| {
            let rows: Vec<[f64; 3]> = rows.iter().filter_map(arr3).collect();
            (rows.len() == 3).then(|| [rows[0], rows[1], rows[2]])
        });
        cad.occurrence0 = Some(CadMass {
            bodies: o["bodies"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["closed"].as_bool().unwrap_or(false))
                .filter_map(|b| b["name"].as_str().map(str::to_string))
                .collect(),
            mass_kg: m["mass_kg"].as_f64().ok_or_else(|| bad("mass_kg"))?,
            center_of_mass_mm: arr3(&m["center_of_mass_mm"]).ok_or_else(|| bad("center_of_mass_mm"))?,
            inertia_kg_mm2: inertia,
        });
    }
    // feature id → name, per body
    let mut features: BTreeMap<(String, u64), String> = BTreeMap::new();
    for b in r[3]["bodies"].as_array().into_iter().flatten() {
        let body = b["body"].as_str().unwrap_or("").to_string();
        for f in b["features"].as_array().into_iter().flatten() {
            if let (Some(id), Some(name)) = (f["id"].as_u64(), f["name"].as_str()) {
                features.insert((body.clone(), id), name.to_string());
            }
        }
    }
    for (i, body) in bodies.iter().enumerate() {
        let faces = &r[FIRST_FACES_STEP + i];
        for f in faces["faces"].as_array().into_iter().flatten() {
            let Some(c) = f.get("cylinder").filter(|c| !c.is_null()) else { continue };
            let face = f["name"].as_str().unwrap_or("").to_string();
            // "F7:side#[F6:side:l2]" → feature 7
            let fid =
                face.strip_prefix('F').and_then(|s| s.split(|ch: char| !ch.is_ascii_digit()).next()).and_then(|d| d.parse::<u64>().ok());
            let (Some(origin_mm), Some(axis), Some(radius_mm)) = (arr3(&c["origin"]), arr3(&c["axis"]), c["radius"].as_f64()) else {
                continue;
            };
            cad.cylinders.push(CadCylinder {
                body: body.clone(),
                feature: fid.and_then(|id| features.get(&(body.clone(), id)).cloned()),
                face,
                origin_mm,
                axis,
                radius_mm,
            });
        }
    }
    Ok(cad)
}

/// CAD mm (Z up) → engine metres (Y up, Z toward the camera).
pub fn cad_to_engine(p: [f64; 3]) -> [f64; 3] {
    [p[0] / 1000.0, p[2] / 1000.0, -p[1] / 1000.0]
}
