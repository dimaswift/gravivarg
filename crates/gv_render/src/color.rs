//! Colour helpers. Convention: anything an agent types (material `tint=#hex`, settings colours,
//! debug colours) is **sRGB 0..1** (what a colour picker shows); everything handed to shaders as a
//! surface colour is **linear**. Conversions happen once, here.

/// sRGB transfer function → linear (exact piecewise curve).
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Linear → sRGB transfer function.
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

pub fn srgb3_to_linear(c: [f32; 3]) -> [f32; 3] {
    [srgb_to_linear(c[0]), srgb_to_linear(c[1]), srgb_to_linear(c[2])]
}

/// Parse `#rgb`, `#rrggbb` or `#rrggbbaa` (leading `#` optional) into sRGB RGBA 0..1.
pub fn parse_hex(s: &str) -> Result<[f32; 4], String> {
    let h = s.trim().trim_start_matches('#');
    let nib = |c: u8| -> Result<u8, String> {
        (c as char).to_digit(16).map(|d| d as u8).ok_or_else(|| format!("'{s}' is not a hex colour (bad digit '{}')", c as char))
    };
    let b = h.as_bytes();
    let to_f = |v: u8| v as f32 / 255.0;
    match b.len() {
        3 => {
            let r = nib(b[0])?;
            let g = nib(b[1])?;
            let bl = nib(b[2])?;
            Ok([to_f(r * 17), to_f(g * 17), to_f(bl * 17), 1.0])
        }
        6 | 8 => {
            let mut out = [0.0, 0.0, 0.0, 1.0];
            for (i, o) in out.iter_mut().enumerate().take(b.len() / 2) {
                *o = to_f(nib(b[2 * i])? * 16 + nib(b[2 * i + 1])?);
            }
            Ok(out)
        }
        _ => Err(format!("'{s}' is not a hex colour; use #rgb, #rrggbb or #rrggbbaa (e.g. #b0b4ba)")),
    }
}

/// sRGB 0..1 → `#rrggbb`.
pub fn to_hex(c: [f32; 3]) -> String {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", q(c[0]), q(c[1]), q(c[2]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex("#fff").unwrap(), [1.0, 1.0, 1.0, 1.0]);
        let c = parse_hex("b0b4ba").unwrap();
        assert!((c[0] - 176.0 / 255.0).abs() < 1e-6 && c[3] == 1.0);
        assert!((parse_hex("#00000080").unwrap()[3] - 128.0 / 255.0).abs() < 1e-6);
        assert!(parse_hex("#12").is_err());
        assert!(parse_hex("#zzzzzz").is_err());
        assert_eq!(to_hex([1.0, 0.0, 0.5]), "#ff0080");
    }
    #[test]
    fn srgb_roundtrip() {
        for i in 0..=20 {
            let v = i as f32 / 20.0;
            assert!((linear_to_srgb(srgb_to_linear(v)) - v).abs() < 1e-5);
        }
        assert!((srgb_to_linear(0.5) - 0.214).abs() < 1e-3);
    }
}
