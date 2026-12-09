//! sokol_gfx renderer: pipelines, GPU mesh cache, per-frame streams, shadow/main passes and the
//! debug overlay. One call to [`Renderer::draw`] = one sokol frame (ends with `sg::commit`).
use crate::shaders as shd;
use glam::{Mat4, Vec2, Vec3, Vec4, camera::rh::proj};
use gv_assets::AssetId;
use gv_render::{
    RenderFrame,
    color::srgb3_to_linear,
    frame::{Aabb, CameraFrame, INSTANCE_FLOATS, MAX_POINT_LIGHTS},
    sprite::SPRITE_FLOATS,
};
use gv_ui::UiDraw;
use sokol::{debugtext as sdtx, gfx as sg};
use std::collections::HashMap;

const INSTANCE_STRIDE: usize = INSTANCE_FLOATS * 4;
const SPRITE_STRIDE: usize = SPRITE_FLOATS * 4;
const VERTEX_STRIDE: i32 = 24;
const LINE_FLOATS: usize = 7;
/// GPU meshes unused for this many frames are destroyed.
const MESH_EVICT_FRAMES: u64 = 600;
const MAX_TEXT_CHARS: i32 = 16 * 1024;

/// Colour/depth formats and sample count of a render target (pipelines are cached per format).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TargetFormat {
    pub color: sg::PixelFormat,
    pub depth: sg::PixelFormat,
    pub samples: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum PipKind {
    Opaque,
    Blend,
    Backdrop,
    Sprites,
    Lines,
    Shadow,
    Ui,
}

struct GpuMesh {
    vbuf: sg::Buffer,
    ibuf: sg::Buffer,
    bytes: usize,
    last_used: u64,
}

/// Smallest stream buffer, and the window (frames) after which a stream that used less than a
/// quarter of its capacity is shrunk back.
const STREAM_MIN_BYTES: usize = 64 * 1024;
const STREAM_SHRINK_FRAMES: u32 = 600;

/// A `write_transient` vertex (or index) buffer that grows on demand and shrinks again after
/// [`STREAM_SHRINK_FRAMES`] frames of using less than a quarter of it.
struct Stream {
    buf: sg::Buffer,
    cap: usize,
    label: &'static std::ffi::CStr,
    index: bool,
    /// Largest write in the current window, and frames in it.
    peak: usize,
    window: u32,
}

impl Stream {
    fn new(label: &'static std::ffi::CStr) -> Stream {
        Stream { buf: sg::Buffer::new(), cap: 0, label, index: false, peak: 0, window: 0 }
    }
    fn index(label: &'static std::ffi::CStr) -> Stream {
        Stream { index: true, ..Stream::new(label) }
    }
    /// Write this frame's data (must happen before the buffer is first bound this frame). Called
    /// once per frame, also with no data, so an oversized buffer is released eventually.
    fn write<T: Copy>(&mut self, data: &[T]) -> Option<sg::Buffer> {
        let bytes = std::mem::size_of_val(data);
        self.peak = self.peak.max(bytes);
        self.window += 1;
        if self.window >= STREAM_SHRINK_FRAMES {
            if self.cap > STREAM_MIN_BYTES && self.peak * 4 < self.cap {
                // a burst (e.g. a million render.draw lines) is over: give the memory back
                sg::destroy_buffer(self.buf);
                self.buf = sg::Buffer::new();
                self.cap = 0;
            }
            self.peak = 0;
            self.window = 0;
        }
        if bytes == 0 {
            return None;
        }
        if bytes > self.cap {
            if self.buf.id != 0 {
                sg::destroy_buffer(self.buf);
            }
            let cap = bytes.next_power_of_two().max(STREAM_MIN_BYTES);
            self.buf = sg::make_buffer(&sg::BufferDesc {
                size: cap,
                usage: sg::BufferUsage {
                    vertex_buffer: !self.index,
                    index_buffer: self.index,
                    write_transient: true,
                    ..Default::default()
                },
                label: self.label.as_ptr(),
                ..Default::default()
            });
            self.cap = if sg::query_buffer_state(self.buf) == sg::ResourceState::Valid { cap } else { 0 };
            if self.cap == 0 {
                log::error!("gv_gfx: could not allocate {cap} byte stream buffer");
                return None;
            }
        }
        sg::write_buffer_transient(&sg::WriteBufferDesc {
            src: sg::WriteBufferSource { data: sg::slice_as_range(data), offset: 0 },
            dst: sg::BufferLocation { buffer: self.buf, offset: 0 },
            size: bytes,
        });
        Some(self.buf)
    }
    fn destroy(&mut self) {
        if self.buf.id != 0 {
            sg::destroy_buffer(self.buf);
        }
        *self = Stream { index: self.index, ..Stream::new(self.label) };
    }
}

/// Vertex + index buffers of a mesh, or None when sokol could not allocate them (both freed).
fn make_mesh_buffers(data: &gv_assets::MeshData) -> Option<(sg::Buffer, sg::Buffer)> {
    let vbuf = sg::make_buffer(&sg::BufferDesc {
        usage: sg::BufferUsage { vertex_buffer: true, ..Default::default() },
        data: sg::slice_as_range(&data.vertices),
        label: c"gv.mesh.vb".as_ptr(),
        ..Default::default()
    });
    let ibuf = sg::make_buffer(&sg::BufferDesc {
        usage: sg::BufferUsage { index_buffer: true, ..Default::default() },
        data: sg::slice_as_range(&data.indices),
        label: c"gv.mesh.ib".as_ptr(),
        ..Default::default()
    });
    if sg::query_buffer_state(vbuf) != sg::ResourceState::Valid || sg::query_buffer_state(ibuf) != sg::ResourceState::Valid {
        sg::destroy_buffer(vbuf);
        sg::destroy_buffer(ibuf);
        return None;
    }
    Some((vbuf, ibuf))
}

/// GPU memory and cache state of a [`Renderer`] (reported in `RendererStatus`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub meshes: usize,
    pub mesh_bytes: usize,
    /// Meshes whose upload failed: `transient` ones (pool/memory exhaustion) are retried.
    pub failed: usize,
    pub failed_transient: usize,
    /// Bytes of the instance, sprite, debug-line and UI stream buffers.
    pub stream_bytes: usize,
}

struct ShadowMap {
    size: i32,
    img: sg::Image,
    att: sg::View,
    tex: sg::View,
}

/// Offscreen colour (+ MSAA resolve) and depth target.
pub struct Offscreen {
    pub width: i32,
    pub height: i32,
    pub samples: i32,
    color: sg::Image,
    color_att: sg::View,
    resolve: Option<(sg::Image, sg::View)>,
    depth: sg::Image,
    depth_att: sg::View,
}

impl Offscreen {
    fn new(width: i32, height: i32, samples: i32) -> Result<Offscreen, String> {
        let img = |usage: sg::ImageUsage, fmt: sg::PixelFormat, samples: i32, label: &std::ffi::CStr| {
            sg::make_image(&sg::ImageDesc {
                usage,
                width,
                height,
                pixel_format: fmt,
                sample_count: samples,
                label: label.as_ptr(),
                ..Default::default()
            })
        };
        let color =
            img(sg::ImageUsage { color_attachment: true, ..Default::default() }, sg::PixelFormat::Rgba8, samples, c"gv.offscreen.color");
        let depth = img(
            sg::ImageUsage { depth_stencil_attachment: true, ..Default::default() },
            sg::PixelFormat::Depth,
            samples,
            c"gv.offscreen.depth",
        );
        let resolve = (samples > 1).then(|| {
            let r =
                img(sg::ImageUsage { resolve_attachment: true, ..Default::default() }, sg::PixelFormat::Rgba8, 1, c"gv.offscreen.resolve");
            let v = sg::make_view(&sg::ViewDesc {
                resolve_attachment: sg::ImageViewDesc { image: r, ..Default::default() },
                ..Default::default()
            });
            (r, v)
        });
        let color_att = sg::make_view(&sg::ViewDesc {
            color_attachment: sg::ImageViewDesc { image: color, ..Default::default() },
            ..Default::default()
        });
        let depth_att = sg::make_view(&sg::ViewDesc {
            depth_stencil_attachment: sg::ImageViewDesc { image: depth, ..Default::default() },
            ..Default::default()
        });
        let t = Offscreen { width, height, samples, color, color_att, resolve, depth, depth_att };
        let ok = [t.color, t.depth]
            .iter()
            .chain(t.resolve.as_ref().map(|r| &r.0))
            .all(|i| sg::query_image_state(*i) == sg::ResourceState::Valid)
            && [t.color_att, t.depth_att]
                .iter()
                .chain(t.resolve.as_ref().map(|r| &r.1))
                .all(|v| sg::query_view_state(*v) == sg::ResourceState::Valid);
        if ok {
            Ok(t)
        } else {
            t.destroy();
            Err(format!("could not create a {width}x{height} offscreen target with {samples}x MSAA"))
        }
    }
    /// The single-sampled RGBA8 image holding the final picture.
    pub fn output(&self) -> sg::Image {
        self.resolve.as_ref().map_or(self.color, |r| r.0)
    }
    fn format(&self) -> TargetFormat {
        TargetFormat { color: sg::PixelFormat::Rgba8, depth: sg::PixelFormat::Depth, samples: self.samples }
    }
    /// Approximate GPU memory: 4-byte colour and depth per sample, plus the resolve image.
    pub fn bytes(&self) -> usize {
        let px = self.width.max(0) as usize * self.height.max(0) as usize;
        px * 8 * self.samples.max(1) as usize + if self.resolve.is_some() { px * 4 } else { 0 }
    }
    fn destroy(&self) {
        sg::destroy_view(self.color_att);
        sg::destroy_view(self.depth_att);
        sg::destroy_image(self.color);
        sg::destroy_image(self.depth);
        if let Some((i, v)) = &self.resolve {
            sg::destroy_view(*v);
            sg::destroy_image(*i);
        }
    }
}

/// Where a frame goes.
pub enum Target<'a> {
    Swapchain(sg::Swapchain),
    Offscreen(&'a Offscreen),
}

/// Per-draw statistics.
#[derive(Clone, Copy, Debug, Default)]
pub struct DrawStats {
    pub draw_calls: u32,
    pub triangles: u64,
    pub width: i32,
    pub height: i32,
    pub shadow: bool,
    /// Sprites drawn (one instanced draw call, two triangles each).
    pub sprites: u32,
    /// Draw calls of the UI (also counted in `draw_calls`).
    pub ui_draw_calls: u32,
}

/// A UI texture on the GPU (the font atlas), replaced when its version changes.
struct UiTex {
    img: sg::Image,
    view: sg::View,
    version: u64,
}

/// Point-to-clip transform and pixels per point of a UI frame drawn into a `width` x
/// `height` target: the UI keeps its layout and is scaled uniformly to fit, from the top-left.
fn ui_fit(ui: &UiDraw, width: i32, height: i32) -> ([f32; 4], f32) {
    let dw = ui.size[0].max(1.0);
    let dh = ui.size[1].max(1.0);
    let k = (width as f32 / dw).min(height as f32 / dh).max(1e-3);
    ([2.0 * k / width as f32, -2.0 * k / height as f32, -1.0, 1.0], k)
}

struct ShadowSetup {
    light_vp: Mat4,
    shadow_mat: Mat4,
    texel_world: f32,
}

/// A mesh that could not be uploaded. Permanent failures (an empty mesh) are never retried;
/// transient ones (buffer pool or GPU memory exhausted) are retried after
/// [`FAILED_RETRY_FRAMES`] frames, or as soon as eviction frees GPU buffers.
struct FailedMesh {
    frame: u64,
    transient: bool,
}
const FAILED_RETRY_FRAMES: u64 = 60;

pub struct Renderer {
    pub backend: sg::Backend,
    zero_to_one: bool,
    origin_top_left: bool,
    shd_lit: sg::Shader,
    shd_shadow: sg::Shader,
    shd_backdrop: sg::Shader,
    shd_sprite: sg::Shader,
    shd_lines: sg::Shader,
    shd_ui: sg::Shader,
    pips: HashMap<(PipKind, TargetFormat), sg::Pipeline>,
    meshes: HashMap<(AssetId, u64), GpuMesh>,
    failed_meshes: HashMap<(AssetId, u64), FailedMesh>,
    inst: Stream,
    /// The frame's sprites (created with the first frame that has any).
    sprites: Stream,
    lines: Stream,
    ui_vtx: Stream,
    ui_idx: Stream,
    ui_tex: HashMap<u64, UiTex>,
    /// Sampled by UI commands whose texture is missing (a 1x1 white pixel).
    ui_white: UiTex,
    ui_smp: sg::Sampler,
    shadow: Option<ShadowMap>,
    shadow_smp: sg::Sampler,
    text: HashMap<TargetFormat, sdtx::Context>,
    frame_no: u64,
}

fn backend_name(b: sg::Backend) -> &'static str {
    match b {
        sg::Backend::MetalMacos | sg::Backend::MetalIos | sg::Backend::MetalSimulator => "metal",
        sg::Backend::Gles3 => "webgl2",
        sg::Backend::Glcore => "glcore",
        sg::Backend::Wgpu => "webgpu",
        sg::Backend::D3d11 => "d3d11",
        sg::Backend::Vulkan => "vulkan",
        _ => "dummy",
    }
}

static SDTX_USERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Renderer {
    /// Requires `sg::isvalid()`.
    pub fn new() -> Result<Renderer, String> {
        if !sg::isvalid() {
            return Err("sokol_gfx is not set up (call gv_gfx::headless::setup or set up sokol_app first)".into());
        }
        let backend = sg::query_backend();
        let mk = |d: sg::ShaderDesc, name: &str| -> Result<sg::Shader, String> {
            let s = sg::make_shader(&d);
            if sg::query_shader_state(s) != sg::ResourceState::Valid {
                return Err(format!("shader '{name}' failed to compile for {backend:?} (see sokol log)"));
            }
            Ok(s)
        };
        let shd_lit = mk(shd::lit_shader_desc(backend), "lit")?;
        let shd_shadow = mk(shd::shadow_shader_desc(backend), "shadow")?;
        let shd_backdrop = mk(shd::backdrop_shader_desc(backend), "backdrop")?;
        let shd_sprite = mk(shd::sprite_shader_desc(backend), "sprite")?;
        let shd_lines = mk(shd::lines_shader_desc(backend), "lines")?;
        let shd_ui = mk(shd::ui_shader_desc(backend), "ui")?;
        let ui_smp = sg::make_sampler(&sg::SamplerDesc {
            min_filter: sg::Filter::Linear,
            mag_filter: sg::Filter::Linear,
            wrap_u: sg::Wrap::ClampToEdge,
            wrap_v: sg::Wrap::ClampToEdge,
            label: c"gv.ui.smp".as_ptr(),
            ..Default::default()
        });
        let ui_white = make_ui_tex(1, 1, &[255; 4], 0).ok_or("could not create the UI's white texture")?;
        let shadow_smp = sg::make_sampler(&sg::SamplerDesc {
            min_filter: sg::Filter::Linear,
            mag_filter: sg::Filter::Linear,
            wrap_u: sg::Wrap::ClampToEdge,
            wrap_v: sg::Wrap::ClampToEdge,
            compare: sg::CompareFunc::LessEqual,
            label: c"gv.shadow.smp".as_ptr(),
            ..Default::default()
        });
        if SDTX_USERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            let mut d = sdtx::Desc { context_pool_size: 16, ..Default::default() };
            d.fonts[0] = sdtx::font_kc854();
            d.context = sdtx::ContextDesc { char_buf_size: MAX_TEXT_CHARS, ..Default::default() };
            d.logger.func = Some(sokol::log::slog_func);
            sdtx::setup(&d);
        }
        let zero_to_one = !matches!(backend, sg::Backend::Glcore | sg::Backend::Gles3);
        Ok(Renderer {
            backend,
            zero_to_one,
            origin_top_left: sg::query_features().origin_top_left,
            shd_lit,
            shd_shadow,
            shd_backdrop,
            shd_sprite,
            shd_lines,
            shd_ui,
            pips: HashMap::new(),
            meshes: HashMap::new(),
            failed_meshes: HashMap::new(),
            inst: Stream::new(c"gv.instances"),
            sprites: Stream::new(c"gv.sprites"),
            lines: Stream::new(c"gv.lines"),
            ui_vtx: Stream::new(c"gv.ui.vertices"),
            ui_idx: Stream::index(c"gv.ui.indices"),
            ui_tex: HashMap::new(),
            ui_white,
            ui_smp,
            shadow: None,
            shadow_smp,
            text: HashMap::new(),
            frame_no: 0,
        })
    }

    pub fn backend_name(&self) -> &'static str {
        backend_name(self.backend)
    }

    pub fn mesh_stats(&self) -> (usize, usize) {
        (self.meshes.len(), self.meshes.values().map(|m| m.bytes).sum())
    }

    pub fn cache_stats(&self) -> CacheStats {
        let (meshes, mesh_bytes) = self.mesh_stats();
        CacheStats {
            meshes,
            mesh_bytes,
            failed: self.failed_meshes.len(),
            failed_transient: self.failed_meshes.values().filter(|f| f.transient).count(),
            stream_bytes: self.inst.cap + self.sprites.cap + self.lines.cap + self.ui_vtx.cap + self.ui_idx.cap,
        }
    }

    pub fn destroy(&mut self) {
        for (_, p) in self.pips.drain() {
            sg::destroy_pipeline(p);
        }
        for (_, m) in self.meshes.drain() {
            sg::destroy_buffer(m.vbuf);
            sg::destroy_buffer(m.ibuf);
        }
        for (_, c) in self.text.drain() {
            sdtx::destroy_context(c);
        }
        if SDTX_USERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            sdtx::shutdown();
        }
        self.inst.destroy();
        self.sprites.destroy();
        self.lines.destroy();
        self.ui_vtx.destroy();
        self.ui_idx.destroy();
        for (_, t) in self.ui_tex.drain() {
            sg::destroy_view(t.view);
            sg::destroy_image(t.img);
        }
        sg::destroy_view(self.ui_white.view);
        sg::destroy_image(self.ui_white.img);
        sg::destroy_sampler(self.ui_smp);
        if let Some(s) = self.shadow.take() {
            sg::destroy_view(s.att);
            sg::destroy_view(s.tex);
            sg::destroy_image(s.img);
        }
        sg::destroy_sampler(self.shadow_smp);
        for s in [self.shd_lit, self.shd_shadow, self.shd_backdrop, self.shd_sprite, self.shd_lines, self.shd_ui] {
            sg::destroy_shader(s);
        }
    }

    pub fn make_offscreen(&self, width: i32, height: i32, samples: i32) -> Result<Offscreen, String> {
        Offscreen::new(width, height, samples)
    }
    pub fn destroy_offscreen(&self, t: Offscreen) {
        t.destroy();
    }

    fn pipeline(&mut self, kind: PipKind, fmt: TargetFormat) -> sg::Pipeline {
        if let Some(p) = self.pips.get(&(kind, fmt)) {
            return *p;
        }
        let mut d = sg::PipelineDesc {
            index_type: sg::IndexType::Uint32,
            cull_mode: sg::CullMode::None,
            face_winding: sg::FaceWinding::Ccw,
            sample_count: fmt.samples,
            depth: sg::DepthState {
                pixel_format: fmt.depth,
                compare: sg::CompareFunc::LessEqual,
                write_enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        d.colors[0].pixel_format = fmt.color;
        let instanced = |d: &mut sg::PipelineDesc, attrs: &[(usize, i32)]| {
            d.layout.buffers[0].stride = VERTEX_STRIDE;
            d.layout.buffers[1].stride = INSTANCE_STRIDE as i32;
            d.layout.buffers[1].step_func = sg::VertexStep::PerInstance;
            for (i, (slot, off)) in attrs.iter().enumerate() {
                let _ = i;
                d.layout.attrs[*slot] = sg::VertexAttrState { buffer_index: 1, offset: *off, format: sg::VertexFormat::Float4 };
            }
        };
        match kind {
            PipKind::Opaque | PipKind::Blend => {
                d.shader = self.shd_lit;
                d.layout.attrs[shd::ATTR_LIT_POS] = sg::VertexAttrState { buffer_index: 0, offset: 0, format: sg::VertexFormat::Float3 };
                d.layout.attrs[shd::ATTR_LIT_NRM] = sg::VertexAttrState { buffer_index: 0, offset: 12, format: sg::VertexFormat::Float3 };
                instanced(
                    &mut d,
                    &[
                        (shd::ATTR_LIT_INST_M0, 0),
                        (shd::ATTR_LIT_INST_M1, 16),
                        (shd::ATTR_LIT_INST_M2, 32),
                        (shd::ATTR_LIT_INST_TINT, 48),
                        (shd::ATTR_LIT_INST_EXTRA, 64),
                    ],
                );
                d.label = c"gv.pip.lit".as_ptr();
                if kind == PipKind::Blend {
                    d.depth.write_enabled = false;
                    d.colors[0].blend = sg::BlendState {
                        enabled: true,
                        src_factor_rgb: sg::BlendFactor::One,
                        dst_factor_rgb: sg::BlendFactor::OneMinusSrcAlpha,
                        src_factor_alpha: sg::BlendFactor::One,
                        dst_factor_alpha: sg::BlendFactor::OneMinusSrcAlpha,
                        ..Default::default()
                    };
                    d.label = c"gv.pip.lit_blend".as_ptr();
                }
            }
            PipKind::Shadow => {
                d.shader = self.shd_shadow;
                d.layout.attrs[shd::ATTR_SHADOW_POS] = sg::VertexAttrState { buffer_index: 0, offset: 0, format: sg::VertexFormat::Float3 };
                instanced(&mut d, &[(shd::ATTR_SHADOW_INST_M0, 0), (shd::ATTR_SHADOW_INST_M1, 16), (shd::ATTR_SHADOW_INST_M2, 32)]);
                d.colors[0].pixel_format = sg::PixelFormat::None;
                d.depth.bias = 0.0;
                d.depth.bias_slope_scale = 1.5;
                d.label = c"gv.pip.shadow".as_ptr();
            }
            PipKind::Backdrop => {
                d.shader = self.shd_backdrop;
                d.index_type = sg::IndexType::None;
                d.label = c"gv.pip.backdrop".as_ptr();
            }
            PipKind::Sprites => {
                // no vertex buffer: the quad's corners come from the vertex index, and the one
                // buffer holds an instance per sprite
                d.shader = self.shd_sprite;
                d.index_type = sg::IndexType::None;
                d.layout.buffers[0].stride = SPRITE_STRIDE as i32;
                d.layout.buffers[0].step_func = sg::VertexStep::PerInstance;
                for (slot, off) in [(shd::ATTR_SPRITE_SP_A, 0), (shd::ATTR_SPRITE_SP_B, 16), (shd::ATTR_SPRITE_SP_C, 32)] {
                    d.layout.attrs[slot] = sg::VertexAttrState { buffer_index: 0, offset: off, format: sg::VertexFormat::Float4 };
                }
                // tested against the scene's depth, writing none; premultiplied output, so
                // alpha blended and additive (alpha 0) sprites are this one blend state
                d.depth.write_enabled = false;
                d.colors[0].blend = sg::BlendState {
                    enabled: true,
                    src_factor_rgb: sg::BlendFactor::One,
                    dst_factor_rgb: sg::BlendFactor::OneMinusSrcAlpha,
                    src_factor_alpha: sg::BlendFactor::One,
                    dst_factor_alpha: sg::BlendFactor::OneMinusSrcAlpha,
                    ..Default::default()
                };
                d.label = c"gv.pip.sprites".as_ptr();
            }
            PipKind::Lines => {
                d.shader = self.shd_lines;
                d.index_type = sg::IndexType::None;
                d.primitive_type = sg::PrimitiveType::Lines;
                d.layout.attrs[shd::ATTR_LINES_LPOS].format = sg::VertexFormat::Float3;
                d.layout.attrs[shd::ATTR_LINES_LCOLOR].format = sg::VertexFormat::Float4;
                d.depth.write_enabled = false;
                d.colors[0].blend = sg::BlendState {
                    enabled: true,
                    src_factor_rgb: sg::BlendFactor::SrcAlpha,
                    dst_factor_rgb: sg::BlendFactor::OneMinusSrcAlpha,
                    ..Default::default()
                };
                d.label = c"gv.pip.lines".as_ptr();
            }
            PipKind::Ui => {
                d.shader = self.shd_ui;
                d.layout.buffers[0].stride = std::mem::size_of::<gv_ui::UiVertex>() as i32;
                d.layout.attrs[shd::ATTR_UI_UPOS] = sg::VertexAttrState { buffer_index: 0, offset: 0, format: sg::VertexFormat::Float2 };
                d.layout.attrs[shd::ATTR_UI_UUV] = sg::VertexAttrState { buffer_index: 0, offset: 8, format: sg::VertexFormat::Float2 };
                d.layout.attrs[shd::ATTR_UI_UCOLOR] =
                    sg::VertexAttrState { buffer_index: 0, offset: 16, format: sg::VertexFormat::Ubyte4n };
                d.depth.compare = sg::CompareFunc::Always;
                d.depth.write_enabled = false;
                d.colors[0].blend = sg::BlendState {
                    enabled: true,
                    src_factor_rgb: sg::BlendFactor::SrcAlpha,
                    dst_factor_rgb: sg::BlendFactor::OneMinusSrcAlpha,
                    src_factor_alpha: sg::BlendFactor::One,
                    dst_factor_alpha: sg::BlendFactor::OneMinusSrcAlpha,
                    ..Default::default()
                };
                d.label = c"gv.pip.ui".as_ptr();
            }
        }
        let p = sg::make_pipeline(&d);
        if sg::query_pipeline_state(p) != sg::ResourceState::Valid {
            log::error!("gv_gfx: pipeline {kind:?} for {fmt:?} failed (see sokol log)");
        }
        self.pips.insert((kind, fmt), p);
        p
    }

    /// Upload (or reuse) the GPU buffers of every mesh in the frame; None for unusable meshes.
    fn upload_meshes(&mut self, frame: &RenderFrame) -> Vec<Option<(sg::Buffer, sg::Buffer)>> {
        let now = self.frame_no;
        // mark everything this frame draws first, so freeing idle meshes never drops one of them
        for m in &frame.meshes {
            if let Some(g) = self.meshes.get_mut(&(m.id, m.generation)) {
                g.last_used = now;
            }
        }
        let mut out = Vec::with_capacity(frame.meshes.len());
        for m in &frame.meshes {
            let key = (m.id, m.generation);
            if let Some(g) = self.meshes.get(&key) {
                out.push(Some((g.vbuf, g.ibuf)));
                continue;
            }
            if let Some(f) = self.failed_meshes.get(&key) {
                if !f.transient || now.saturating_sub(f.frame) < FAILED_RETRY_FRAMES {
                    out.push(None);
                    continue;
                }
                self.failed_meshes.remove(&key);
            }
            let data = &m.data;
            if data.vertices.is_empty() || data.indices.is_empty() {
                self.failed_meshes.insert(key, FailedMesh { frame: now, transient: false });
                out.push(None);
                continue;
            }
            let mut bufs = make_mesh_buffers(data);
            if bufs.is_none() && self.evict_idle(now) > 0 {
                // the pool (or GPU memory) was full of meshes nobody draws now: retry once
                bufs = make_mesh_buffers(data);
            }
            let Some((vbuf, ibuf)) = bufs else {
                log::error!("gv_gfx: GPU buffer allocation failed for {} (buffer pool exhausted?); retrying later", m.path);
                self.failed_meshes.insert(key, FailedMesh { frame: now, transient: true });
                out.push(None);
                continue;
            };
            let bytes = std::mem::size_of_val(data.vertices.as_slice()) + std::mem::size_of_val(data.indices.as_slice());
            self.meshes.insert(key, GpuMesh { vbuf, ibuf, bytes, last_used: now });
            out.push(Some((vbuf, ibuf)));
        }
        out
    }

    /// Destroy every GPU mesh not used in frame `now`; returns how many.
    fn evict_idle(&mut self, now: u64) -> usize {
        let idle: Vec<_> = self.meshes.iter().filter(|(_, m)| m.last_used < now).map(|(k, _)| *k).collect();
        for k in &idle {
            if let Some(m) = self.meshes.remove(k) {
                sg::destroy_buffer(m.vbuf);
                sg::destroy_buffer(m.ibuf);
            }
        }
        idle.len()
    }

    fn evict_meshes(&mut self) {
        let now = self.frame_no;
        let stale: Vec<_> =
            self.meshes.iter().filter(|(_, m)| now.saturating_sub(m.last_used) > MESH_EVICT_FRAMES).map(|(k, _)| *k).collect();
        for k in &stale {
            if let Some(m) = self.meshes.remove(k) {
                sg::destroy_buffer(m.vbuf);
                sg::destroy_buffer(m.ibuf);
            }
        }
        if !stale.is_empty() {
            // buffers were freed: meshes that failed for lack of them may fit now
            self.failed_meshes.retain(|_, f| !f.transient);
        }
        if self.failed_meshes.len() > 1024 {
            self.failed_meshes.clear();
        }
    }

    fn ensure_shadow_map(&mut self, size: i32) -> &ShadowMap {
        if self.shadow.as_ref().is_none_or(|s| s.size != size) {
            if let Some(s) = self.shadow.take() {
                sg::destroy_view(s.att);
                sg::destroy_view(s.tex);
                sg::destroy_image(s.img);
            }
            let img = sg::make_image(&sg::ImageDesc {
                usage: sg::ImageUsage { depth_stencil_attachment: true, ..Default::default() },
                width: size,
                height: size,
                pixel_format: sg::PixelFormat::Depth,
                sample_count: 1,
                label: c"gv.shadow.map".as_ptr(),
                ..Default::default()
            });
            let att = sg::make_view(&sg::ViewDesc {
                depth_stencil_attachment: sg::ImageViewDesc { image: img, ..Default::default() },
                ..Default::default()
            });
            let tex =
                sg::make_view(&sg::ViewDesc { texture: sg::TextureViewDesc { image: img, ..Default::default() }, ..Default::default() });
            self.shadow = Some(ShadowMap { size, img, att, tex });
        }
        self.shadow.as_ref().unwrap()
    }

    fn text_context(&mut self, fmt: TargetFormat) -> sdtx::Context {
        *self.text.entry(fmt).or_insert_with(|| {
            sdtx::make_context(&sdtx::ContextDesc {
                char_buf_size: MAX_TEXT_CHARS,
                color_format: fmt.color,
                depth_format: fmt.depth,
                sample_count: fmt.samples,
                ..Default::default()
            })
        })
    }

    /// Bring the UI textures in line with `ui`'s list: new and changed ones are uploaded,
    /// ones no longer listed are freed.
    fn sync_ui_textures(&mut self, ui: &UiDraw) {
        self.ui_tex.retain(|id, t| {
            let keep = ui.textures.iter().any(|u| u.id == *id && u.version == t.version);
            if !keep {
                sg::destroy_view(t.view);
                sg::destroy_image(t.img);
            }
            keep
        });
        for u in &ui.textures {
            if self.ui_tex.contains_key(&u.id) {
                continue;
            }
            if u.rgba.len() != u.width as usize * u.height as usize * 4 {
                log::error!("gv_gfx: UI texture {} is {}x{} but has {} bytes", u.id, u.width, u.height, u.rgba.len());
                continue;
            }
            match make_ui_tex(u.width as i32, u.height as i32, &u.rgba, u.version) {
                Some(t) => {
                    self.ui_tex.insert(u.id, t);
                }
                None => log::error!("gv_gfx: could not create UI texture {} ({}x{})", u.id, u.width, u.height),
            }
        }
    }

    /// Draw the UI over everything (inside the main pass).
    fn draw_ui(&mut self, ui: &UiDraw, bufs: (sg::Buffer, sg::Buffer), fmt: TargetFormat, width: i32, height: i32, stats: &mut DrawStats) {
        let (xform, k) = ui_fit(ui, width, height);
        let pip = self.pipeline(PipKind::Ui, fmt);
        sg::apply_pipeline(pip);
        sg::apply_uniforms(shd::UB_VS_UI_PARAMS, &sg::value_as_range(&shd::VsUiParams { ui_xform: xform }));
        let mut bound = None;
        for c in &ui.cmds {
            let x0 = (c.clip[0] * k).floor().clamp(0.0, width as f32) as i32;
            let y0 = (c.clip[1] * k).floor().clamp(0.0, height as f32) as i32;
            let x1 = (c.clip[2] * k).ceil().clamp(0.0, width as f32) as i32;
            let y1 = (c.clip[3] * k).ceil().clamp(0.0, height as f32) as i32;
            if x1 <= x0 || y1 <= y0 || c.index_count == 0 {
                continue;
            }
            sg::apply_scissor_rect(x0, y0, x1 - x0, y1 - y0, true);
            if bound != Some(c.texture) {
                let view = self.ui_tex.get(&c.texture).map_or(self.ui_white.view, |t| t.view);
                let mut bind = sg::Bindings::new();
                bind.vertex_buffers[0] = bufs.0;
                bind.index_buffer = bufs.1;
                bind.views[shd::VIEW_UI_TEX] = view;
                bind.samplers[shd::SMP_UI_SMP] = self.ui_smp;
                sg::apply_bindings(&bind);
                bound = Some(c.texture);
            }
            sg::draw(c.first_index as usize, c.index_count as usize, 1);
            stats.draw_calls += 1;
            stats.ui_draw_calls += 1;
            stats.triangles += (c.index_count / 3) as u64;
        }
        sg::apply_scissor_rect(0, 0, width, height, true);
    }

    /// Render `frame` (and the UI over it) into `target` and commit. `overlay`: stats text
    /// lines (top-left).
    pub fn draw(&mut self, frame: &RenderFrame, ui: Option<&UiDraw>, target: Target, overlay: &[String]) -> DrawStats {
        self.frame_no += 1;
        let (width, height, fmt) = match &target {
            Target::Swapchain(sc) => {
                let env = sg::query_desc().environment.defaults;
                let pick = |f: sg::PixelFormat, d: sg::PixelFormat| if f == sg::PixelFormat::Default { d } else { f };
                let samples = if sc.sample_count > 0 { sc.sample_count } else { env.sample_count.max(1) };
                (
                    sc.width,
                    sc.height,
                    TargetFormat {
                        color: pick(sc.color_format, env.color_format),
                        depth: pick(sc.depth_format, env.depth_format),
                        samples,
                    },
                )
            }
            Target::Offscreen(o) => (o.width, o.height, o.format()),
        };
        let (width, height) = (width.max(1), height.max(1));
        let aspect = width as f32 / height as f32;
        let mut stats = DrawStats { width, height, ..Default::default() };
        let s = &frame.settings;

        let meshes = self.upload_meshes(frame);
        let mut inst = Vec::with_capacity(frame.instances.len() * INSTANCE_FLOATS);
        for i in &frame.instances {
            inst.extend_from_slice(&i.gpu());
        }
        let inst_buf = self.inst.write(&inst);
        // the sprites are in their GPU layout already; without any, this allocates nothing
        let sprite_buf = self.sprites.write(&frame.sprites);
        let mut line_data: Vec<f32> = Vec::with_capacity(frame.lines.len() * 2 * LINE_FLOATS);
        for l in &frame.lines {
            for p in [l.a, l.b] {
                line_data.extend_from_slice(&[p[0], p[1], p[2], l.color[0], l.color[1], l.color[2], l.color[3]]);
            }
        }
        let line_buf = self.lines.write(&line_data);
        // the UI's buffers and textures are written before any pass begins, like the others
        let ui = ui.filter(|u| !u.cmds.is_empty() && !u.indices.is_empty());
        if let Some(u) = ui {
            self.sync_ui_textures(u);
        }
        let ui_bufs = match (self.ui_vtx.write(ui.map_or(&[][..], |u| &u.vertices)), self.ui_idx.write(ui.map_or(&[][..], |u| &u.indices)))
        {
            (Some(v), Some(i)) => Some((v, i)),
            _ => None,
        };

        // ---- shadow pass
        let key = frame.lights.key;
        let shadow_size = (s.shadow_map_size as i32).clamp(256, 4096);
        let setup = match key {
            Some(k) if s.shadows && k.shadows && inst_buf.is_some() => self.shadow_fit(frame, k.dir, aspect, shadow_size),
            _ => None,
        };
        let shadow_size = if setup.is_some() { shadow_size } else { self.shadow.as_ref().map_or(16, |m| m.size) };
        let (shadow_att, shadow_tex) = {
            let m = self.ensure_shadow_map(shadow_size);
            (m.att, m.tex)
        };
        let shadow_fmt = TargetFormat { color: sg::PixelFormat::None, depth: sg::PixelFormat::Depth, samples: 1 };
        if let (Some(sh), Some(ib)) = (&setup, inst_buf) {
            let pip = self.pipeline(PipKind::Shadow, shadow_fmt);
            let mut pass = sg::Pass::new();
            pass.action.depth =
                sg::DepthAttachmentAction { load_action: sg::LoadAction::Clear, store_action: sg::StoreAction::Store, clear_value: 1.0 };
            pass.attachments.depth_stencil = shadow_att;
            pass.label = c"gv.pass.shadow".as_ptr();
            sg::begin_pass(&pass);
            sg::apply_pipeline(pip);
            let vs =
                shd::VsFrame { view_proj: sh.light_vp.to_cols_array(), shadow_mat: [0.0; 16], vs_misc: [0.0; 4], backdrop_rect: [0.0; 4] };
            sg::apply_uniforms(shd::UB_VS_FRAME, &sg::value_as_range(&vs));
            for b in frame.batches.iter().filter(|b| !b.transparent) {
                let Some(Some((vb, ibuf))) = meshes.get(b.mesh as usize) else { continue };
                let mut bind = sg::Bindings::new();
                bind.vertex_buffers[0] = *vb;
                bind.vertex_buffers[1] = ib;
                bind.vertex_buffer_offsets[1] = (b.first_instance as usize * INSTANCE_STRIDE) as i32;
                bind.index_buffer = *ibuf;
                sg::apply_bindings(&bind);
                sg::draw(b.first_index as usize, b.index_count as usize, b.instance_count as usize);
                stats.draw_calls += 1;
            }
            sg::end_pass();
            stats.shadow = true;
        }

        // ---- main pass
        let cam = &frame.camera;
        let view_proj = cam.view_proj(aspect, self.zero_to_one);
        let bz = s.backdrop_z;
        let rect = backdrop_rect(cam, aspect, bz);
        let (shadow_mat, normal_offset) = setup.as_ref().map_or((Mat4::IDENTITY, 0.0), |sh| (sh.shadow_mat, sh.texel_world * 1.5));
        let vs = shd::VsFrame {
            view_proj: view_proj.to_cols_array(),
            shadow_mat: shadow_mat.to_cols_array(),
            vs_misc: [normal_offset, bz, 0.0, 0.0],
            backdrop_rect: rect,
        };
        let fs = fs_frame(frame, setup.is_some(), shadow_size, width, height);

        let mut pass = sg::Pass::new();
        let cc = s.clear_color;
        pass.action.colors[0] = sg::ColorAttachmentAction {
            load_action: sg::LoadAction::Clear,
            store_action: sg::StoreAction::Store,
            clear_value: sg::Color { r: cc[0], g: cc[1], b: cc[2], a: 1.0 },
        };
        pass.action.depth =
            sg::DepthAttachmentAction { load_action: sg::LoadAction::Clear, store_action: sg::StoreAction::Dontcare, clear_value: 1.0 };
        match &target {
            Target::Swapchain(sc) => pass.swapchain = *sc,
            Target::Offscreen(o) => {
                pass.attachments.colors[0] = o.color_att;
                if let Some((_, v)) = &o.resolve {
                    pass.attachments.resolves[0] = *v;
                    pass.action.colors[0].store_action = sg::StoreAction::Dontcare;
                }
                pass.attachments.depth_stencil = o.depth_att;
            }
        }
        pass.label = c"gv.pass.main".as_ptr();
        sg::begin_pass(&pass);

        let mut shadow_bind = sg::Bindings::new();
        shadow_bind.views[shd::VIEW_SHADOW_MAP] = shadow_tex;
        shadow_bind.samplers[shd::SMP_SHADOW_SMP] = self.shadow_smp;

        // opaque, then translucent (sorted back to front by extraction)
        if let Some(ib) = inst_buf {
            for transparent in [false, true] {
                let kind = if transparent { PipKind::Blend } else { PipKind::Opaque };
                let mut applied = false;
                for b in frame.batches.iter().filter(|b| b.transparent == transparent) {
                    let Some(Some((vb, ibuf))) = meshes.get(b.mesh as usize) else { continue };
                    if !applied {
                        let pip = self.pipeline(kind, fmt);
                        sg::apply_pipeline(pip);
                        sg::apply_uniforms(shd::UB_VS_FRAME, &sg::value_as_range(&vs));
                        sg::apply_uniforms(shd::UB_FS_FRAME, &sg::value_as_range(&fs));
                        applied = true;
                    }
                    let m = frame.material(b.material).to_gpu();
                    let mat = shd::FsMaterial { m_base: m[0], m_color2: m[1], m_surf: m[2], m_flags: m[3] };
                    sg::apply_uniforms(shd::UB_FS_MATERIAL, &sg::value_as_range(&mat));
                    let mut bind = shadow_bind;
                    bind.vertex_buffers[0] = *vb;
                    bind.vertex_buffers[1] = ib;
                    bind.vertex_buffer_offsets[1] = (b.first_instance as usize * INSTANCE_STRIDE) as i32;
                    bind.index_buffer = *ibuf;
                    sg::apply_bindings(&bind);
                    sg::draw(b.first_index as usize, b.index_count as usize, b.instance_count as usize);
                    stats.draw_calls += 1;
                    stats.triangles += (b.index_count / 3) as u64 * b.instance_count as u64;
                }
                // the backdrop goes after the opaque parts (early-z) and before translucent ones
                if !transparent && s.backdrop {
                    let pip = self.pipeline(PipKind::Backdrop, fmt);
                    sg::apply_pipeline(pip);
                    sg::apply_uniforms(shd::UB_VS_FRAME, &sg::value_as_range(&vs));
                    sg::apply_uniforms(shd::UB_FS_FRAME, &sg::value_as_range(&fs));
                    sg::apply_uniforms(shd::UB_FS_BACKDROP_PARAMS, &sg::value_as_range(&backdrop_params(frame)));
                    sg::apply_bindings(&shadow_bind);
                    sg::draw(0, 6, 1);
                    stats.draw_calls += 1;
                }
            }
        } else if s.backdrop {
            let pip = self.pipeline(PipKind::Backdrop, fmt);
            sg::apply_pipeline(pip);
            sg::apply_uniforms(shd::UB_VS_FRAME, &sg::value_as_range(&vs));
            sg::apply_uniforms(shd::UB_FS_FRAME, &sg::value_as_range(&fs));
            sg::apply_uniforms(shd::UB_FS_BACKDROP_PARAMS, &sg::value_as_range(&backdrop_params(frame)));
            sg::apply_bindings(&shadow_bind);
            sg::draw(0, 6, 1);
            stats.draw_calls += 1;
        }

        // unlit sprites: after everything lit (the translucent parts too), before the debug
        // lines; one instanced draw of the whole sorted list
        if let Some(sb) = sprite_buf {
            let pip = self.pipeline(PipKind::Sprites, fmt);
            sg::apply_pipeline(pip);
            sg::apply_uniforms(shd::UB_VS_FRAME, &sg::value_as_range(&vs));
            sg::apply_uniforms(shd::UB_FS_FRAME, &sg::value_as_range(&fs));
            sg::apply_uniforms(shd::UB_VS_SPRITE_PARAMS, &sg::value_as_range(&sprite_params(cam, aspect, height, self.zero_to_one)));
            let mut bind = sg::Bindings::new();
            bind.vertex_buffers[0] = sb;
            sg::apply_bindings(&bind);
            sg::draw(0, 6, frame.sprites.len());
            stats.draw_calls += 1;
            stats.triangles += 2 * frame.sprites.len() as u64;
            stats.sprites = frame.sprites.len() as u32;
        }

        if let Some(lb) = line_buf {
            let pip = self.pipeline(PipKind::Lines, fmt);
            sg::apply_pipeline(pip);
            sg::apply_uniforms(shd::UB_VS_FRAME, &sg::value_as_range(&vs));
            let mut bind = sg::Bindings::new();
            bind.vertex_buffers[0] = lb;
            sg::apply_bindings(&bind);
            sg::draw(0, line_data.len() / LINE_FLOATS, 1);
            stats.draw_calls += 1;
        }

        if !overlay.is_empty() || !frame.texts.is_empty() {
            let ctx = self.text_context(fmt);
            sdtx::set_context(ctx);
            let scale = ((height as f32 / 600.0).round()).max(1.0);
            sdtx::canvas(width as f32 / scale, height as f32 / scale);
            sdtx::origin(0.0, 0.0);
            // every string gets a 1px dark drop shadow so it stays legible on bright parts
            let put = |x: f32, y: f32, text: &str, c: [f32; 4]| {
                let text = sanitize(text);
                let px = 1.0 / 8.0;
                sdtx::color4f(0.0, 0.0, 0.0, 0.85 * c[3]);
                sdtx::pos(x + px, y + px);
                sdtx::puts(&text);
                sdtx::color4f(c[0], c[1], c[2], c[3]);
                sdtx::pos(x, y);
                sdtx::puts(&text);
            };
            for t in &frame.texts {
                if let Some((px, depth)) = cam.project(Vec3::from(t.pos), width as f32, height as f32)
                    && depth > 0.0
                    && px.x.abs() < 1e5
                    && px.y.abs() < 1e5
                {
                    put(px.x / scale / 8.0, px.y / scale / 8.0 - 0.5, &t.text, t.color);
                }
            }
            for (i, l) in overlay.iter().enumerate() {
                let c = if i == 0 { [1.0, 0.86, 0.35, 1.0] } else { [0.92, 0.92, 0.92, 1.0] };
                put(0.5, 0.5 + i as f32 * 1.25, l, c);
            }
            sdtx::context_draw(ctx);
            stats.draw_calls += 1;
        }
        if let (Some(u), Some(bufs)) = (ui, ui_bufs) {
            self.draw_ui(u, bufs, fmt, width, height, &mut stats);
        }
        sg::end_pass();
        sg::commit();
        self.evict_meshes();
        stats
    }

    /// Fit the key light's orthographic shadow frustum to what can cast or receive visible
    /// shadows: the visible footprint of the camera (at the backdrop and at the front of the
    /// scene) intersected with the region parts and their shadows can reach.
    fn shadow_fit(&self, frame: &RenderFrame, dir: Vec3, aspect: f32, size: i32) -> Option<ShadowSetup> {
        let bounds = frame.bounds?;
        let s = &frame.settings;
        let dir = dir.try_normalize()?;
        let floor_z = if s.backdrop { s.backdrop_z.min(bounds.min.z) } else { bounds.min.z };
        // where caster shadows can land
        let mut reach = bounds;
        if dir.z < -0.05 {
            for c in bounds.corners() {
                let t = (floor_z - c.z) / dir.z;
                if t > 0.0 {
                    reach.grow(c + dir * t);
                }
            }
        }
        // what the camera sees (union of the footprints at the back and front planes)
        let cam = &frame.camera;
        let mut region = reach;
        let mut seen = Aabb::empty();
        for z in [floor_z, bounds.max.z] {
            if let Some((lo, hi)) = footprint(cam, aspect, z) {
                seen.grow(lo.extend(z));
                seen.grow(hi.extend(z));
            }
        }
        if !seen.is_empty() {
            let pad = (seen.max - seen.min).truncate().max_element() * 0.05;
            region.min.x = region.min.x.max(seen.min.x - pad);
            region.min.y = region.min.y.max(seen.min.y - pad);
            region.max.x = region.max.x.min(seen.max.x + pad);
            region.max.y = region.max.y.min(seen.max.y + pad);
            if region.min.x >= region.max.x || region.min.y >= region.max.y {
                return None;
            }
        }
        region.min.z = floor_z - 0.01;
        region.max.z = bounds.max.z + 0.01;
        let center = region.center();
        let radius = (region.max - region.min).length().max(0.1);
        let up = if dir.y.abs() > 0.95 { Vec3::Z } else { Vec3::Y };
        let view = glam::camera::rh::view::look_at_mat4(center - dir * radius * 2.0, center, up);
        let mut lmin = Vec3::splat(f32::INFINITY);
        let mut lmax = Vec3::splat(f32::NEG_INFINITY);
        for c in region.corners() {
            let p = view.transform_point3(c);
            lmin = lmin.min(p);
            lmax = lmax.max(p);
        }
        // anything between the light and the region can cast into it
        for c in bounds.corners() {
            let p = view.transform_point3(c);
            lmax.z = lmax.z.max(p.z);
        }
        // snap to texels to keep shadows stable while the camera moves
        let ext = (lmax - lmin).truncate().max(Vec2::splat(1e-3));
        let texel = ext / size as f32;
        let lo = (lmin.truncate() / texel).floor() * texel;
        let hi = lo + ext + texel;
        let (near, far) = (-lmax.z - 0.05, -lmin.z + 0.05);
        let p = if self.zero_to_one {
            proj::directx::orthographic(lo.x, hi.x, lo.y, hi.y, near, far)
        } else {
            proj::opengl::orthographic(lo.x, hi.x, lo.y, hi.y, near, far)
        };
        let light_vp = p * view;
        let bias = match (self.origin_top_left, self.zero_to_one) {
            (true, true) => {
                Mat4::from_cols(Vec4::new(0.5, 0.0, 0.0, 0.0), Vec4::new(0.0, -0.5, 0.0, 0.0), Vec4::Z, Vec4::new(0.5, 0.5, 0.0, 1.0))
            }
            (false, false) => Mat4::from_cols(
                Vec4::new(0.5, 0.0, 0.0, 0.0),
                Vec4::new(0.0, 0.5, 0.0, 0.0),
                Vec4::new(0.0, 0.0, 0.5, 0.0),
                Vec4::new(0.5, 0.5, 0.5, 1.0),
            ),
            (false, true) => {
                Mat4::from_cols(Vec4::new(0.5, 0.0, 0.0, 0.0), Vec4::new(0.0, 0.5, 0.0, 0.0), Vec4::Z, Vec4::new(0.5, 0.5, 0.0, 1.0))
            }
            (true, false) => Mat4::from_cols(
                Vec4::new(0.5, 0.0, 0.0, 0.0),
                Vec4::new(0.0, -0.5, 0.0, 0.0),
                Vec4::new(0.0, 0.0, 0.5, 0.0),
                Vec4::new(0.5, 0.5, 0.5, 1.0),
            ),
        };
        Some(ShadowSetup { light_vp, shadow_mat: bias * light_vp, texel_world: texel.max_element() })
    }
}

/// sokol_debugtext draws 7-bit ASCII; replace the rest.
fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii() && (c == '\n' || !c.is_ascii_control()) { c } else { '?' }).collect()
}

/// Camera's visible rectangle on the plane z (None if the view does not hit it).
fn footprint(cam: &CameraFrame, aspect: f32, z: f32) -> Option<(Vec2, Vec2)> {
    let mut lo = Vec2::splat(f32::INFINITY);
    let mut hi = Vec2::splat(f32::NEG_INFINITY);
    for ndc in [Vec2::new(-1.0, -1.0), Vec2::new(1.0, -1.0), Vec2::new(-1.0, 1.0), Vec2::new(1.0, 1.0)] {
        let (o, d) = cam.ray(ndc, aspect);
        if d.z.abs() < 1e-5 {
            return None;
        }
        let t = (z - o.z) / d.z;
        if t < 0.0 || !t.is_finite() {
            return None;
        }
        let p = (o + d * t).truncate();
        lo = lo.min(p);
        hi = hi.max(p);
    }
    Some((lo, hi))
}

fn backdrop_rect(cam: &CameraFrame, aspect: f32, z: f32) -> [f32; 4] {
    match footprint(cam, aspect, z) {
        Some((lo, hi)) => {
            let pad = (hi - lo).max_element() * 0.1 + 0.1;
            let (lo, hi) = (lo - pad, hi + pad);
            let c = Vec2::splat(5000.0);
            let (lo, hi) = (lo.clamp(-c, c), hi.clamp(-c, c));
            [lo.x, lo.y, hi.x, hi.y]
        }
        None => {
            let t = cam.target.truncate();
            let r = (cam.eye - cam.target).length().max(1.0) * 50.0;
            [t.x - r, t.y - r, t.x + r, t.y + r]
        }
    }
}

/// What the sprite vertex shader needs of the camera: its right and up in the world (the
/// quad of a sprite without an axis), the eye (the quad of one with an axis turns about the
/// axis to face it) and the pixels per metre at clip w = 1 (nothing is drawn under a pixel).
fn sprite_params(cam: &CameraFrame, aspect: f32, height: i32, zero_to_one: bool) -> shd::VsSpriteParams {
    let view = cam.view();
    let (right, up) = (view.row(0), view.row(1));
    // the eye as the view matrix sees it (`CameraFrame::view` moves an eye that sits on its target)
    let eye = view.inverse().w_axis;
    let perspective = matches!(cam.projection, gv_render::Projection::Perspective { .. });
    let px_per_m = cam.proj(aspect, zero_to_one).y_axis.y.abs() * 0.5 * height.max(1) as f32;
    shd::VsSpriteParams {
        sp_right: [right.x, right.y, right.z, px_per_m.max(1e-12)],
        sp_up: [up.x, up.y, up.z, 0.0],
        sp_eye: [eye.x, eye.y, eye.z, if perspective { 1.0 } else { 0.0 }],
    }
}

fn lin3(c: [f32; 3]) -> Vec3 {
    Vec3::from(srgb3_to_linear(c))
}

fn backdrop_params(frame: &RenderFrame) -> shd::FsBackdropParams {
    let s = &frame.settings;
    let c = lin3(s.backdrop_color);
    shd::FsBackdropParams { bd_color: [c.x, c.y, c.z, if s.grid { 1.0 } else { 0.0 }], bd_grid: [s.grid_spacing.max(1e-3), 10.0, 0.0, 0.0] }
}

fn fs_frame(frame: &RenderFrame, shadows: bool, shadow_size: i32, width: i32, height: i32) -> shd::FsFrame {
    let s = &frame.settings;
    let l = &frame.lights;
    let off = (Vec3::new(0.0, -1.0, 0.0), Vec3::ZERO);
    let (kd, kc) = l.key.map_or(off, |k| (k.dir, k.color));
    let (fd, fc) = l.fill.map_or(off, |k| (k.dir, k.color));
    let sky = lin3(s.sky_color) * s.ambient;
    let ground = lin3(s.ground_color) * s.ambient;
    let mut point_pos = [[0.0; 4]; 4];
    let mut point_color = [[0.0; 4]; 4];
    let n = l.points.len().min(MAX_POINT_LIGHTS);
    for (i, p) in l.points.iter().take(n).enumerate() {
        point_pos[i] = [p.pos.x, p.pos.y, p.pos.z, p.range.max(0.01)];
        point_color[i] = [p.color.x, p.color.y, p.color.z, 0.0];
    }
    let e = frame.camera.eye;
    shd::FsFrame {
        eye_pos: [e.x, e.y, e.z, 0.0],
        key_dir: [kd.x, kd.y, kd.z, if shadows { 1.0 } else { 0.0 }],
        key_color: [kc.x, kc.y, kc.z, 1.0 / shadow_size.max(1) as f32],
        fill_dir: [fd.x, fd.y, fd.z, 0.0],
        fill_color: [fc.x, fc.y, fc.z, 0.0],
        sky_color: [sky.x, sky.y, sky.z, s.exposure.max(0.0)],
        ground_color: [ground.x, ground.y, ground.z, s.shadow_softness.clamp(0.0, 8.0)],
        misc: [n as f32, s.vignette.clamp(0.0, 1.0), 1.0 / width.max(1) as f32, 1.0 / height.max(1) as f32],
        point_pos,
        point_color,
    }
}

/// An immutable RGBA8 texture for the UI.
fn make_ui_tex(width: i32, height: i32, rgba: &[u8], version: u64) -> Option<UiTex> {
    let img = sg::make_image(&sg::ImageDesc {
        width,
        height,
        pixel_format: sg::PixelFormat::Rgba8,
        data: sg::slice_as_range(rgba),
        label: c"gv.ui.texture".as_ptr(),
        ..Default::default()
    });
    if sg::query_image_state(img) != sg::ResourceState::Valid {
        sg::destroy_image(img);
        return None;
    }
    let view = sg::make_view(&sg::ViewDesc { texture: sg::TextureViewDesc { image: img, ..Default::default() }, ..Default::default() });
    Some(UiTex { img, view, version })
}
