//! CPU-side RGBA8 images: PNG encode/decode and golden-image comparison.
use crate::Image;
use std::path::Path;

/// Result of [`Image::compare`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageDiff {
    /// Largest per-channel absolute difference.
    pub max_delta: u8,
    /// Pixels with any channel differing by more than the tolerance.
    pub mismatched: usize,
    pub total: usize,
    /// Mean absolute per-channel difference (0..255).
    pub mean_delta: f64,
}

impl ImageDiff {
    /// Fraction of mismatched pixels (0..1).
    pub fn mismatch_ratio(&self) -> f64 {
        if self.total == 0 { 0.0 } else { self.mismatched as f64 / self.total as f64 }
    }
}

impl Image {
    /// A solid-colour image.
    pub fn new(width: u32, height: u32, rgba: [u8; 4]) -> Image {
        let mut px = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            px.extend_from_slice(&rgba);
        }
        Image { width, height, rgba: px }
    }

    /// RGBA of pixel (x, y), top-left origin. Out of range → None.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = ((y * self.width + x) * 4) as usize;
        self.rgba.get(i..i + 4).map(|p| [p[0], p[1], p[2], p[3]])
    }

    /// Encode as PNG (RGBA8, fast compression: screenshots are sent often, kept rarely).
    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        self.to_png_with(png::Compression::Fast)
    }

    pub fn to_png_with(&self, compression: png::Compression) -> Result<Vec<u8>, String> {
        if self.rgba.len() != (self.width as usize) * (self.height as usize) * 4 || self.width == 0 || self.height == 0 {
            return Err(format!("image buffer is {} bytes, expected {}x{}x4", self.rgba.len(), self.width, self.height));
        }
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.width, self.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(compression);
            let mut w = enc.write_header().map_err(|e| format!("png header: {e}"))?;
            w.write_image_data(&self.rgba).map_err(|e| format!("png data: {e}"))?;
        }
        Ok(out)
    }

    /// Decode a PNG (8-bit RGBA or RGB; RGB gets alpha 255).
    pub fn from_png(bytes: &[u8]) -> Result<Image, String> {
        let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
        dec.set_transformations(png::Transformations::EXPAND);
        let mut reader = dec.read_info().map_err(|e| format!("png: {e}"))?;
        let size = reader.output_buffer_size().ok_or("png: image too large")?;
        let mut buf = vec![0u8; size];
        let info = reader.next_frame(&mut buf).map_err(|e| format!("png: {e}"))?;
        if info.bit_depth != png::BitDepth::Eight {
            return Err(format!("png: unsupported bit depth {:?}", info.bit_depth));
        }
        buf.truncate(info.buffer_size());
        let rgba = match info.color_type {
            png::ColorType::Rgba => buf,
            png::ColorType::Rgb => buf.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
            png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
            png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            t => return Err(format!("png: unsupported colour type {t:?}")),
        };
        Ok(Image { width: info.width, height: info.height, rgba })
    }

    pub fn load_png(path: &Path) -> Result<Image, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Image::from_png(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Write a PNG, creating parent directories.
    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let bytes = self.to_png_with(png::Compression::Balanced)?;
        std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Per-pixel comparison with a per-channel tolerance. Sizes must match.
    pub fn compare(&self, other: &Image, tolerance: u8) -> Result<ImageDiff, String> {
        if (self.width, self.height) != (other.width, other.height) || self.rgba.len() != other.rgba.len() {
            return Err(format!("size mismatch: {}x{} vs {}x{}", self.width, self.height, other.width, other.height));
        }
        let mut d = ImageDiff { max_delta: 0, mismatched: 0, total: self.rgba.len() / 4, mean_delta: 0.0 };
        let mut sum = 0u64;
        for (a, b) in self.rgba.chunks_exact(4).zip(other.rgba.chunks_exact(4)) {
            let delta = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
            sum += a.iter().zip(b).map(|(x, y)| x.abs_diff(*y) as u64).sum::<u64>();
            d.max_delta = d.max_delta.max(delta);
            if delta > tolerance {
                d.mismatched += 1;
            }
        }
        d.mean_delta = sum as f64 / (self.rgba.len().max(1)) as f64;
        Ok(d)
    }

    /// Visual diff: mismatches in red over a dimmed greyscale of `self`.
    pub fn diff_image(&self, other: &Image, tolerance: u8) -> Image {
        let mut out = Image::new(self.width, self.height, [0, 0, 0, 255]);
        for (i, (a, b)) in self.rgba.chunks_exact(4).zip(other.rgba.chunks_exact(4)).enumerate() {
            let delta = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
            let px = &mut out.rgba[i * 4..i * 4 + 4];
            if delta > tolerance {
                px.copy_from_slice(&[255, 40, 40, 255]);
            } else {
                let l = ((a[0] as u32 + a[1] as u32 + a[2] as u32) / 9) as u8;
                px.copy_from_slice(&[l, l, l, 255]);
            }
        }
        out
    }

    /// Reverse the row order in place (GL readback is bottom-up).
    pub fn flip_rows(&mut self) {
        let row = self.width as usize * 4;
        let h = self.height as usize;
        for y in 0..h / 2 {
            let (top, bot) = self.rgba.split_at_mut((h - 1 - y) * row);
            top[y * row..y * row + row].swap_with_slice(&mut bot[..row]);
        }
    }

    /// Average colour of a rectangle (clamped to the image), as f32 0..255.
    pub fn mean_rgb(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> [f32; 3] {
        let (x1, y1) = (x1.min(self.width), y1.min(self.height));
        let mut s = [0f64; 3];
        let mut n = 0f64;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * self.width + x) * 4) as usize;
                for (acc, v) in s.iter_mut().zip(&self.rgba[i..i + 3]) {
                    *acc += *v as f64;
                }
                n += 1.0;
            }
        }
        let n = n.max(1.0);
        [(s[0] / n) as f32, (s[1] / n) as f32, (s[2] / n) as f32]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_roundtrip_compare_flip() {
        let mut img = Image::new(3, 2, [10, 20, 30, 255]);
        img.rgba[0] = 200;
        let png = img.to_png().unwrap();
        let back = Image::from_png(&png).unwrap();
        assert_eq!(back, img);
        let d = img.compare(&back, 0).unwrap();
        assert_eq!((d.mismatched, d.max_delta), (0, 0));
        let mut other = img.clone();
        other.rgba[5] = 30;
        let d = img.compare(&other, 4).unwrap();
        assert_eq!((d.mismatched, d.max_delta), (1, 10));
        assert_eq!(img.diff_image(&other, 4).pixel(1, 0), Some([255, 40, 40, 255]));
        let mut f = img.clone();
        f.flip_rows();
        assert_eq!(f.pixel(0, 1), img.pixel(0, 0));
        f.flip_rows();
        assert_eq!(f, img);
        assert!(img.compare(&Image::new(2, 2, [0; 4]), 0).is_err());
        assert!(Image::from_png(b"junk").is_err());
        assert!(Image { width: 2, height: 2, rgba: vec![0; 3] }.to_png().is_err());
    }
}
