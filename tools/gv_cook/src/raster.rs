//! Tiny software renderer for `gv_cook inspect --png`: colliders (convex parts in distinct
//! colours, outlines, anchors) and meshes (orthographic front view = the game view, z-buffer,
//! Lambert shading). For agents to *look at* cooked assets; not used by the engine.
use crate::geom::{self, P2};
use gv_assets::{Collider2D, MeshData};
use std::collections::BTreeMap;

pub type Rgba = [u8; 4];

pub struct Image {
    pub w: u32,
    pub h: u32,
    pub px: Vec<Rgba>,
}

impl Image {
    pub fn new(w: u32, h: u32, bg: Rgba) -> Image {
        Image { w, h, px: vec![bg; (w * h) as usize] }
    }
    fn idx(&self, x: i64, y: i64) -> Option<usize> {
        (x >= 0 && y >= 0 && x < self.w as i64 && y < self.h as i64).then(|| (y as u32 * self.w + x as u32) as usize)
    }
    pub fn blend(&mut self, x: i64, y: i64, c: Rgba) {
        if let Some(i) = self.idx(x, y) {
            let a = c[3] as u32;
            let d = &mut self.px[i];
            for k in 0..3 {
                d[k] = ((c[k] as u32 * a + d[k] as u32 * (255 - a)) / 255) as u8;
            }
            d[3] = 255;
        }
    }
    pub fn line(&mut self, a: P2, b: P2, c: Rgba, width: i64) {
        let n = ((b[0] - a[0]).abs().max((b[1] - a[1]).abs()).ceil() as i64).max(1);
        for i in 0..=n {
            let t = i as f64 / n as f64;
            let (x, y) = ((a[0] + t * (b[0] - a[0])).round() as i64, (a[1] + t * (b[1] - a[1])).round() as i64);
            for dy in 0..width {
                for dx in 0..width {
                    self.blend(x + dx - width / 2, y + dy - width / 2, c);
                }
            }
        }
    }
    pub fn cross(&mut self, p: P2, r: f64, c: Rgba) {
        self.line([p[0] - r, p[1]], [p[0] + r, p[1]], c, 2);
        self.line([p[0], p[1] - r], [p[0], p[1] + r], c, 2);
    }
    pub fn png(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, self.w, self.h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let data: Vec<u8> = self.px.iter().flatten().copied().collect();
            if let Ok(mut wr) = enc.write_header() {
                let _ = wr.write_image_data(&data);
            }
        }
        buf
    }
}

/// World (engine XY, m) → pixel transform fitting `[lo, hi]` into the image with a margin.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub scale: f64,
    pub lo: P2,
    pub margin: f64,
    pub h: f64,
}
impl View {
    pub fn fit(lo: P2, hi: P2, w: u32, h: u32) -> View {
        let margin = 0.06 * w.min(h) as f64;
        let ext = [(hi[0] - lo[0]).max(1e-9), (hi[1] - lo[1]).max(1e-9)];
        let scale = ((w as f64 - 2.0 * margin) / ext[0]).min((h as f64 - 2.0 * margin) / ext[1]);
        // centre
        let used = [ext[0] * scale, ext[1] * scale];
        let lo =
            [lo[0] - ((w as f64 - 2.0 * margin) - used[0]) / (2.0 * scale), lo[1] - ((h as f64 - 2.0 * margin) - used[1]) / (2.0 * scale)];
        View { scale, lo, margin, h: h as f64 }
    }
    pub fn px(&self, p: P2) -> P2 {
        [(p[0] - self.lo[0]) * self.scale + self.margin, self.h - ((p[1] - self.lo[1]) * self.scale + self.margin)]
    }
    pub fn world(&self, x: f64, y: f64) -> P2 {
        [(x - self.margin) / self.scale + self.lo[0], (self.h - y - self.margin) / self.scale + self.lo[1]]
    }
}

/// Distinct colour `i` (golden-angle hue walk).
pub fn palette(i: usize) -> Rgba {
    let h = (i as f64 * 0.618_033_988_75).fract() * 6.0;
    let (s, v) = (0.55, 0.92);
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    [((r + m) * 255.0) as u8, ((g + m) * 255.0) as u8, ((b + m) * 255.0) as u8, 255]
}

fn bounds(points: impl Iterator<Item = P2>) -> (P2, P2) {
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in points {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if !lo[0].is_finite() {
        return ([-0.01, -0.01], [0.01, 0.01]);
    }
    (lo, hi)
}

fn f64p(p: &[f32; 2]) -> P2 {
    [p[0] as f64, p[1] as f64]
}

fn draw_axes(img: &mut Image, v: &View) {
    let o = v.px([0.0, 0.0]);
    let grey = [150, 150, 150, 160];
    img.line([0.0, o[1]], [img.w as f64, o[1]], grey, 1);
    img.line([o[0], 0.0], [o[0], img.h as f64], grey, 1);
    // 10 mm scale bar, bottom-left
    let y = img.h as f64 - 0.4 * v.margin;
    img.line([0.5 * v.margin, y], [0.5 * v.margin + 0.01 * v.scale, y], [0, 0, 0, 255], 3);
}

fn draw_outlines(img: &mut Image, v: &View, c: &Collider2D, color: Rgba) {
    for r in &c.outlines {
        for i in 0..r.len() {
            img.line(v.px(f64p(&r[i])), v.px(f64p(&r[(i + 1) % r.len()])), color, 2);
        }
    }
}

fn draw_anchors(img: &mut Image, v: &View, anchors: &BTreeMap<String, [f32; 2]>) {
    for p in anchors.values() {
        img.cross(v.px(f64p(p)), 0.025 * img.w.min(img.h) as f64, [20, 60, 220, 255]);
    }
}

/// Convex parts filled in distinct colours, part edges, outlines (black), anchors (blue).
pub fn render_collider(c: &Collider2D, anchors: &BTreeMap<String, [f32; 2]>, w: u32, h: u32) -> Image {
    let mut img = Image::new(w, h, [255, 255, 255, 255]);
    let (lo, hi) = bounds(c.convex_parts.iter().chain(&c.outlines).flatten().map(f64p).chain(anchors.values().map(f64p)));
    let v = View::fit(lo, hi, w, h);
    draw_axes(&mut img, &v);
    for (i, part) in c.convex_parts.iter().enumerate() {
        let poly: Vec<P2> = part.iter().map(f64p).collect();
        let pix: Vec<P2> = poly.iter().map(|p| v.px(*p)).collect();
        let (plo, phi) = bounds(pix.iter().copied());
        let col = palette(i);
        for y in plo[1].floor() as i64..=phi[1].ceil() as i64 {
            for x in plo[0].floor() as i64..=phi[0].ceil() as i64 {
                if geom::point_in_convex(v.world(x as f64 + 0.5, y as f64 + 0.5), &poly, 0.0) {
                    img.blend(x, y, col);
                }
            }
        }
    }
    for part in &c.convex_parts {
        for i in 0..part.len() {
            img.line(v.px(f64p(&part[i])), v.px(f64p(&part[(i + 1) % part.len()])), [90, 90, 90, 140], 1);
        }
    }
    draw_outlines(&mut img, &v, c, [0, 0, 0, 255]);
    draw_anchors(&mut img, &v, anchors);
    img
}

/// Front view (looking down −Z) of LOD `lod`, optional collider outline (red) and anchors.
pub fn render_mesh(m: &MeshData, lod: usize, overlay: Option<&Collider2D>, anchors: &BTreeMap<String, [f32; 2]>, w: u32, h: u32) -> Image {
    let mut img = Image::new(w, h, [255, 255, 255, 255]);
    let (lo, hi) = bounds(m.vertices.iter().map(|v| [v.pos[0] as f64, v.pos[1] as f64]));
    let view = View::fit(lo, hi, w, h);
    let mut zbuf = vec![f32::NEG_INFINITY; (w * h) as usize];
    let l = {
        let l = [0.35f32, 0.45, 1.0];
        let n = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
        l.map(|x| x / n)
    };
    let base = [176.0f32, 186.0, 200.0];
    if let Some(subs) = m.lods.get(lod) {
        for s in subs {
            let ix = &m.indices[s.first_index as usize..(s.first_index + s.index_count) as usize];
            for t in ix.chunks_exact(3) {
                let vs = [m.vertices[t[0] as usize], m.vertices[t[1] as usize], m.vertices[t[2] as usize]];
                let p: Vec<P2> = vs.iter().map(|v| view.px([v.pos[0] as f64, v.pos[1] as f64])).collect();
                let area = geom::cross(geom::sub(p[1], p[0]), geom::sub(p[2], p[0]));
                if area.abs() < 1e-12 {
                    continue;
                }
                let (plo, phi) = bounds(p.iter().copied());
                for y in plo[1].floor().max(0.0) as i64..=phi[1].ceil().min(h as f64 - 1.0) as i64 {
                    for x in plo[0].floor().max(0.0) as i64..=phi[0].ceil().min(w as f64 - 1.0) as i64 {
                        let q = [x as f64 + 0.5, y as f64 + 0.5];
                        let b0 = geom::cross(geom::sub(p[2], p[1]), geom::sub(q, p[1])) / area;
                        let b1 = geom::cross(geom::sub(p[0], p[2]), geom::sub(q, p[2])) / area;
                        let b2 = 1.0 - b0 - b1;
                        if b0 < -1e-9 || b1 < -1e-9 || b2 < -1e-9 {
                            continue;
                        }
                        let bw = [b0 as f32, b1 as f32, b2 as f32];
                        let z = bw[0] * vs[0].pos[2] + bw[1] * vs[1].pos[2] + bw[2] * vs[2].pos[2];
                        let i = (y as u32 * w + x as u32) as usize;
                        if z <= zbuf[i] {
                            continue;
                        }
                        zbuf[i] = z;
                        let n: [f32; 3] =
                            std::array::from_fn(|j| bw[0] * vs[0].normal[j] + bw[1] * vs[1].normal[j] + bw[2] * vs[2].normal[j]);
                        let nl = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
                        let d = ((n[0] * l[0] + n[1] * l[1] + n[2] * l[2]) / nl).max(0.0);
                        let s = 0.3 + 0.7 * d;
                        img.px[i] = [(base[0] * s) as u8, (base[1] * s) as u8, (base[2] * s) as u8, 255];
                    }
                }
            }
        }
    }
    draw_axes(&mut img, &view);
    if let Some(c) = overlay {
        draw_outlines(&mut img, &view, c, [220, 30, 30, 255]);
    }
    draw_anchors(&mut img, &view, anchors);
    img
}
