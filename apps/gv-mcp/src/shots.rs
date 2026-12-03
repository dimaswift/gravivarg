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

/// The engine's largest screenshot side (render.screenshot takes 16..=8192).
pub const MAX_SIDE: u32 = 8192;

fn bad(msg: impl Into<String>) -> Value {
    err(codes::BAD_REPLY, msg, "render.screenshot must reply {data, width, height, tick} with the PNG as standard base64")
}

/// The image in a render.screenshot reply: `data` | `png_base64` | `png` | `image` (base64,
/// optional data: URL prefix). It must not be larger than `requested` (the size the tool asked
/// for) nor than [`MAX_SIDE`]: the reply comes from whatever holds the token, and its header
/// sizes the decode buffers. A `path` in the reply is never read (it could name any file).
pub fn from_reply(mut v: Value, requested: (u32, u32)) -> Result<Shot, Value> {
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
    let png = png.ok_or_else(|| bad("render.screenshot reply has no image data"))?;
    let (width, height) = dims(&png)?;
    let (rw, rh) = (requested.0.min(MAX_SIDE), requested.1.min(MAX_SIDE));
    if width > rw || height > rh {
        return Err(bad(format!("the engine sent a {width}x{height} image for a {}x{} request", requested.0, requested.1)));
    }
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

/// Save under `<state>/shots/<engine>-t<tick>-<unix>-<n>.png` (private dir).
pub fn save(shot: &Shot, state: &Path, engine: &str) -> Result<PathBuf, Value> {
    let dir = state.join("shots");
    crate::util::private_dir(&dir)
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
    // from_reply bounds the size; never allocate more than an 8192² RGBA frame regardless.
    let size = reader.output_buffer_size().filter(|n| *n <= (MAX_SIDE as usize).pow(2) * 4)?;
    let mut buf = vec![0u8; size];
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
        let s = from_reply(json!({"png_base64": b64, "width": 40, "height": 20, "tick": 9}), (40, 20)).unwrap();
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
        let e = from_reply(json!({"png_base64": "!!"}), (320, 180)).err().unwrap();
        assert_eq!(e["code"], codes::BAD_REPLY);
        assert!(from_reply(json!({"png_base64": "aGVsbG8="}), (320, 180)).is_err());
        assert!(from_reply(json!({"width": 3}), (320, 180)).is_err());
        assert!(from_reply(json!(3), (320, 180)).is_err());
    }

    #[test]
    fn a_reply_path_is_never_read() {
        // security-14: an impostor engine answering {path} must not make gv-mcp read a file.
        let dir = std::env::temp_dir().join(format!("gv-mcp-shot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("private.png");
        std::fs::write(&file, png_rgba(4, 4)).unwrap();
        let e = from_reply(json!({"path": file.display().to_string(), "tick": 1}), (320, 180)).err().unwrap();
        assert_eq!(e["code"], codes::BAD_REPLY);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn huge_image_headers_are_refused_before_decoding() {
        // security-14: a ~1 KB 1-bit PNG that claims 100000x100000 (10 GB decoded) is refused by
        // its header; so is anything bigger than requested.
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            let crc = |bytes: &[u8]| {
                let mut c = 0xffff_ffffu32;
                for &b in bytes {
                    c ^= b as u32;
                    for _ in 0..8 {
                        c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
                    }
                }
                !c
            };
            out.extend((data.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend(kind);
            out.extend(data);
            let c = crc(&out[start..]);
            out.extend(c.to_be_bytes());
        }
        let mut tiny = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend(100_000u32.to_be_bytes());
        ihdr.extend(100_000u32.to_be_bytes());
        ihdr.extend([1, 0, 0, 0, 0]); // 1-bit grayscale
        chunk(&mut tiny, b"IHDR", &ihdr);
        chunk(&mut tiny, b"IDAT", &[0x78, 0x9c, 0x03, 0x00]);
        chunk(&mut tiny, b"IEND", &[]);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&tiny);
        let e = from_reply(json!({"data": b64}), (4096, 4096)).err().unwrap();
        assert!(e["message"].as_str().unwrap().contains("100000x100000"), "{e}");
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_rgba(64, 32));
        assert!(from_reply(json!({"data": b64.clone()}), (32, 32)).is_err());
        assert!(from_reply(json!({"data": b64}), (64, 32)).is_ok());
    }
}
