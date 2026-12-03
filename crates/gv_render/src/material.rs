//! Procedural materials. A material is addressed by a **key**: `"pm/<id>?k=v&k=v"`, e.g.
//! `"pm/steel_brushed?tint=#b0b4ba&rough=0.3"`. No textures: patterns (brushing, casting,
//! wood grain, paint chips...) are computed in the shader from object-space position, so meshes
//! need no UVs and every part gets consistent texel density.
//!
//! Parameters (all optional; see [`PARAMS`]): `tint` (#hex, sRGB), `color2` (#hex secondary
//! colour: exposed metal under paint, dark wood grain...), `rough` 0..1, `metal` 0..1, `scale`
//! (pattern size multiplier, >0), `seed` (pattern variation), `wear` 0..1, `opacity` 0..1,
//! `strength` (pattern contrast 0..2), `brush` (`linear`|`radial`).
//!
//! Unknown ids/params are errors ([`parse`]); the renderer then draws the magenta checker
//! fallback so mistakes are visible, and `render.stats` lists the bad keys.
use crate::color::{parse_hex, srgb_to_linear, srgb3_to_linear};
use serde::Serialize;
use std::collections::BTreeMap;

/// Shader pattern family. The numeric value is what the GPU sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    /// Uniform surface with faint roughness variation (polished metal, plastic).
    Smooth = 0,
    /// Directional streaks (linear, or concentric lathe marks with `brush=radial`).
    Brushed = 1,
    /// Mottled sand-cast surface with pits.
    Cast = 2,
    /// Orange-peel paint over metal; `wear` chips it to reveal `color2`.
    Painted = 3,
    /// Growth rings + fibres along object X.
    Wood = 4,
    /// Very rough, fine-grained.
    Rubber = 5,
    /// Transparent with fresnel.
    Glass = 6,
    /// Magenta/black checker: the "missing material" fallback.
    Checker = 7,
}

/// Fully resolved material. Colours are LINEAR. `Copy`, so frames can snapshot the table cheaply.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct MaterialParams {
    /// Canonical preset id this was built from.
    pub preset: &'static str,
    pub pattern: Pattern,
    /// Linear RGB + opacity.
    pub base_color: [f32; 4],
    /// Linear RGB secondary colour.
    pub color2: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    /// Pattern size multiplier (1 = preset default; 2 = features twice as large).
    pub scale: f32,
    pub seed: f32,
    pub wear: f32,
    /// Pattern contrast (0 = flat, 1 = preset default).
    pub strength: f32,
    /// 0 = linear brushing, 1 = radial (concentric, around object Z).
    pub brush_radial: bool,
}

impl MaterialParams {
    /// Drawn in the blended pass (sorted back to front, no depth writes).
    pub fn is_transparent(&self) -> bool {
        self.base_color[3] < 0.999
    }
    /// Pack into the 4×vec4 `fs_material` uniform block used by gv_gfx.
    pub fn to_gpu(&self) -> [[f32; 4]; 4] {
        let b = self.base_color;
        let c = self.color2;
        [
            b,
            [c[0], c[1], c[2], self.strength],
            [self.roughness.clamp(0.03, 1.0), self.metallic.clamp(0.0, 1.0), self.scale, self.seed],
            [
                self.wear,
                self.pattern as u32 as f32,
                if self.is_transparent() { 1.0 } else { 0.0 },
                if self.brush_radial { 1.0 } else { 0.0 },
            ],
        ]
    }
}

/// A named starting point. Defaults are in sRGB here (readable), converted on use.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Preset {
    pub id: &'static str,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub aliases: &'static [&'static str],
    pub summary: &'static str,
    #[serde(skip)]
    pub pattern: Pattern,
    /// Default tint, sRGB hex.
    pub tint: &'static str,
    /// Default secondary colour, sRGB hex.
    pub color2: &'static str,
    pub rough: f32,
    pub metal: f32,
    pub wear: f32,
    pub opacity: f32,
    pub strength: f32,
    pub brush: &'static str,
}

#[allow(clippy::too_many_arguments)]
const fn p(
    id: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    pattern: Pattern,
    tint: &'static str,
    color2: &'static str,
    rough: f32,
    metal: f32,
) -> Preset {
    Preset { id, aliases, summary, pattern, tint, color2, rough, metal, wear: 0.0, opacity: 1.0, strength: 1.0, brush: "linear" }
}

/// Every preset id. The first entry is the fallback.
pub const PRESETS: &[Preset] = &[
    p(
        "fallback",
        &["missing"],
        "Magenta/black checker: shown for unknown or malformed material keys.",
        Pattern::Checker,
        "#ff00ff",
        "#101010",
        0.5,
        0.0,
    ),
    p(
        "steel_brushed",
        &["steel", "brushed_steel"],
        "Brushed stainless steel; streaks along X (brush=radial for lathe rings).",
        Pattern::Brushed,
        "#b4b8be",
        "#6c7078",
        0.32,
        1.0,
    ),
    p(
        "steel_cast",
        &["cast_steel", "cast_iron", "iron"],
        "Dark sand-cast iron/steel: mottled, pitted, rough.",
        Pattern::Cast,
        "#67645f",
        "#3c3936",
        0.62,
        0.85,
    ),
    Preset {
        wear: 0.12,
        ..p(
            "steel_painted",
            &["painted_steel", "painted"],
            "Industrial enamel over steel; `wear` chips the paint (color2 = bare metal).",
            Pattern::Painted,
            "#e0a422",
            "#9a9ea4",
            0.42,
            0.0,
        )
    },
    Preset {
        strength: 0.55,
        ..p(
            "aluminium",
            // the anodised names are what CAD appearances tend to be called (SolidCraft's
            // `pm/aluminum_anodized` on the perforated beams)
            &["aluminum", "alu", "aluminium_anodized", "aluminum_anodized", "anodized_aluminium", "anodized_aluminum"],
            "Light anodised/brushed aluminium, fine streaks.",
            Pattern::Brushed,
            "#d4d7db",
            "#9aa0a8",
            0.26,
            1.0,
        )
    },
    Preset { strength: 0.6, ..p("brass", &[], "Polished-brushed brass.", Pattern::Brushed, "#e2c06e", "#8a6a2c", 0.24, 1.0) },
    Preset { strength: 0.6, ..p("copper", &[], "Brushed copper.", Pattern::Brushed, "#e59a72", "#8a4a32", 0.26, 1.0) },
    p("rubber", &[], "Black rubber: very rough, fine grain.", Pattern::Rubber, "#26262a", "#141416", 0.88, 0.0),
    p("wood", &[], "Varnished hardwood; grain along object X (color2 = dark grain).", Pattern::Wood, "#b07a45", "#6a4222", 0.55, 0.0),
    p("plastic", &["abs"], "Smooth injection-moulded plastic.", Pattern::Smooth, "#2f7fc4", "#1d4f7a", 0.38, 0.0),
    Preset {
        opacity: 0.28,
        ..p(
            "glass",
            &["acrylic", "perspex"],
            "Clear acrylic/glass (transparent; set opacity, tint).",
            Pattern::Glass,
            "#dcefff",
            "#ffffff",
            0.06,
            0.0,
        )
    },
];

/// Accepted `?k=v` parameter names with a one-line description each.
pub const PARAMS: &[(&str, &str)] = &[
    ("tint", "#hex sRGB base colour (alias: color). #rrggbbaa also sets opacity"),
    ("color2", "#hex sRGB secondary colour (bare metal under paint, dark wood grain, ...)"),
    ("rough", "roughness 0..1 (alias: roughness)"),
    ("metal", "metalness 0..1 (alias: metallic)"),
    ("scale", "pattern size multiplier > 0 (2 = features twice as large)"),
    ("seed", "pattern variation (any number)"),
    ("wear", "0..1 scratches/grime; chips paint on steel_painted"),
    ("opacity", "0..1; < 1 renders transparent (alias: alpha)"),
    ("strength", "pattern contrast 0..2 (0 = flat)"),
    ("brush", "linear | radial (brushed patterns)"),
];

/// Structured parse error (message + what to do about it).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MaterialError {
    pub key: String,
    pub message: String,
    pub hint: String,
}

impl std::fmt::Display for MaterialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "material '{}': {} ({})", self.key, self.message, self.hint)
    }
}

pub fn preset(id: &str) -> Option<&'static Preset> {
    let id = id.to_ascii_lowercase();
    PRESETS.iter().find(|p| p.id == id || p.aliases.contains(&id.as_str()))
}

/// The fallback material (magenta checker).
pub fn fallback() -> MaterialParams {
    from_preset(&PRESETS[0])
}

fn from_preset(p: &'static Preset) -> MaterialParams {
    let t = parse_hex(p.tint).unwrap_or([1.0, 0.0, 1.0, 1.0]);
    let c2 = parse_hex(p.color2).unwrap_or([0.0; 4]);
    let lt = srgb3_to_linear([t[0], t[1], t[2]]);
    MaterialParams {
        preset: p.id,
        pattern: p.pattern,
        base_color: [lt[0], lt[1], lt[2], p.opacity],
        color2: srgb3_to_linear([c2[0], c2[1], c2[2]]),
        roughness: p.rough,
        metallic: p.metal,
        scale: 1.0,
        seed: 0.0,
        wear: p.wear,
        strength: p.strength,
        brush_radial: p.brush == "radial",
    }
}

/// Parse a material key. Accepts `pm/<id>?k=v&...`; a bare `<id>` (no `pm/`) is accepted too.
/// Ids are case-insensitive and may be aliases (`steel` → `steel_brushed`).
pub fn parse(key: &str) -> Result<MaterialParams, MaterialError> {
    let err = |message: String, hint: &str| MaterialError { key: key.to_string(), message, hint: hint.to_string() };
    let k = key.trim();
    let body = k.strip_prefix("pm/").unwrap_or(k);
    let (id, query) = body.split_once('?').unwrap_or((body, ""));
    if id.is_empty() {
        return Err(err("empty material id".into(), "use 'pm/<id>', e.g. 'pm/steel_brushed'; render.materials lists ids"));
    }
    let Some(pr) = preset(id) else {
        let ids: Vec<&str> = PRESETS.iter().map(|p| p.id).collect();
        let similar = gv_core::registry::similar(id, ids.iter().copied());
        let hint = if similar.is_empty() {
            format!("known ids: {}", ids.join(", "))
        } else {
            format!("did you mean: {}? (render.materials lists all ids)", similar.join(", "))
        };
        return Err(err(format!("unknown material id '{id}'"), &hint));
    };
    let mut m = from_preset(pr);
    for kv in query.split('&').filter(|s| !s.is_empty()) {
        let (name, val) = kv
            .split_once('=')
            .ok_or_else(|| err(format!("parameter '{kv}' has no value"), "write parameters as k=v, e.g. '?rough=0.4'"))?;
        let num = |lo: f32, hi: f32| -> Result<f32, MaterialError> {
            let v: f32 =
                val.trim().parse().map_err(|_| err(format!("{name}={val}: not a number"), "use a decimal number, e.g. rough=0.35"))?;
            if !v.is_finite() || v < lo || v > hi {
                return Err(err(format!("{name}={val} out of range {lo}..{hi}"), "clamp the value into the documented range"));
            }
            Ok(v)
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "tint" | "color" | "colour" => {
                let c = parse_hex(val).map_err(|e| err(e, "tint takes #rgb, #rrggbb or #rrggbbaa (sRGB)"))?;
                let l = srgb3_to_linear([c[0], c[1], c[2]]);
                let a = if val.trim().trim_start_matches('#').len() == 8 { c[3] } else { m.base_color[3] };
                m.base_color = [l[0], l[1], l[2], a];
            }
            "color2" | "colour2" => {
                let c = parse_hex(val).map_err(|e| err(e, "color2 takes #rgb or #rrggbb (sRGB)"))?;
                m.color2 = srgb3_to_linear([c[0], c[1], c[2]]);
            }
            "rough" | "roughness" => m.roughness = num(0.0, 1.0)?,
            "metal" | "metallic" | "metalness" => m.metallic = num(0.0, 1.0)?,
            "scale" => {
                m.scale = num(0.0, 1000.0)?;
                if m.scale <= 0.0 {
                    return Err(err("scale must be > 0".into(), "use e.g. scale=0.5 for finer or scale=2 for coarser patterns"));
                }
            }
            "seed" => m.seed = num(-1.0e6, 1.0e6)?,
            "wear" => m.wear = num(0.0, 1.0)?,
            "opacity" | "alpha" => m.base_color[3] = num(0.0, 1.0)?,
            "strength" => m.strength = num(0.0, 2.0)?,
            "brush" => {
                m.brush_radial = match val.trim().to_ascii_lowercase().as_str() {
                    "linear" => false,
                    "radial" => true,
                    other => return Err(err(format!("brush={other}"), "brush is 'linear' or 'radial'")),
                }
            }
            other => {
                let names: Vec<&str> = PARAMS.iter().map(|(n, _)| *n).collect();
                return Err(err(format!("unknown parameter '{other}'"), &format!("valid parameters: {}", names.join(", "))));
            }
        }
    }
    Ok(m)
}

/// Dense material id (index into [`MaterialTable`]). 0 is always the fallback.
pub type MaterialId = u32;

/// Interns material keys → ids. Runtime (not simulation) state; lives in the world as a runtime
/// resource. Lookups only (BTreeMap), never order-dependent.
#[derive(Clone, Debug)]
pub struct MaterialTable {
    params: Vec<MaterialParams>,
    keys: Vec<String>,
    by_key: BTreeMap<String, MaterialId>,
    /// Keys that failed to parse → error (they map to the fallback id).
    pub errors: BTreeMap<String, MaterialError>,
    /// Bumps whenever a material is added (consumers re-snapshot `params`).
    pub version: u64,
}

impl Default for MaterialTable {
    fn default() -> Self {
        let mut t = MaterialTable {
            params: vec![fallback()],
            keys: vec!["pm/fallback".into()],
            by_key: BTreeMap::new(),
            errors: BTreeMap::new(),
            version: 1,
        };
        t.by_key.insert("pm/fallback".into(), 0);
        t
    }
}

/// Material used when neither the Visual nor the mesh names one.
pub const DEFAULT_KEY: &str = "pm/steel_brushed";

impl MaterialTable {
    /// Id for `key` (parsing and interning on first use). Malformed keys map to the fallback (0)
    /// and are recorded in `errors`.
    pub fn intern(&mut self, key: &str) -> MaterialId {
        let key = if key.trim().is_empty() { DEFAULT_KEY } else { key };
        if let Some(&id) = self.by_key.get(key) {
            return id;
        }
        let id = match parse(key) {
            Ok(m) => {
                self.params.push(m);
                self.keys.push(key.to_string());
                self.version += 1;
                (self.params.len() - 1) as MaterialId
            }
            Err(e) => {
                log::warn!(target: "render", "{e}; drawing the fallback checker");
                self.errors.insert(key.to_string(), e);
                0
            }
        };
        self.by_key.insert(key.to_string(), id);
        id
    }
    pub fn get(&self, id: MaterialId) -> &MaterialParams {
        self.params.get(id as usize).unwrap_or(&self.params[0])
    }
    pub fn key(&self, id: MaterialId) -> &str {
        self.keys.get(id as usize).map_or("pm/fallback", |s| s.as_str())
    }
    pub fn params(&self) -> &[MaterialParams] {
        &self.params
    }
    pub fn len(&self) -> usize {
        self.params.len()
    }
    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }
}

/// Linear luminance-preserving helper for tests/tools: sRGB hex → linear RGB.
pub fn hex_to_linear(hex: &str) -> Option<[f32; 3]> {
    parse_hex(hex).ok().map(|c| [srgb_to_linear(c[0]), srgb_to_linear(c[1]), srgb_to_linear(c[2])])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_parse_and_aliases_resolve() {
        for p in PRESETS {
            let m = parse(&format!("pm/{}", p.id)).unwrap();
            assert_eq!(m.preset, p.id);
            for a in p.aliases {
                assert_eq!(parse(&format!("pm/{a}")).unwrap().preset, p.id);
            }
        }
        assert_eq!(parse("pm/Brushed_Steel").unwrap().preset, "steel_brushed");
        assert_eq!(parse("brass").unwrap().preset, "brass", "bare ids are accepted");
        // the cooked perforated beams bake this CAD appearance name (engine_tools-9)
        assert_eq!(parse("pm/aluminum_anodized").unwrap().preset, "aluminium");
        assert!(parse("pm/glass").unwrap().is_transparent());
        assert!(!parse("pm/rubber").unwrap().is_transparent());
    }

    #[test]
    fn params_override_defaults() {
        let m = parse("pm/steel_painted?tint=#ff0000&rough=0.2&metal=0.5&scale=2&seed=7&wear=0.9&strength=0.3&brush=radial").unwrap();
        assert!((m.base_color[0] - 1.0).abs() < 1e-6 && m.base_color[1] == 0.0);
        assert_eq!((m.roughness, m.metallic, m.scale, m.seed, m.wear, m.strength), (0.2, 0.5, 2.0, 7.0, 0.9, 0.3));
        assert!(m.brush_radial);
        let g = parse("pm/acrylic?tint=#ffffff80").unwrap();
        assert!((g.base_color[3] - 128.0 / 255.0).abs() < 1e-6);
        assert!(!parse("pm/glass?opacity=1").unwrap().is_transparent());
        let gpu = m.to_gpu();
        assert_eq!(gpu[3][1], Pattern::Painted as u32 as f32);
    }

    #[test]
    fn errors_are_actionable() {
        let e = parse("pm/stell_brushed").unwrap_err();
        assert!(e.message.contains("unknown material id"), "{e}");
        assert!(e.hint.contains("steel_brushed"), "{e}");
        let e = parse("pm/brass?rogh=0.2").unwrap_err();
        assert!(e.hint.contains("rough"), "{e}");
        assert!(parse("pm/brass?rough=2").unwrap_err().message.contains("out of range"));
        assert!(parse("pm/brass?rough=abc").is_err());
        assert!(parse("pm/brass?tint=#12").is_err());
        assert!(parse("pm/brass?scale=0").is_err());
        assert!(parse("pm/brass?brush=zigzag").is_err());
        assert!(parse("pm/brass?rough").is_err());
        assert!(parse("pm/").is_err());
    }

    #[test]
    fn table_interns_and_falls_back() {
        let mut t = MaterialTable::default();
        let a = t.intern("pm/brass");
        assert_eq!(t.intern("pm/brass"), a);
        assert_ne!(a, 0);
        assert_eq!(t.intern("pm/nope"), 0);
        assert!(t.errors.contains_key("pm/nope"));
        let d = t.intern("");
        assert_eq!(t.get(d).preset, "steel_brushed");
        assert_eq!(t.key(a), "pm/brass");
        assert_eq!(t.get(999).preset, "fallback");
    }
}
