//! Themes: the look of every panel, as data. A panel never names a colour or a size of its
//! own (it says `"style": "primary"`), so one `ui.theme` call restyles the whole UI.
//!
//! ```json
//! { "format": "gv-ui-theme/1", "name": "brass", "base": "dark", "font_size": 15, "scale": 1,
//!   "colors": { "WindowBg": "#1c1814f2", "Button": [0.3, 0.25, 0.2, 1] },
//!   "vars": { "WindowRounding": 3, "FramePadding": [8, 4] },
//!   "roles": { "primary": "#c8963c", "danger": "#c24a3a" } }
//! ```
//!
//! `colors` and `vars` go by the names of the widget library's style (`ui.theme {"names":
//! true}` lists them); `roles` are the engine's own names, used by `"style"` and by `"color"`
//! properties in panels.
use crate::doc::check_name;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const THEME_FORMAT: &str = "gv-ui-theme/1";
pub type Rgba = [f32; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Dark,
    Light,
    Classic,
}

/// Role colours every theme has (a theme that does not set one gets these).
pub const ROLES: &[(&str, &str, &str)] = &[
    ("primary", "#3b82f6", "the main action of a panel (button style \"primary\")"),
    ("danger", "#d64545", "destructive actions (button style \"danger\")"),
    ("ok", "#3fb950", "success, running"),
    ("warn", "#d9a13a", "warnings, paused"),
    ("accent", "#6ea8ff", "highlights: selection outlines, active modes"),
    ("dim", "#8a93a3", "secondary text"),
];

/// The names a theme may set: the widget library's style colours and variables (a variable
/// has 1 or 2 numbers).
#[derive(Clone, Debug, Default)]
pub struct Names {
    pub colors: Vec<String>,
    pub vars: Vec<(String, usize)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: String,
    pub base: Base,
    /// Font size in points, and a factor on every size and the font.
    pub font_size: f32,
    pub scale: f32,
    pub colors: BTreeMap<String, Rgba>,
    pub vars: BTreeMap<String, [f32; 2]>,
    pub roles: BTreeMap<String, Rgba>,
    /// The document as it was given.
    pub source: Value,
}

/// `[r, g, b]`, `[r, g, b, a]` (0..1), `"#rgb"`, `"#rrggbb"` or `"#rrggbbaa"`.
pub fn parse_color(v: &Value) -> Option<Rgba> {
    match v {
        Value::Array(a) if a.len() == 3 || a.len() == 4 => {
            let mut c = [0.0, 0.0, 0.0, 1.0];
            for (i, x) in a.iter().enumerate() {
                c[i] = (x.as_f64().filter(|n| n.is_finite())? as f32).clamp(0.0, 1.0);
            }
            Some(c)
        }
        Value::String(s) => parse_hex(s),
        _ => None,
    }
}

fn parse_hex(s: &str) -> Option<Rgba> {
    let h = s.strip_prefix('#')?;
    if !h.is_ascii() {
        return None;
    }
    let d = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).ok();
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let (r, g, bl, a) = match h.len() {
        3 => (d(0)? * 17, d(1)? * 17, d(2)? * 17, 255),
        6 => (b(0)?, b(2)?, b(4)?, 255),
        8 => (b(0)?, b(2)?, b(4)?, b(6)?),
        _ => return None,
    };
    Some([r as f32 / 255.0, g as f32 / 255.0, bl as f32 / 255.0, a as f32 / 255.0])
}

/// `#rrggbb` or `#rrggbbaa`.
pub fn hex(c: Rgba) -> String {
    let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    if b(c[3]) == 255 {
        format!("#{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]))
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]), b(c[3]))
    }
}

/// A colour moved toward white (`t` > 0) or black (`t` < 0).
pub fn shade(c: Rgba, t: f32) -> Rgba {
    let to = if t >= 0.0 { 1.0 } else { 0.0 };
    let k = t.abs().min(1.0);
    [c[0] + (to - c[0]) * k, c[1] + (to - c[1]) * k, c[2] + (to - c[2]) * k, c[3]]
}

/// Black or white, whichever reads better on `c`.
pub fn text_on(c: Rgba) -> Rgba {
    let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if lum > 0.6 { [0.05, 0.05, 0.05, 1.0] } else { [1.0, 1.0, 1.0, 1.0] }
}

fn similar<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> String {
    let s = gv_core::registry::similar(name, known);
    if s.is_empty() { String::new() } else { format!(" (similar: {s:?})") }
}

impl Theme {
    /// Parse and check a theme document against the style names of the widget library.
    pub fn parse(doc: &Value, names: &Names) -> Result<Theme, String> {
        let o = doc.as_object().ok_or("theme: a theme document must be an object")?;
        const KEYS: [&str; 8] = ["format", "name", "base", "font_size", "scale", "colors", "vars", "roles"];
        for k in o.keys() {
            if !KEYS.contains(&k.as_str()) {
                return Err(format!("theme: unknown key '{k}'{}; a theme has {KEYS:?}", similar(k, KEYS.into_iter())));
            }
        }
        if let Some(f) = o.get("format")
            && f != THEME_FORMAT
        {
            return Err(format!("theme.format: {f} is not a format this engine reads (\"{THEME_FORMAT}\")"));
        }
        let name = o.get("name").and_then(Value::as_str).ok_or("theme.name: a theme needs a name (text)")?;
        check_name(name).map_err(|e| format!("theme.name: {e}"))?;
        let base = match o.get("base").map(|b| b.as_str().unwrap_or("?")) {
            None | Some("dark") => Base::Dark,
            Some("light") => Base::Light,
            Some("classic") => Base::Classic,
            Some(b) => return Err(format!("theme.base: '{b}' is not a base; use \"dark\", \"light\" or \"classic\"")),
        };
        let num = |key: &str, lo: f64, hi: f64, default: f32| -> Result<f32, String> {
            match o.get(key) {
                None => Ok(default),
                Some(v) => v
                    .as_f64()
                    .filter(|n| *n >= lo && *n <= hi)
                    .map(|n| n as f32)
                    .ok_or_else(|| format!("theme.{key}: a number from {lo} to {hi}")),
            }
        };
        let font_size = num("font_size", 8.0, 48.0, 15.0)?;
        let scale = num("scale", 0.5, 4.0, 1.0)?;
        let empty = Map::new();
        let section = |key: &str| -> Result<&Map<String, Value>, String> {
            match o.get(key) {
                None => Ok(&empty),
                Some(v) => v.as_object().ok_or_else(|| format!("theme.{key}: must be an object of name: value")),
            }
        };
        let mut colors = BTreeMap::new();
        for (k, v) in section("colors")? {
            if !names.colors.iter().any(|c| c == k) {
                return Err(format!(
                    "theme.colors.{k}: no such style colour{}; ui.theme {{\"names\": true}} lists them",
                    similar(k, names.colors.iter().map(String::as_str))
                ));
            }
            let c = parse_color(v).ok_or_else(|| format!("theme.colors.{k}: a colour is [r, g, b, a] in 0..1 or \"#rrggbb[aa]\""))?;
            colors.insert(k.clone(), c);
        }
        let mut vars = BTreeMap::new();
        for (k, v) in section("vars")? {
            let Some((_, count)) = names.vars.iter().find(|(n, _)| n == k) else {
                return Err(format!(
                    "theme.vars.{k}: no such style variable{}; ui.theme {{\"names\": true}} lists them",
                    similar(k, names.vars.iter().map(|(n, _)| n.as_str()))
                ));
            };
            let pair = match v {
                Value::Number(n) => n.as_f64().map(|x| [x, x]),
                Value::Array(a) if a.len() == 2 && *count == 2 => a[0].as_f64().zip(a[1].as_f64()).map(|(x, y)| [x, y]),
                _ => None,
            };
            let pair = pair.filter(|p| p.iter().all(|x| x.is_finite())).ok_or_else(|| {
                if *count == 2 { format!("theme.vars.{k}: a number or [x, y]") } else { format!("theme.vars.{k}: a number") }
            })?;
            vars.insert(k.clone(), [pair[0] as f32, pair[1] as f32]);
        }
        let mut roles = BTreeMap::new();
        for (k, v) in section("roles")? {
            check_name(k).map_err(|e| format!("theme.roles.{k}: {e}"))?;
            let c = parse_color(v).ok_or_else(|| format!("theme.roles.{k}: a colour is [r, g, b, a] in 0..1 or \"#rrggbb[aa]\""))?;
            roles.insert(k.clone(), c);
        }
        if roles.len() > 64 {
            return Err("theme.roles: at most 64 roles".into());
        }
        Ok(Theme { name: name.to_string(), base, font_size, scale, colors, vars, roles, source: doc.clone() })
    }

    /// A role colour: the theme's, or the default of a well-known role.
    pub fn role(&self, name: &str) -> Option<Rgba> {
        self.roles.get(name).copied().or_else(|| ROLES.iter().find(|(n, _, _)| *n == name).and_then(|(_, c, _)| parse_hex(c)))
    }

    /// A `color` property of a panel: a literal colour, a role, or a style colour the theme sets.
    pub fn color(&self, v: &Value) -> Option<Rgba> {
        parse_color(v).or_else(|| {
            let name = v.as_str()?;
            self.role(name).or_else(|| self.colors.get(name).copied())
        })
    }

    /// What `ui.theme` returns for a theme.
    pub fn to_json(&self) -> Value {
        let mut roles = Map::new();
        for (n, _, _) in ROLES {
            if let Some(c) = self.role(n) {
                roles.insert((*n).to_string(), json!(hex(c)));
            }
        }
        for (k, c) in &self.roles {
            roles.insert(k.clone(), json!(hex(*c)));
        }
        json!({
            "format": THEME_FORMAT,
            "name": self.name,
            "base": match self.base { Base::Dark => "dark", Base::Light => "light", Base::Classic => "classic" },
            "font_size": self.font_size,
            "scale": self.scale,
            "colors": self.colors.iter().map(|(k, c)| (k.clone(), json!(hex(*c)))).collect::<Map<_, _>>(),
            "vars": self.vars.iter().map(|(k, v)| (k.clone(), if v[0] == v[1] { json!(v[0]) } else { json!(v) })).collect::<Map<_, _>>(),
            "roles": roles,
        })
    }
}

/// The themes every engine has. `dark` is the default.
pub fn builtin() -> Vec<Value> {
    vec![
        json!({
            "name": "dark", "base": "dark", "font_size": 15,
            "vars": {
                "WindowRounding": 6, "ChildRounding": 4, "FrameRounding": 4, "PopupRounding": 6, "GrabRounding": 4,
                "TabRounding": 4, "ScrollbarRounding": 8, "WindowPadding": [10, 10], "FramePadding": [8, 4],
                "ItemSpacing": [8, 6], "WindowBorderSize": 1, "FrameBorderSize": 0, "ScrollbarSize": 12,
                "WindowTitleAlign": [0.0, 0.5], "SeparatorTextBorderSize": 1
            },
            "colors": {
                "Text": "#e6e9ef", "TextDisabled": "#8a93a3", "WindowBg": "#16181df2", "ChildBg": "#00000000",
                "PopupBg": "#181b21fa", "Border": "#2c313c", "FrameBg": "#232833", "FrameBgHovered": "#2c3442",
                "FrameBgActive": "#33405a", "TitleBg": "#101216", "TitleBgActive": "#1b2230", "TitleBgCollapsed": "#101216c0",
                "MenuBarBg": "#1b1e25", "ScrollbarBg": "#00000000", "ScrollbarGrab": "#3a4252", "ScrollbarGrabHovered": "#4a5468",
                "ScrollbarGrabActive": "#5a6680", "CheckMark": "#6ea8ff", "SliderGrab": "#6ea8ff", "SliderGrabActive": "#9cc3ff",
                "Button": "#2a3140", "ButtonHovered": "#364155", "ButtonActive": "#42557a", "Header": "#2a3140",
                "HeaderHovered": "#364155", "HeaderActive": "#42557a", "Separator": "#2c313c", "Tab": "#1f242e",
                "TabHovered": "#364155", "TabSelected": "#2f3a50", "TableHeaderBg": "#1f242e", "TableRowBgAlt": "#ffffff08",
                "TextSelectedBg": "#3b82f680", "ModalWindowDimBg": "#00000090"
            },
            "roles": { "primary": "#3b82f6", "danger": "#d64545", "ok": "#3fb950", "warn": "#d9a13a", "accent": "#6ea8ff", "dim": "#8a93a3" }
        }),
        json!({
            "name": "light", "base": "light", "font_size": 15,
            "vars": {
                "WindowRounding": 6, "ChildRounding": 4, "FrameRounding": 4, "PopupRounding": 6, "GrabRounding": 4,
                "TabRounding": 4, "ScrollbarRounding": 8, "WindowPadding": [10, 10], "FramePadding": [8, 4],
                "ItemSpacing": [8, 6], "WindowBorderSize": 1, "ScrollbarSize": 12
            },
            "colors": {
                "Text": "#1b1f27", "TextDisabled": "#737b8a", "WindowBg": "#f4f5f7f5", "PopupBg": "#fffffffa",
                "Border": "#c9ced8", "FrameBg": "#ffffff", "FrameBgHovered": "#e9eef8", "FrameBgActive": "#d7e3fa",
                "TitleBg": "#e3e6eb", "TitleBgActive": "#d3dcec", "Button": "#e3e6eb", "ButtonHovered": "#d3dcec",
                "ButtonActive": "#bccdf0", "Header": "#e3e6eb", "HeaderHovered": "#d3dcec", "HeaderActive": "#bccdf0",
                "CheckMark": "#2563eb", "SliderGrab": "#2563eb", "SliderGrabActive": "#1d4ed8", "ModalWindowDimBg": "#20242c60"
            },
            "roles": { "primary": "#2563eb", "danger": "#c53030", "ok": "#2f855a", "warn": "#b7791f", "accent": "#2563eb", "dim": "#737b8a" }
        }),
        json!({
            "name": "blueprint", "base": "dark", "font_size": 14,
            "vars": {
                "WindowRounding": 0, "ChildRounding": 0, "FrameRounding": 0, "PopupRounding": 0, "GrabRounding": 0,
                "TabRounding": 0, "ScrollbarRounding": 0, "WindowPadding": [8, 8], "FramePadding": [6, 3],
                "ItemSpacing": [6, 5], "WindowBorderSize": 1, "FrameBorderSize": 1, "ScrollbarSize": 10
            },
            "colors": {
                "Text": "#d6e8ff", "TextDisabled": "#6f8fb5", "WindowBg": "#0b2545f0", "PopupBg": "#0b2545fa",
                "Border": "#4f86c6", "FrameBg": "#0f305a", "FrameBgHovered": "#17427a", "FrameBgActive": "#1f5499",
                "TitleBg": "#081c36", "TitleBgActive": "#103a6e", "MenuBarBg": "#0d2b52", "Button": "#13407a",
                "ButtonHovered": "#1b55a0", "ButtonActive": "#2a6fc8", "Header": "#13407a", "HeaderHovered": "#1b55a0",
                "HeaderActive": "#2a6fc8", "CheckMark": "#ffd166", "SliderGrab": "#ffd166", "SliderGrabActive": "#ffe29a",
                "Separator": "#4f86c6", "Tab": "#0f305a", "TabHovered": "#1b55a0", "TabSelected": "#1f5499",
                "TableHeaderBg": "#0f305a", "ScrollbarBg": "#00000000", "ModalWindowDimBg": "#04101f90"
            },
            "roles": { "primary": "#ffd166", "danger": "#ef6f6c", "ok": "#7bd88f", "warn": "#ffb454", "accent": "#ffd166", "dim": "#6f8fb5" }
        }),
        json!({
            "name": "brass", "base": "dark", "font_size": 15,
            "vars": {
                "WindowRounding": 3, "ChildRounding": 2, "FrameRounding": 2, "PopupRounding": 3, "GrabRounding": 2,
                "TabRounding": 2, "ScrollbarRounding": 2, "WindowPadding": [10, 10], "FramePadding": [8, 5],
                "ItemSpacing": [8, 6], "WindowBorderSize": 1, "FrameBorderSize": 1, "ScrollbarSize": 12
            },
            "colors": {
                "Text": "#efe6d5", "TextDisabled": "#9a8f7c", "WindowBg": "#1c1814f4", "PopupBg": "#211c17fa",
                "Border": "#5b4a2f", "FrameBg": "#2a231c", "FrameBgHovered": "#3a3024", "FrameBgActive": "#4a3c2a",
                "TitleBg": "#14110e", "TitleBgActive": "#33291c", "MenuBarBg": "#221d17", "Button": "#3a3024",
                "ButtonHovered": "#4d3f2c", "ButtonActive": "#665235", "Header": "#3a3024", "HeaderHovered": "#4d3f2c",
                "HeaderActive": "#665235", "CheckMark": "#d9a441", "SliderGrab": "#c8963c", "SliderGrabActive": "#e6b65a",
                "Separator": "#5b4a2f", "Tab": "#2a231c", "TabHovered": "#4d3f2c", "TabSelected": "#4a3c2a",
                "TableHeaderBg": "#2a231c", "ScrollbarBg": "#00000000", "ModalWindowDimBg": "#0a080690"
            },
            "roles": { "primary": "#c8963c", "danger": "#c24a3a", "ok": "#7fa650", "warn": "#d9a441", "accent": "#e6b65a", "dim": "#9a8f7c" }
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Names {
        crate::imgui::names()
    }

    #[test]
    fn colours_parse_from_arrays_and_hex() {
        assert_eq!(parse_color(&json!("#fff")), Some([1.0, 1.0, 1.0, 1.0]));
        assert_eq!(parse_color(&json!("#00ff0080")).map(hex), Some("#00ff0080".into()));
        assert_eq!(parse_color(&json!([0.5, 2.0, -1.0])), Some([0.5, 1.0, 0.0, 1.0]));
        for bad in [json!("#12"), json!("fff"), json!("#ggg"), json!([1, 2]), json!(3), json!("#ééé"), json!([1, "a", 0])] {
            assert_eq!(parse_color(&bad), None, "{bad}");
        }
    }

    #[test]
    fn builtin_themes_parse_and_round_trip() {
        let names = names();
        assert!(names.colors.iter().any(|c| c == "WindowBg") && names.vars.iter().any(|(v, n)| v == "FramePadding" && *n == 2));
        for doc in builtin() {
            let t = Theme::parse(&doc, &names).unwrap_or_else(|e| panic!("{}: {e}", doc["name"]));
            let again = Theme::parse(&t.to_json(), &names).unwrap();
            assert_eq!(again.colors.len(), t.colors.len());
            assert_eq!(again.vars, t.vars);
            for (n, _, _) in ROLES {
                assert!(t.role(n).is_some(), "{} lacks role {n}", t.name);
            }
        }
    }

    #[test]
    fn mistakes_are_named() {
        let names = names();
        let e = Theme::parse(&json!({"name": "x", "colors": {"WindowBG": "#000"}}), &names).unwrap_err();
        assert!(e.contains("theme.colors.WindowBG") && e.contains("WindowBg"), "{e}");
        let e = Theme::parse(&json!({"name": "x", "vars": {"FrameRounding": [1, 2]}}), &names).unwrap_err();
        assert!(e.contains("theme.vars.FrameRounding: a number"), "{e}");
        let e = Theme::parse(&json!({"name": "x", "colours": {}}), &names).unwrap_err();
        assert!(e.contains("unknown key 'colours'") && e.contains("colors"), "{e}");
        let e = Theme::parse(&json!({"name": "x", "base": "neon"}), &names).unwrap_err();
        assert!(e.contains("theme.base"), "{e}");
        let e = Theme::parse(&json!({"name": "x", "font_size": 500}), &names).unwrap_err();
        assert!(e.contains("theme.font_size"), "{e}");
    }

    #[test]
    fn panel_colours_resolve_roles_first() {
        let t = Theme::parse(&json!({"name": "x", "roles": {"hot": "#ff0000"}, "colors": {"Text": "#00ff00"}}), &names()).unwrap();
        assert_eq!(t.color(&json!("hot")), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(t.color(&json!("Text")), Some([0.0, 1.0, 0.0, 1.0]));
        assert_eq!(t.color(&json!("primary")).map(hex), Some("#3b82f6".into()));
        assert_eq!(t.color(&json!("nope")), None);
        assert_eq!(text_on([1.0, 1.0, 0.8, 1.0]), [0.05, 0.05, 0.05, 1.0]);
    }
}
