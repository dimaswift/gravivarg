//! Screenshot payloads: find the PNG in a `render.screenshot` reply, validate it, save it under
//! `.gravivarg/shots/`, and produce a bounded-size copy for inline MCP image content.
use crate::util::{codes, err};
use base64::Engine as _;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Inline images larger than this (either side) are box-downscaled; the saved file is full size.
pub const MAX_INLINE: u32 = 1024;

pub struct Shot {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The reply without the image bytes (tick, camera, ...).
    pub meta: Value,
}

fn bad(msg: impl Into<String>) -> Value {
    err(
        codes::BAD_REPLY,
        msg,
        "render.screenshot must reply {png_base64, width, height, tick} (standard base64 PNG) or {path} to a PNG file",
    )
}

/// Accepts `png_base64` | `png` | `image` | `data` (base64, optional data: URL prefix) or `path`.
pub fn from_reply(mut v: Value, root: &Path) -> Result<Shot, Value> {
    let Some(obj) = v.as_object_mut() else { return Err(bad("render.screenshot returned a non-object")) };
    let mut png = None;
    for key in ["png_base64", "png", "image", "data"] {
        if let Some(Value::String(s)) = obj.remove(key) {
            let s = s.trim();
            let s = s.split_once(";base64,").map_or(s, |(_, b)| b);
            png = Some(
                base64::engine::general_purpose::STANDARD
                    .decode(s)
                    .map_err(|e| bad(format!("screenshot '{key}' is not valid base64: {e}")))?,
            );
            break;
        }
    }
    if png.is_none()
        && let Some(p) = obj.get("path").and_then(Value::as_str)
    {
        let p = root.join(p);
        png = Some(std::fs::read(&p).map_err(|e| bad(format!("cannot read screenshot file {}: {e}", p.display())))?);
    }
    let png = png.ok_or_else(|| bad("render.screenshot reply has no image"))?;
    let (width, height) = dims(&png)?;
    Ok(Shot { png, width, height, meta: v })
}

/// Validate the PNG signature and header; returns (width, height).
pub fn dims(png: &[u8]) -> Result<(u32, u32), Value> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(bad("screenshot bytes are not a PNG (bad signature)"));
    }
    let reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().map_err(|e| bad(format!("invalid PNG: {e}")))?;
    let i = reader.info();
    Ok((i.width, i.height))
}

static SEQ: AtomicU64 = AtomicU64::new(1);

/// Save under `<root>/.gravivarg/shots/<engine>-t<tick>-<unix>-<n>.png`.
pub fn save(shot: &Shot, root: &Path, engine: &str) -> Result<PathBuf, Value> {
    let dir = root.join(".gravivarg/shots");
    std::fs::create_dir_all(&dir)
        .map_err(|e| err(codes::BAD_REPLY, format!("cannot create {}: {e}", dir.display()), "check that the project root is writable"))?;
    let tick = shot.meta["tick"].as_u64().map_or(String::new(), |t| format!("-t{t}"));
    let name = format!("{engine}{tick}-{}-{}.png", crate::util::unix_now(), SEQ.fetch_add(1, Ordering::Relaxed));
    let path = dir.join(name);
    std::fs::write(&path, &shot.png)
        .map_err(|e| err(codes::BAD_REPLY, format!("cannot write {}: {e}", path.display()), "check disk space/permissions"))?;
    Ok(path)
}

/// PNG for inline display: the original, or a box-downscaled copy when a side exceeds `max`.
/// Returns (png, width, height).
pub fn inline(shot: &Shot, max: u32) -> (Vec<u8>, u32, u32) {
    let f = shot.width.max(shot.height).div_ceil(max.max(1));
    if f <= 1 {
        return (shot.png.clone(), shot.width, shot.height);
    }
    downscale(&shot.png, f).unwrap_or_else(|| (shot.png.clone(), shot.width, shot.height))
}

fn downscale(png_bytes: &[u8], f: u32) -> Option<(Vec<u8>, u32, u32)> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(png_bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let ch = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };
    let (w, h, stride) = (info.width as usize, info.height as usize, info.line_size);
    let f = f as usize;
    let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = vec![0u8; ow * oh * ch];
    for oy in 0..oh {
        for ox in 0..ow {
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for y in oy * f..((oy + 1) * f).min(h) {
                for x in ox * f..((ox + 1) * f).min(w) {
                    let p = y * stride + x * ch;
                    for c in 0..ch {
                        acc[c] += buf[p + c] as u32;
                    }
                    n += 1;
                }
            }
            let o = (oy * ow + ox) * ch;
            for c in 0..ch {
                out[o + c] = (acc[c] / n.max(1)) as u8;
            }
        }
    }
    let mut enc_out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut enc_out, ow as u32, oh as u32);
        enc.set_color(info.color_type);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(&out).ok()?;
    }
    Some((enc_out, ow as u32, oh as u32))
}

/// Caption JSON for the tool result.
pub fn caption(shot: &Shot, saved: &Path, root: &Path, inline_size: (u32, u32), engine: &str) -> Value {
    let mut c = json!({
        "engine": engine,
        "path": saved.strip_prefix(root).unwrap_or(saved).display().to_string(),
        "width": shot.width,
        "height": shot.height,
        "png_bytes": shot.png.len(),
    });
    if inline_size != (shot.width, shot.height) {
        c["inline"] =
            json!({"width": inline_size.0, "height": inline_size.1, "note": "downscaled for display; the saved file is full size"});
    }
    if let Some(m) = shot.meta.as_object() {
        for (k, v) in m {
            if c.get(k).is_none() {
                c[k] = v.clone();
            }
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % 256) as u8, 7, 9, 255]).collect();
        wr.write_image_data(&px).unwrap();
        drop(wr);
        out
    }

    #[test]
    fn extracts_validates_and_downscales() {
        let png = png_rgba(40, 20);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let s = from_reply(json!({"png_base64": b64, "width": 40, "height": 20, "tick": 9}), Path::new(".")).unwrap();
        assert_eq!((s.width, s.height), (40, 20));
        assert_eq!(s.meta["tick"], 9);
        assert!(s.meta.get("png_base64").is_none());
        let (small, w, h) = inline(&s, 16);
        assert_eq!((w, h), (14, 7));
        assert_eq!(dims(&small).unwrap(), (14, 7));
        let (same, w, h) = inline(&s, 1024);
        assert_eq!((w, h, same.len()), (40, 20, png.len()));
    }

    #[test]
    fn rejects_garbage() {
        let e = from_reply(json!({"png_base64": "!!"}), Path::new(".")).err().unwrap();
        assert_eq!(e["code"], codes::BAD_REPLY);
        assert!(from_reply(json!({"png_base64": "aGVsbG8="}), Path::new(".")).is_err());
        assert!(from_reply(json!({"width": 3}), Path::new(".")).is_err());
        assert!(from_reply(json!(3), Path::new(".")).is_err());
    }
}
