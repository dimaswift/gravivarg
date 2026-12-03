//! `<name>.cook.toml` — how one SolidCraft design is cooked. Schema (all keys optional):
//!
//! ```toml
//! design = "spur_gear.sc"          # default: <name>.sc next to this file
//! bodies = ["Gear"]                # default: every body except col.* / collider_* / ref_*
//! material = "pm/steel_brushed"    # render material key for all submeshes (default: GLB names)
//! density = 7850.0                 # kg/m³, overrides the CAD material ...
//! # mass = 0.05                    # ... or the total mass in kg (not both)
//!
//! [params]                         # SolidCraft parameter overrides (expressions or numbers)
//! N = 20
//! module = "2 mm"
//!
//! [mesh]
//! quality = "standard"             # SolidCraft export tessellation: standard | fine | finest
//! lod_errors_mm = [0.01, 0.1, 0.4] # meshopt error per LOD; [0] is LOD0 (0 = keep CAD mesh)
//! min_reduction = 0.8              # keep a LOD only if tris <= 0.8 x previous LOD
//!
//! [collider]
//! enabled = true
//! sagitta_mm = 0.05                # arc ↔ polyline deviation (holes circumscribed)
//! simplify_mm = 0.02               # RDP tolerance on non-arc boundary runs
//! hole_clearance_mm = 0.0          # enlarge circular holes by this radius
//! slab_mm = [-3.0, 3.0]            # only depth (engine z) in this range; default: whole part
//! layer = 1                        # collision layer bits (recorded in part.json source)
//! mask = 0xFFFFFFFF               # collision filter bits of the part prefab (default: all)
//! max_part_vertices = 0            # split convex parts above this size (0 = no limit)
//! arc_tolerance_mm = 0.001         # how far a vertex may be from a circle to count as on it
//!
//! [anchors]
//! auto = "features"                # holes → anchors named after the CAD feature ("index": hole.N, "none")
//! [anchors.points]
//! tip = [40.0, 0.0]                # explicit point, mm, engine XY (= CAD front view X, Z)
//! pin = { near = [40.0, 0.0] }     # snap to the nearest hole centre (within 2 mm)
//!
//! [variants.spur_gear_z12]         # extra parts cooked from the same design
//! params = { N = 12 }              # merged over [params]; may also set material/density/mass
//! ```
use crate::{CookError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum ParamValue {
    Int(i64),
    Float(f64),
    Text(String),
}
impl ParamValue {
    /// The SolidCraft expression text (`--param NAME=EXPR`).
    pub fn expr(&self) -> String {
        match self {
            ParamValue::Int(i) => i.to_string(),
            ParamValue::Float(f) => format!("{f}"),
            ParamValue::Text(s) => s.clone(),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    #[default]
    Standard,
    Fine,
    Finest,
}
impl Quality {
    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Standard => "standard",
            Quality::Fine => "fine",
            Quality::Finest => "finest",
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct MeshCfg {
    pub quality: Quality,
    pub lod_errors_mm: Vec<f64>,
    pub min_reduction: f64,
}
impl Default for MeshCfg {
    fn default() -> Self {
        MeshCfg { quality: Quality::Standard, lod_errors_mm: vec![0.01, 0.1, 0.4], min_reduction: 0.8 }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct ColliderCfg {
    pub enabled: bool,
    pub sagitta_mm: f64,
    pub simplify_mm: f64,
    pub hole_clearance_mm: f64,
    pub slab_mm: Option<[f64; 2]>,
    pub layer: u32,
    /// Collision filter bits for the part prefab's `mask` var (default: all layers). Skipped in
    /// the settings hash when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask: Option<u32>,
    pub max_part_vertices: usize,
    pub arc_tolerance_mm: f64,
}
impl Default for ColliderCfg {
    fn default() -> Self {
        ColliderCfg {
            enabled: true,
            sagitta_mm: 0.05,
            simplify_mm: 0.02,
            hole_clearance_mm: 0.0,
            slab_mm: None,
            layer: 1,
            mask: None,
            max_part_vertices: 0,
            arc_tolerance_mm: 0.001,
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoAnchors {
    /// Circular holes become anchors named after the CAD feature that cut them
    /// (`bore`; several from one feature: `hole.0`, `hole.1`, … sorted by x then y).
    #[default]
    Features,
    /// Circular holes become `hole.0`, `hole.1`, … sorted by x then y.
    Index,
    /// No automatic anchors.
    None,
}

/// `[x, y]` or `{ near = [x, y], max_distance_mm = d }`; unknown keys (a misspelled
/// `max_distance`) are rejected.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum AnchorSpec {
    /// Fixed point, mm, engine XY.
    Point([f64; 2]),
    /// The centre of the hole nearest to `near` (mm), within `max_distance_mm` (default 2).
    Near {
        near: [f64; 2],
        #[serde(default)]
        max_distance_mm: Option<f64>,
    },
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct AnchorsCfg {
    pub auto: AutoAnchors,
    pub points: BTreeMap<String, AnchorSpec>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct VariantCfg {
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub density: Option<f64>,
    #[serde(default)]
    pub mass: Option<f64>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct CookToml {
    #[serde(default)]
    pub design: Option<String>,
    #[serde(default)]
    pub bodies: Option<Vec<String>>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub density: Option<f64>,
    #[serde(default)]
    pub mass: Option<f64>,
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    #[serde(default)]
    pub mesh: MeshCfg,
    #[serde(default)]
    pub collider: ColliderCfg,
    #[serde(default)]
    pub anchors: AnchorsCfg,
    #[serde(default)]
    pub variants: BTreeMap<String, VariantCfg>,
}

/// Everything needed to cook one part (a design + one parameter set).
#[derive(Clone, Debug, PartialEq)]
pub struct PartConfig {
    /// Part name = output file stem (`spur_gear`, `spur_gear_z12`).
    pub name: String,
    /// Package id (`core`) — asset paths are `<package>:/meshes/<name>.gvmesh`.
    pub package: String,
    /// `<package dir>` on disk.
    pub package_dir: PathBuf,
    /// Source name (the cook.toml stem) and the variant key if this is a variant.
    pub source: String,
    pub variant: Option<String>,
    pub cook_toml: PathBuf,
    pub design: PathBuf,
    pub params: BTreeMap<String, String>,
    pub bodies: Option<Vec<String>>,
    pub material: Option<String>,
    pub density: Option<f64>,
    pub mass: Option<f64>,
    pub mesh: MeshCfg,
    pub collider: ColliderCfg,
    pub anchors: AnchorsCfg,
}

pub fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !s.starts_with('_')
}

fn check_positive(what: &str, v: Option<f64>) -> Result<()> {
    if let Some(x) = v
        && !(x.is_finite() && x > 0.0)
    {
        return Err(CookError::new(format!("{what} = {x} must be a positive number")));
    }
    Ok(())
}

impl CookToml {
    pub fn parse(text: &str, path: &Path) -> Result<CookToml> {
        toml::from_str(text).map_err(|e| {
            let msg = e.to_string();
            // serde's untagged-enum error names no field: say which forms an anchor takes
            let hint = if msg.contains("AnchorSpec") {
                "an anchor is `name = [x, y]` (mm) or `name = { near = [x, y], max_distance_mm = d }`; other keys are rejected (docs/systems/cooking.md)"
            } else {
                "see the cook.toml schema in docs/systems/cooking.md (unknown keys are rejected)"
            };
            CookError::new(format!("{}: {}", path.display(), msg.trim_end())).hint(hint)
        })
    }

    /// Expand into the base part plus its variants, validated.
    pub fn parts(&self, cook_toml: &Path, package: &str, package_dir: &Path) -> Result<Vec<PartConfig>> {
        let stem = cook_toml
            .file_name()
            .and_then(|f| f.to_str())
            .and_then(|f| f.strip_suffix(".cook.toml"))
            .ok_or_else(|| CookError::new(format!("{} is not a <name>.cook.toml file", cook_toml.display())))?
            .to_string();
        let ctx = |e: CookError| e.context(cook_toml.display());
        if !valid_name(&stem) {
            return Err(ctx(
                CookError::new(format!("part name '{stem}' is not snake_case")).hint("rename to lower-case letters, digits and '_'")
            ));
        }
        let dir = cook_toml.parent().unwrap_or(Path::new("."));
        let design = dir.join(self.design.clone().unwrap_or_else(|| format!("{stem}.sc")));
        check_positive("density", self.density).map_err(ctx)?;
        check_positive("mass", self.mass).map_err(ctx)?;
        if self.density.is_some() && self.mass.is_some() {
            return Err(ctx(
                CookError::new("both `density` and `mass` are set").hint("keep one: mass wins over density, so remove density")
            ));
        }
        let c = &self.collider;
        let valid = c.sagitta_mm > 0.0 && c.simplify_mm >= 0.0 && c.hole_clearance_mm >= 0.0 && c.arc_tolerance_mm > 0.0; // NaN fails
        if !valid {
            return Err(ctx(CookError::new(
                "collider: sagitta_mm and arc_tolerance_mm must be > 0, simplify_mm and hole_clearance_mm >= 0",
            )));
        }
        if let Some([lo, hi]) = c.slab_mm
            && !matches!(lo.partial_cmp(&hi), Some(std::cmp::Ordering::Less))
        {
            return Err(ctx(CookError::new(format!("collider.slab_mm = [{lo}, {hi}] is empty"))
                .hint("use [lo, hi] with lo < hi (engine z = -CAD y, mm)")));
        }
        if self.mesh.lod_errors_mm.is_empty() || self.mesh.lod_errors_mm.iter().any(|e| !(e.is_finite() && *e >= 0.0)) {
            return Err(ctx(CookError::new("mesh.lod_errors_mm must be a non-empty list of numbers >= 0")));
        }
        if !(self.mesh.min_reduction > 0.0 && self.mesh.min_reduction <= 1.0) {
            return Err(ctx(CookError::new("mesh.min_reduction must be in (0, 1]")));
        }
        for name in self.anchors.points.keys() {
            if name.is_empty() || name.chars().any(char::is_whitespace) {
                return Err(ctx(CookError::new(format!("anchor name '{name}' is empty or has whitespace"))));
            }
        }
        let base = PartConfig {
            name: stem.clone(),
            package: package.to_string(),
            package_dir: package_dir.to_path_buf(),
            source: stem.clone(),
            variant: None,
            cook_toml: cook_toml.to_path_buf(),
            design,
            params: self.params.iter().map(|(k, v)| (k.clone(), v.expr())).collect(),
            bodies: self.bodies.clone(),
            material: self.material.clone(),
            density: self.density,
            mass: self.mass,
            mesh: self.mesh.clone(),
            collider: self.collider.clone(),
            anchors: self.anchors.clone(),
        };
        let mut out = vec![base.clone()];
        for (vname, v) in &self.variants {
            if !valid_name(vname) || vname == &stem {
                return Err(ctx(CookError::new(format!("variant name '{vname}' must be snake_case and differ from '{stem}'"))));
            }
            check_positive("density", v.density).map_err(ctx)?;
            check_positive("mass", v.mass).map_err(ctx)?;
            let mut p = base.clone();
            p.name = vname.clone();
            p.variant = Some(vname.clone());
            for (k, val) in &v.params {
                p.params.insert(k.clone(), val.expr());
            }
            if v.material.is_some() {
                p.material = v.material.clone();
            }
            if v.density.is_some() || v.mass.is_some() {
                p.density = v.density;
                p.mass = v.mass;
            }
            out.push(p);
        }
        Ok(out)
    }
}

impl PartConfig {
    /// Converter settings that affect the output (hashed into `cook_hash`).
    pub fn settings_json(&self) -> Value {
        json!({
            "name": self.name,
            "package": self.package,
            "material": self.material,
            "density": self.density,
            "mass": self.mass,
            "mesh": self.mesh,
            "collider": self.collider,
            "anchors": self.anchors,
        })
    }
    pub fn mesh_asset(&self) -> String {
        format!("{}:/meshes/{}.gvmesh", self.package, self.name)
    }
    pub fn collider_asset(&self) -> String {
        format!("{}:/colliders/{}.gvcol", self.package, self.name)
    }
    pub fn mesh_file(&self) -> PathBuf {
        self.package_dir.join("meshes").join(format!("{}.gvmesh", self.name))
    }
    pub fn collider_file(&self) -> PathBuf {
        self.package_dir.join("colliders").join(format!("{}.gvcol", self.name))
    }
    pub fn part_file(&self) -> PathBuf {
        self.package_dir.join("parts").join(format!("{}.part.json", self.name))
    }
    /// Generated scene prefab of the part (`prefabs/parts/<name>.prefab.json`).
    pub fn prefab_file(&self) -> PathBuf {
        self.package_dir.join("prefabs").join("parts").join(format!("{}.prefab.json", self.name))
    }
    pub fn prefab_asset(&self) -> String {
        format!("{}:/prefabs/parts/{}.prefab.json", self.package, self.name)
    }
    /// Design path as an asset path (`core:/src/parts/spur_gear.sc`), else the file path.
    pub fn design_asset(&self) -> String {
        match self.design.strip_prefix(&self.package_dir) {
            Ok(rel) => format!("{}:/{}", self.package, rel.to_string_lossy().replace('\\', "/")),
            Err(_) => self.design.to_string_lossy().into_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_and_expand() {
        let t = r#"
            bodies = ["Gear"]
            material = "pm/steel"
            density = 7850
            [params]
            N = 20
            module = "2 mm"
            [collider]
            sagitta_mm = 0.1
            [anchors.points]
            tip = [1.0, 2.0]
            pin = { near = [40.0, 0.0] }
            [variants.gear_z12]
            params = { N = 12 }
        "#;
        let c = CookToml::parse(t, Path::new("x/gear.cook.toml")).unwrap();
        let parts = c.parts(Path::new("pk/src/parts/gear.cook.toml"), "core", Path::new("pk")).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].params["N"], "20");
        assert_eq!(parts[1].name, "gear_z12");
        assert_eq!(parts[1].params["N"], "12");
        assert_eq!(parts[1].params["module"], "2 mm");
        assert_eq!(parts[0].design_asset(), "core:/src/parts/gear.sc");
        assert_eq!(parts[0].collider.sagitta_mm, 0.1);
        assert!(matches!(parts[0].anchors.points["pin"], AnchorSpec::Near { .. }));
        // unknown keys are rejected with a hint
        let e = CookToml::parse("colider = {}", Path::new("a.cook.toml")).unwrap_err();
        assert!(e.message.contains("colider") && e.hint.is_some(), "{e}");
        let e = CookToml::parse("density = 1\nmass = 2", Path::new("a.cook.toml"))
            .unwrap()
            .parts(Path::new("a.cook.toml"), "core", Path::new("."))
            .unwrap_err();
        assert!(e.message.contains("both"));
    }

    /// engine_tools-19: a misspelled anchor key is an error, not a silently dropped tolerance.
    #[test]
    fn anchor_keys_are_checked() {
        let parse = |a: &str| CookToml::parse(&format!("bodies = [\"B\"]\n[anchors.points]\npin = {a}\n"), Path::new("x/a.cook.toml"));
        let e = parse("{ near = [40.0, 0.0], max_distance = 0.5 }").unwrap_err();
        assert!(e.message.contains("a.cook.toml"), "{e}");
        assert!(e.hint.as_deref().is_some_and(|h| h.contains("max_distance_mm")), "{e}");
        assert!(parse("{ nearr = [40.0, 0.0] }").is_err());
        let ok = parse("{ near = [40.0, 0.0], max_distance_mm = 0.5 }").unwrap();
        assert_eq!(ok.anchors.points["pin"], AnchorSpec::Near { near: [40.0, 0.0], max_distance_mm: Some(0.5) });
        assert_eq!(parse("[1.0, 2.0]").unwrap().anchors.points["pin"], AnchorSpec::Point([1.0, 2.0]));
        assert_eq!(
            parse("{ near = [1.0, 2.0] }").unwrap().anchors.points["pin"],
            AnchorSpec::Near { near: [1.0, 2.0], max_distance_mm: None }
        );
    }
}
