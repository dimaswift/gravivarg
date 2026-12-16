//! The Dear ImGui backend: walks this frame's views through the C shim (`cpp/gv_imgui.cpp`),
//! reports what the user did, and turns ImGui's draw data into a [`UiDraw`].
//!
//! Everything a panel says is data from agents and mods, so every number is made finite and
//! clamped here, every begin has its end, and labels cannot change a widget's identity: each
//! view is wrapped in `PushID(view.id)` and its widget is named `"<label>###w"`, so a label
//! that changes while the widget is in use (a slider showing its value) keeps the widget.
//! ImGui asserts are counted, not fatal; a frame that trips one reports it as a problem (the
//! tests require none).
pub mod ffi;

use crate::{
    backend::{Backend, FrameIn, FrameOut, UiEvent},
    draw::{UiCmd, UiDraw, UiTexture, UiVertex},
    expr::{number, text, truthy},
    input::{Capture, Host, MouseButton, UiInput},
    theme::{Base, Names, Rgba, Theme, shade, text_on},
    view::View,
};
use ffi::*;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_int, c_uint},
    sync::Arc,
};

const _: () = assert!(std::mem::size_of::<UiVertex>() == 20);
/// Points: anything larger is a mistake, not a layout.
const MAX_COORD: f32 = 16_384.0;

/// The ImGui version compiled in.
pub fn version() -> String {
    // SAFETY: a static NUL-terminated string.
    unsafe { CStr::from_ptr(gvui_version()).to_string_lossy().into_owned() }
}

/// The style colour and variable names a theme may set. Needs no context.
pub fn names() -> Names {
    // SAFETY: the shim returns static NUL-terminated strings for indices below the counts.
    unsafe {
        let colors = (0..gvui_color_count()).map(|i| CStr::from_ptr(gvui_color_name(i)).to_string_lossy().into_owned()).collect();
        let vars = (0..gvui_style_var_count())
            .map(|i| (CStr::from_ptr(gvui_style_var_name(i)).to_string_lossy().into_owned(), gvui_style_var_size(i).max(1) as usize))
            .collect();
        Names { colors, vars }
    }
}

fn cs(s: &str) -> CString {
    match CString::new(s) {
        Ok(c) => c,
        Err(_) => CString::new(s.replace('\0', "")).unwrap_or_default(),
    }
}

/// Text shown as a label: `##` would hide the rest of it and `###` would change the widget's
/// identity, so runs of `#` are kept to one.
fn label(s: &str) -> String {
    let mut s = s.replace('\0', "");
    while s.contains("##") {
        s = s.replace("##", "#");
    }
    s
}

fn widget(text: &str) -> CString {
    cs(&format!("{}###w", label(text)))
}

fn fin(v: f32, lo: f32, hi: f32, default: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { default }
}

/// A text field's buffer, kept while it is on screen.
struct TextField {
    buf: Vec<u8>,
    shown: String,
    active: bool,
    seen: u64,
}

pub struct ImguiBackend {
    ctx: *mut GvUi,
    colors: Vec<String>,
    vars: Vec<String>,
    theme_version: Option<u64>,
    textures: BTreeMap<u64, UiTexture>,
    tex_version: u64,
    texts: BTreeMap<String, TextField>,
    /// Last value of an edge-triggered property (`focus`, `select`) per view id.
    edges: BTreeMap<String, (bool, u64)>,
    frame: u64,
}

impl ImguiBackend {
    pub fn new() -> Result<ImguiBackend, String> {
        // SAFETY: plain calls into the shim; a null context is handled.
        unsafe {
            if gvui_vertex_size() != 20 || gvui_index_size() != 2 {
                return Err(format!(
                    "ImGui was built with {}-byte vertices and {}-byte indices; gv_ui reads 20 and 2",
                    gvui_vertex_size(),
                    gvui_index_size()
                ));
            }
            // ImGui's font decompressor keeps its state in process-wide statics.
            static CREATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let lock = CREATE.lock().unwrap_or_else(|e| e.into_inner());
            let ctx = gvui_create();
            drop(lock);
            if ctx.is_null() {
                return Err("could not create an ImGui context (out of memory)".into());
            }
            let n = names();
            Ok(ImguiBackend {
                ctx,
                colors: n.colors,
                vars: n.vars.into_iter().map(|(v, _)| v).collect(),
                theme_version: None,
                textures: BTreeMap::new(),
                tex_version: 0,
                texts: BTreeMap::new(),
                edges: BTreeMap::new(),
                frame: 0,
            })
        }
    }

    /// Does the UI font draw `c`? (A character it lacks is drawn as '?': a panel's text must
    /// keep to what it has, e.g. "ohm" for the ohm sign.)
    pub fn draws(&self, c: char) -> bool {
        // SAFETY: the context is this backend's own and alive; the call restores the current one.
        unsafe { gvui_has_glyph(self.ctx, c as c_uint) != 0 }
    }

    fn color_index(&self, name: &str) -> c_int {
        self.colors.iter().position(|c| c == name).map_or(-1, |i| i as c_int)
    }

    fn apply_theme(&self, t: &Theme) {
        // SAFETY: this backend's context is current; pointers are to live locals.
        unsafe {
            gvui_style_reset(match t.base {
                Base::Dark => 0,
                Base::Light => 1,
                Base::Classic => 2,
            });
            for (name, c) in &t.colors {
                let i = self.color_index(name);
                if i >= 0 {
                    gvui_color_set(i, c.as_ptr());
                }
            }
            for (name, v) in &t.vars {
                if let Some(i) = self.vars.iter().position(|n| n == name) {
                    gvui_style_var_set(i as c_int, v[0], v[1]);
                }
            }
            if t.scale != 1.0 {
                gvui_style_scale(t.scale);
            }
            gvui_style_font(t.font_size, t.scale);
        }
    }

    fn feed(&self, e: &UiInput) {
        // SAFETY: this backend's context is current.
        unsafe {
            match e {
                UiInput::MouseMove { pos } => {
                    if pos[0].is_finite() && pos[1].is_finite() {
                        gvui_mouse_pos(pos[0].clamp(-MAX_COORD, MAX_COORD), pos[1].clamp(-MAX_COORD, MAX_COORD));
                    }
                }
                UiInput::MouseLeave => gvui_mouse_leave(),
                UiInput::MouseButton { button, down } => {
                    let b = match button {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        MouseButton::Middle => 2,
                    };
                    gvui_mouse_button(b, *down as c_int);
                }
                UiInput::Wheel { delta } => gvui_mouse_wheel(fin(delta[0], -100.0, 100.0, 0.0), fin(delta[1], -100.0, 100.0, 0.0)),
                UiInput::Key { key, down } => {
                    gvui_key(cs(key).as_ptr(), *down as c_int);
                }
                UiInput::Text { text } => {
                    for c in text.chars().take(256) {
                        gvui_char(c as u32);
                    }
                }
                UiInput::Focus { focused } => gvui_focus(*focused as c_int),
            }
        }
    }

    fn update_textures(&mut self, problems: &mut Vec<String>) {
        // SAFETY: this backend's context is current; `pixels` is valid for width*height*bpp
        // bytes while the texture is listed (ImGui owns it until the next NewFrame).
        unsafe {
            for i in 0..gvui_tex_count() {
                let mut t = GvTexInfo { id: 0, pixels: std::ptr::null(), status: 0, width: 0, height: 0, bpp: 0, unused_frames: 0 };
                if gvui_tex_info(i, &mut t) == 0 {
                    continue;
                }
                match t.status {
                    TEX_WANT_CREATE | TEX_WANT_UPDATES => {
                        let rgba = rgba_of(&t);
                        let id = gvui_tex_done(self.ctx, i);
                        match rgba {
                            Some(rgba) if id != 0 => {
                                self.tex_version += 1;
                                self.textures.insert(
                                    id,
                                    UiTexture { id, version: self.tex_version, width: t.width as u32, height: t.height as u32, rgba },
                                );
                            }
                            _ => problems.push(format!(
                                "ImGui texture {i}: {}x{} with {} bytes per pixel is not something gv_ui uploads",
                                t.width, t.height, t.bpp
                            )),
                        }
                    }
                    TEX_WANT_DESTROY if t.unused_frames > 0 => {
                        gvui_tex_done(self.ctx, i);
                        self.textures.remove(&t.id);
                    }
                    _ => {}
                }
            }
        }
    }

    fn draw_data(&mut self, info: &GvDrawInfo, frame: u64, host: &Host, problems: &mut Vec<String>) -> UiDraw {
        self.update_textures(problems);
        let mut d =
            UiDraw { frame, size: host.size, scale: host.scale, textures: self.textures.values().cloned().collect(), ..Default::default() };
        for l in 0..info.lists {
            let mut li = GvListInfo { vtx: std::ptr::null(), idx: std::ptr::null(), vtx_count: 0, idx_count: 0, cmd_count: 0 };
            // SAFETY: valid between gvui_render and the next frame; counts and pointers come
            // from the same ImVector, read only when non-empty.
            unsafe {
                if gvui_draw_list(l, &mut li) == 0 || li.vtx_count <= 0 || li.idx_count <= 0 || li.vtx.is_null() || li.idx.is_null() {
                    continue;
                }
                let base = d.vertices.len() as u32;
                let vtx_count = li.vtx_count as u32;
                d.vertices.extend_from_slice(std::slice::from_raw_parts(li.vtx as *const UiVertex, li.vtx_count as usize));
                let idx = std::slice::from_raw_parts(li.idx as *const u16, li.idx_count as usize);
                for c in 0..li.cmd_count {
                    let mut ci = GvCmdInfo::default();
                    if gvui_draw_cmd(l, c, &mut ci) == 0 || ci.callback != 0 || ci.elem_count == 0 {
                        continue;
                    }
                    let clip = [ci.clip[0] - info.pos[0], ci.clip[1] - info.pos[1], ci.clip[2] - info.pos[0], ci.clip[3] - info.pos[1]];
                    if !(clip[2] > clip[0] && clip[3] > clip[1]) {
                        continue;
                    }
                    let (start, n) = (ci.idx_offset as usize, ci.elem_count as usize);
                    let Some(slice) = idx.get(start..start + n) else {
                        problems.push(format!("ImGui draw command {l}/{c} reads past its index buffer"));
                        continue;
                    };
                    if slice.iter().any(|&i| ci.vtx_offset + i as u32 >= vtx_count) {
                        problems.push(format!("ImGui draw command {l}/{c} reads past its vertex buffer"));
                        continue;
                    }
                    let first = d.indices.len() as u32;
                    d.indices.extend(slice.iter().map(|&i| base + ci.vtx_offset + i as u32));
                    match d.cmds.last_mut() {
                        Some(p) if p.texture == ci.tex && p.clip == clip && p.first_index + p.index_count == first => {
                            p.index_count += n as u32
                        }
                        _ => d.cmds.push(UiCmd { clip, texture: ci.tex, first_index: first, index_count: n as u32 }),
                    }
                }
            }
        }
        d
    }
}

/// RGBA bytes of an ImGui texture (an alpha-only atlas becomes white with that alpha).
///
/// # Safety
/// `t.pixels` must point to `width * height * bpp` readable bytes (or be null).
unsafe fn rgba_of(t: &GvTexInfo) -> Option<Arc<[u8]>> {
    if t.pixels.is_null() || !(1..=8192).contains(&t.width) || !(1..=8192).contains(&t.height) {
        return None;
    }
    let n = t.width as usize * t.height as usize;
    match t.bpp {
        // SAFETY: per the contract above.
        4 => Some(Arc::from(unsafe { std::slice::from_raw_parts(t.pixels as *const u8, n * 4) })),
        1 => {
            // SAFETY: per the contract above.
            let a = unsafe { std::slice::from_raw_parts(t.pixels as *const u8, n) };
            Some(a.iter().flat_map(|&a| [255, 255, 255, a]).collect())
        }
        _ => None,
    }
}

impl Drop for ImguiBackend {
    fn drop(&mut self) {
        // SAFETY: the context was created by gvui_create and is destroyed once.
        unsafe { gvui_destroy(self.ctx) }
    }
}

impl Backend for ImguiBackend {
    fn name(&self) -> &'static str {
        "imgui"
    }

    fn frame(&mut self, input: FrameIn<'_>, views: &mut [View]) -> FrameOut {
        let mut out = FrameOut::default();
        self.frame = input.frame;
        let host = Host {
            size: [fin(input.host.size[0], 1.0, MAX_COORD, 1280.0), fin(input.host.size[1], 1.0, MAX_COORD, 720.0)],
            scale: fin(input.host.scale, 0.25, 8.0, 1.0),
            dt: fin(input.host.dt, 1e-4, 1.0, 1.0 / 60.0),
        };
        // SAFETY: the context is made current for this thread for the whole frame and every
        // begin below is paired with its end.
        unsafe {
            gvui_make_current(self.ctx);
            if self.theme_version != Some(input.theme_version) {
                self.apply_theme(input.theme);
                self.theme_version = Some(input.theme_version);
            }
            if let Some(c) = input.clipboard {
                gvui_set_clipboard(self.ctx, cs(c).as_ptr());
            }
            for e in input.input {
                self.feed(e);
            }
            gvui_new_frame(host.size[0], host.size[1], host.scale, host.dt);
            let mut w = Walk { b: self, theme: input.theme, events: &mut out.events, work: [0.0; 4] };
            gvui_work_rect(w.work.as_mut_ptr());
            for v in views.iter_mut() {
                w.view(v, false);
            }
            let mut info = GvDrawInfo::default();
            gvui_render(&mut info);
            let want = gvui_want();
            out.capture = Capture { mouse: want & 1 != 0, keyboard: want & 2 != 0, text: want & 4 != 0 };
            let clip = gvui_take_clipboard(self.ctx);
            if !clip.is_null() {
                out.clipboard = Some(CStr::from_ptr(clip).to_string_lossy().into_owned());
            }
            out.draw = self.draw_data(&info, input.frame, &host, &mut out.problems);
            let mut msg = [0 as c_char; 512];
            let n = gvui_take_asserts(msg.as_mut_ptr(), msg.len() as c_int);
            if n > 0 {
                let first = CStr::from_ptr(msg.as_ptr()).to_string_lossy();
                out.problems.push(format!(
                    "{n} ImGui assert(s) this frame; the first: {first} (a gv_ui bug: please report the panel that caused it)"
                ));
            }
            gvui_make_current(std::ptr::null_mut());
        }
        let f = self.frame;
        self.texts.retain(|_, t| t.seen == f);
        self.edges.retain(|_, (_, seen)| *seen == f);
        out
    }
}

/// One frame's walk over the views.
struct Walk<'a> {
    b: &'a mut ImguiBackend,
    theme: &'a Theme,
    events: &'a mut Vec<UiEvent>,
    /// The viewport minus the main menu bar: what anchored windows stick to.
    work: [f32; 4],
}

fn rect() -> [f32; 4] {
    let mut r = [0.0f32; 4];
    // SAFETY: writes 4 floats.
    unsafe { gvui_item_rect(r.as_mut_ptr()) };
    r
}

impl Walk<'_> {
    fn emit(&mut self, v: &View, event: &'static str, value: Value) {
        self.events.push(UiEvent { id: v.id.clone(), event, value });
    }

    /// True when `prop` turned true since the last frame the view was drawn.
    fn rising(&mut self, v: &View, prop: &str) -> bool {
        let now = v.flag(prop, false);
        let key = format!("{prop}:{}", v.id);
        let before = self.b.edges.insert(key, (now, self.b.frame)).map(|(b, _)| b);
        now && before != Some(true)
    }

    fn children(&mut self, v: &mut View, in_window: bool) {
        for c in v.children.iter_mut() {
            self.view(c, in_window);
        }
    }

    unsafe fn item_width(&self, v: &View) {
        if let Some(w) = v.num("width") {
            // SAFETY: inside a window.
            unsafe { gvui_next_item_width(fin(w as f32, -MAX_COORD, MAX_COORD, 0.0)) };
        }
    }

    fn view(&mut self, v: &mut View, in_window: bool) {
        let kind = v.kind.name;
        // SAFETY: every push / begin below is matched before this function returns.
        unsafe {
            gvui_push_id(v.id.as_ptr() as *const c_char, v.id.len() as c_int);
            if !v.enabled {
                gvui_begin_disabled(1);
            }
            match kind {
                "window" => self.window(v),
                "modal" => self.modal(v),
                "menu_bar" => {
                    if !in_window {
                        if gvui_begin_main_menu_bar() != 0 {
                            let mut r = [0.0f32; 4];
                            gvui_window_rect(r.as_mut_ptr());
                            v.rect = Some(r);
                            self.children(v, true);
                            gvui_end_main_menu_bar();
                        }
                    } else if gvui_begin_menu_bar() != 0 {
                        self.children(v, true);
                        gvui_end_menu_bar();
                    }
                }
                "shapes" => self.shapes(v),
                _ if !in_window => {} // only the kinds above can stand outside a window
                "panel" => {
                    let w = fin(v.num("width").unwrap_or(0.0) as f32, -MAX_COORD, MAX_COORD, 0.0);
                    let h = fin(v.num("height").unwrap_or(0.0) as f32, -MAX_COORD, MAX_COORD, 0.0);
                    let border = match v.prop("border").and_then(Value::as_str) {
                        Some("line") => 1,
                        Some("frame") => 2,
                        _ => 0,
                    };
                    gvui_begin_child(c"##panel".as_ptr(), w, h, border, v.flag("fit", false) as c_int, 0);
                    self.children(v, true);
                    gvui_end_child();
                    v.rect = Some(rect());
                }
                "row" => {
                    let spacing = v.num("spacing").map_or(-1.0, |s| fin(s as f32, 0.0, 512.0, -1.0));
                    gvui_begin_group();
                    for (i, c) in v.children.iter_mut().enumerate() {
                        if i > 0 {
                            gvui_same_line(0.0, spacing);
                        }
                        self.view(c, true);
                    }
                    gvui_end_group();
                    v.rect = Some(rect());
                }
                "group" => {
                    gvui_begin_group();
                    self.children(v, true);
                    gvui_end_group();
                    v.rect = Some(rect());
                }
                "collapsing" => {
                    let open = gvui_collapsing(widget(&v.text("label")).as_ptr(), if v.flag("open", false) { 1 } else { -1 });
                    v.rect = Some(rect());
                    if open != 0 {
                        self.children(v, true);
                    }
                }
                "tabs" => {
                    if gvui_begin_tab_bar(c"##tabs".as_ptr()) != 0 {
                        self.children(v, true);
                        gvui_end_tab_bar();
                    }
                    v.rect = Some(rect());
                }
                "tab" => {
                    let select = self.rising(v, "select");
                    let open = gvui_begin_tab(widget(&v.text("label")).as_ptr(), select as c_int);
                    let st = gvui_item_state();
                    v.rect = Some(rect());
                    if st & ITEM_CLICKED != 0 {
                        self.emit(v, "click", Value::Null);
                    }
                    if open != 0 {
                        self.children(v, true);
                        gvui_end_tab();
                    }
                }
                "table" => self.table(v),
                "menu" => {
                    let open = gvui_begin_menu(widget(&v.text("label")).as_ptr(), 1);
                    v.rect = Some(rect());
                    if open != 0 {
                        self.children(v, true);
                        gvui_end_menu();
                    }
                }
                "menu_item" => {
                    let shortcut = cs(&v.text("shortcut"));
                    if gvui_menu_item(widget(&v.text("label")).as_ptr(), shortcut.as_ptr(), v.flag("checked", false) as c_int, 1) != 0 {
                        self.emit(v, "click", Value::Null);
                    }
                    v.rect = Some(rect());
                }
                "text" => self.text(v),
                "heading" => {
                    gvui_separator_text(cs(&label(&v.text("label"))).as_ptr());
                    v.rect = Some(rect());
                }
                "separator" => gvui_separator(),
                "spacer" => {
                    let w = fin(v.num("width").unwrap_or(0.0) as f32, 0.0, MAX_COORD, 0.0);
                    let h = fin(v.num("height").unwrap_or(8.0) as f32, 0.0, MAX_COORD, 8.0);
                    gvui_dummy(w, h);
                }
                "button" => self.button(v),
                "toggle" => {
                    let mut b = truthy(&v.value) as c_int;
                    if gvui_checkbox(widget(&v.text("label")).as_ptr(), &mut b) != 0 {
                        self.emit(v, "change", Value::Bool(b != 0));
                    }
                    v.rect = Some(rect());
                }
                "radio" => {
                    if gvui_radio(widget(&v.text("label")).as_ptr(), v.flag("selected", false) as c_int) != 0 {
                        self.emit(v, "click", Value::Null);
                    }
                    v.rect = Some(rect());
                }
                "item" => {
                    let dbl = v.node.actions.contains_key("double_click");
                    let h = fin(v.num("height").unwrap_or(0.0) as f32, 0.0, MAX_COORD, 0.0);
                    let r = gvui_selectable(
                        widget(&v.text("label")).as_ptr(),
                        v.flag("selected", false) as c_int,
                        if dbl { 4 } else { 0 },
                        0.0,
                        h,
                    );
                    v.rect = Some(rect());
                    if r & 1 != 0 {
                        self.emit(v, "click", Value::Null);
                    }
                    if r & 2 != 0 {
                        self.emit(v, "double_click", Value::Null);
                    }
                }
                "slider" => self.slider(v),
                "number" => self.number(v),
                "input" => self.input(v),
                "combo" => self.combo(v),
                "progress" => {
                    let f = v.num("value").unwrap_or(0.0) as f32;
                    let w = v.num("width").map_or(-f32::MIN_POSITIVE, |w| fin(w as f32, -MAX_COORD, MAX_COORD, 0.0));
                    let h = fin(v.num("height").unwrap_or(0.0) as f32, 0.0, MAX_COORD, 0.0);
                    let overlay = v.prop("text").map(|t| cs(&text(t)));
                    // The fill in a role's colour, 70 % opaque over the frame: the text on the
                    // bar (the theme's) reads on the filled and the empty part alike.
                    let fill = v.prop("color").and_then(|c| self.theme.color(c)).map(|c| [c[0], c[1], c[2], c[3] * 0.7]);
                    let slot = self.b.color_index("PlotHistogram");
                    let pushed = match fill {
                        Some(c) if slot >= 0 => {
                            gvui_push_color(slot, c.as_ptr());
                            true
                        }
                        _ => false,
                    };
                    gvui_progress(fin(f, 0.0, 1.0, 0.0), w, h, overlay.as_ref().map_or(std::ptr::null(), |o| o.as_ptr()));
                    if pushed {
                        gvui_pop_color(1);
                    }
                    v.rect = Some(rect());
                }
                "swatch" => {
                    let c = v.prop("color").and_then(|c| self.theme.color(c)).unwrap_or([1.0; 4]);
                    let s = v.num("size").map_or(0.0, |s| fin(s as f32, 0.0, MAX_COORD, 0.0));
                    if gvui_color_button(c"##swatch".as_ptr(), c.as_ptr(), s, s) != 0 {
                        self.emit(v, "click", Value::Null);
                    }
                    v.rect = Some(rect());
                }
                _ => {}
            }
            let windowish = matches!(kind, "window" | "modal" | "menu_bar" | "shapes" | "separator" | "spacer" | "tabs");
            if in_window && !windowish && !v.tooltip.is_empty() {
                gvui_item_tooltip(cs(&v.tooltip).as_ptr());
            }
            if !v.enabled {
                gvui_end_disabled();
            }
            gvui_pop_id();
        }
    }

    unsafe fn window(&mut self, v: &mut View) {
        const ANCHORS: [(&str, [f32; 2]); 9] = [
            ("top_left", [0.0, 0.0]),
            ("top", [0.5, 0.0]),
            ("top_right", [1.0, 0.0]),
            ("left", [0.0, 0.5]),
            ("center", [0.5, 0.5]),
            ("right", [1.0, 0.5]),
            ("bottom_left", [0.0, 1.0]),
            ("bottom", [0.5, 1.0]),
            ("bottom_right", [1.0, 1.0]),
        ];
        let anchor = v.prop("anchor").and_then(Value::as_str).and_then(|a| ANCHORS.iter().find(|(n, _)| *n == a)).map(|(_, p)| *p);
        let off = v.pair("offset").map(|o| o.map(|x| fin(x, -MAX_COORD, MAX_COORD, 8.0)));
        let mut size = v.pair("size").map_or([0.0; 2], |s| s.map(|x| fin(x, 0.0, MAX_COORD, 0.0)));
        let resizable = v.flag("resizable", false);
        let mut flags: c_uint = 0;
        if !v.flag("title_bar", anchor.is_none()) {
            flags |= WIN_NO_TITLE;
        }
        if !v.flag("collapsible", false) {
            flags |= WIN_NO_COLLAPSE;
        }
        if !v.flag("scrollbar", true) {
            flags |= WIN_NO_SCROLLBAR;
        }
        if v.flag("menu_bar", false) {
            flags |= WIN_MENU_BAR;
        }
        if !v.flag("inputs", true) {
            flags |= WIN_NO_INPUTS;
        }
        let [x0, y0, x1, y1] = self.work;
        let (ww, wh) = ((x1 - x0).max(1.0), (y1 - y0).max(1.0));
        // SAFETY: top level; every Begin is followed by End.
        unsafe {
            if let Some(mut pivot) = anchor {
                flags |= WIN_NO_MOVE;
                let o = off.unwrap_or([8.0, 8.0]);
                let mut pos = [x0 + pivot[0] * ww + o[0] * (1.0 - 2.0 * pivot[0]), y0 + pivot[1] * wh + o[1] * (1.0 - 2.0 * pivot[1])];
                match v.prop("fill").and_then(Value::as_str) {
                    Some("width") => {
                        size[0] = (ww - 2.0 * o[0].abs()).max(32.0);
                        pivot[0] = 0.0;
                        pos[0] = x0 + o[0].abs();
                    }
                    Some("height") => {
                        size[1] = (wh - 2.0 * o[1].abs()).max(32.0);
                        pivot[1] = 0.0;
                        pos[1] = y0 + o[1].abs();
                    }
                    _ => {}
                }
                gvui_next_window_pos(pos[0], pos[1], 0, pivot[0], pivot[1]);
            } else if let Some(o) = off {
                gvui_next_window_pos(o[0], o[1], 1, 0.0, 0.0);
            }
            if resizable {
                if size != [0.0, 0.0] {
                    gvui_next_window_size(size[0], size[1], 1);
                }
            } else {
                flags |= WIN_NO_RESIZE;
                if size == [0.0, 0.0] {
                    flags |= WIN_AUTO_RESIZE;
                } else {
                    gvui_next_window_size(size[0], size[1], 0);
                }
            }
            if let Some(m) = v.pair("max_size") {
                // 0: no limit (the shim takes <= 0 as none); negative: the viewport less that.
                let most = |x: f32, full: f32| match fin(x, -MAX_COORD, MAX_COORD, 0.0) {
                    x if x < 0.0 => (full + x).max(32.0),
                    x => x,
                };
                gvui_next_window_size_limits(0.0, 0.0, most(m[0], ww), most(m[1], wh));
            }
            if let Some(a) = v.num("background") {
                gvui_next_window_bg_alpha(fin(a as f32, 0.0, 1.0, 1.0));
            }
            let name = cs(&format!("{}###{}", label(&v.text("title")), v.id));
            let r = gvui_begin(name.as_ptr(), flags, v.flag("closable", false) as c_int);
            if r & 1 != 0 {
                self.children(v, true);
            }
            let mut wr = [0.0f32; 4];
            gvui_window_rect(wr.as_mut_ptr());
            v.rect = Some(wr);
            gvui_end();
            if r & 2 != 0 {
                self.emit(v, "close", Value::Null);
            }
        }
    }

    unsafe fn modal(&mut self, v: &mut View) {
        let open = v.flag("open", false);
        let name = cs(&format!("{}###{}", label(&v.text("title")), v.id));
        // SAFETY: popup calls on the current window's id stack; begin/end paired.
        unsafe {
            let is_open = gvui_is_popup_open(name.as_ptr()) != 0;
            if !open && !is_open {
                return;
            }
            if open && !is_open {
                gvui_open_popup(name.as_ptr());
            }
            let size = v.pair("size").map_or([0.0; 2], |s| s.map(|x| fin(x, 0.0, MAX_COORD, 0.0)));
            let mut flags = WIN_NO_COLLAPSE;
            if size == [0.0, 0.0] {
                flags |= WIN_AUTO_RESIZE;
            } else {
                gvui_next_window_size(size[0], size[1], 1);
            }
            let [x0, y0, x1, y1] = self.work;
            gvui_next_window_pos((x0 + x1) * 0.5, (y0 + y1) * 0.5, 1, 0.5, 0.5);
            let r = gvui_begin_modal(name.as_ptr(), v.flag("closable", false) as c_int, flags);
            if r & 1 != 0 {
                if open {
                    self.children(v, true);
                } else {
                    gvui_close_popup();
                }
                let mut wr = [0.0f32; 4];
                gvui_window_rect(wr.as_mut_ptr());
                v.rect = Some(wr);
                gvui_end_popup();
            }
            if r & 2 != 0 {
                self.emit(v, "close", Value::Null);
            }
        }
    }

    unsafe fn table(&mut self, v: &mut View) {
        let mut cols: Vec<(String, f32)> = Vec::new();
        let n = match v.prop("columns") {
            Some(Value::Array(a)) => {
                for c in a.iter().take(64) {
                    match c {
                        Value::Object(o) => cols.push((
                            o.get("label").map(text).unwrap_or_default(),
                            o.get("width").and_then(Value::as_f64).map_or(0.0, |w| fin(w as f32, -100.0, MAX_COORD, 0.0)),
                        )),
                        other => cols.push((text(other), 0.0)),
                    }
                }
                cols.len().max(1)
            }
            Some(c) => c.as_f64().filter(|n| n.is_finite()).map_or(1, |n| n.clamp(1.0, 64.0) as usize),
            None => 1,
        };
        let mut flags: c_uint = 0;
        if v.flag("borders", false) {
            flags |= 1;
        }
        if v.flag("striped", false) {
            flags |= 2;
        }
        let h = v.num("height").map_or(0.0, |h| fin(h as f32, 0.0, MAX_COORD, 0.0));
        if h > 0.0 {
            flags |= 8;
        }
        let header = v.flag("header", cols.iter().any(|(l, _)| !l.is_empty()));
        // SAFETY: inside a window; EndTable only after a BeginTable that returned true.
        unsafe {
            if gvui_begin_table(c"##table".as_ptr(), n as c_int, flags, 0.0, h) != 0 {
                for (l, w) in &cols {
                    gvui_table_column(cs(&label(l)).as_ptr(), *w);
                }
                if header {
                    gvui_table_headers();
                }
                for c in v.children.iter_mut() {
                    gvui_table_next_column();
                    self.view(c, true);
                }
                gvui_end_table();
            }
        }
        v.rect = Some(rect());
    }

    unsafe fn text(&mut self, v: &mut View) {
        let t = v.text("text");
        let color = v.prop("color").and_then(|c| self.theme.color(c));
        let size = v.num("size");
        // SAFETY: pushes popped below.
        unsafe {
            if let Some(c) = color {
                gvui_push_color(self.b.color_index("Text"), c.as_ptr());
            }
            if let Some(s) = size {
                gvui_push_font_size(fin(s as f32, 6.0, 96.0, 15.0));
            }
            let (p, n) = (t.as_ptr() as *const c_char, t.len() as c_int);
            match v.prop("style").and_then(Value::as_str) {
                Some("dim") => gvui_text_disabled(p, n),
                Some("wrap") => gvui_text_wrapped(p, n),
                Some("bullet") => {
                    gvui_bullet();
                    gvui_text(p, n);
                }
                _ => gvui_text(p, n),
            }
            v.rect = Some(rect());
            if size.is_some() {
                gvui_pop_font();
            }
            if color.is_some() {
                gvui_pop_color(1);
            }
        }
    }

    unsafe fn button(&mut self, v: &mut View) {
        let style = v.prop("style").and_then(Value::as_str).unwrap_or("default");
        let mut pushed = 0;
        let idx = |b: &ImguiBackend, n: &str| b.color_index(n);
        // SAFETY: pushes popped below.
        unsafe {
            let push = |b: &ImguiBackend, name: &str, c: Rgba, pushed: &mut c_int| {
                let i = idx(b, name);
                if i >= 0 {
                    gvui_push_color(i, c.as_ptr());
                    *pushed += 1;
                }
            };
            if style == "flat" {
                push(self.b, "Button", [0.0; 4], &mut pushed);
            } else if style != "default"
                && let Some(c) = self.theme.role(style)
            {
                push(self.b, "Button", c, &mut pushed);
                push(self.b, "ButtonHovered", shade(c, 0.15), &mut pushed);
                push(self.b, "ButtonActive", shade(c, -0.15), &mut pushed);
                push(self.b, "Text", text_on(c), &mut pushed);
            }
            if v.flag("active", false) {
                let i = idx(self.b, "ButtonActive");
                let mut c = [0.0f32; 4];
                if i >= 0 {
                    gvui_color_get(i, c.as_mut_ptr());
                }
                push(self.b, "Button", c, &mut pushed);
            }
            let lbl = widget(&v.text("label"));
            let clicked = if v.flag("small", false) {
                gvui_small_button(lbl.as_ptr())
            } else {
                let w = v.num("width").map_or(0.0, |w| fin(w as f32, -MAX_COORD, MAX_COORD, 0.0));
                let h = v.num("height").map_or(0.0, |h| fin(h as f32, 0.0, MAX_COORD, 0.0));
                // The style's ButtonTextAlign for this button only (set back after it).
                let align = match v.prop("align").and_then(Value::as_str) {
                    Some("left") => Some(0.0),
                    Some("right") => Some(1.0),
                    _ => None,
                };
                let var = align.and_then(|_| self.b.vars.iter().position(|n| n == "ButtonTextAlign")).map(|i| i as c_int);
                let mut was = [0.5f32, 0.5];
                if let (Some(i), Some(x)) = (var, align) {
                    gvui_style_var_get(i, was.as_mut_ptr());
                    gvui_style_var_set(i, x, was[1]);
                }
                let clicked = gvui_button(lbl.as_ptr(), w, h);
                if let Some(i) = var {
                    gvui_style_var_set(i, was[0], was[1]);
                }
                clicked
            };
            v.rect = Some(rect());
            gvui_pop_color(pushed);
            if clicked != 0 {
                self.emit(v, "click", Value::Null);
            }
        }
    }

    /// `min`, `max` as a usable range: finite, inside what ImGui takes, min < max.
    fn range(v: &View, lo: f64, hi: f64, limit: f64) -> (f64, f64) {
        let min = v.num("min").unwrap_or(lo).clamp(-limit, limit);
        let max = v.num("max").unwrap_or(hi).clamp(-limit, limit);
        if max > min { (min, max) } else { (min, min + 1.0) }
    }

    unsafe fn commit(&mut self, v: &View, value: Value) {
        // SAFETY: right after the item.
        if unsafe { gvui_item_state() } & ITEM_EDIT_ENDED != 0 {
            self.emit(v, "commit", value);
        }
    }

    unsafe fn slider(&mut self, v: &mut View) {
        let lbl = widget(&v.text("label"));
        let fmt = v.prop("format").and_then(Value::as_str).map(cs);
        let fmt = fmt.as_ref().map_or(std::ptr::null(), |f| f.as_ptr());
        // SAFETY: inside a window; pointers to live locals.
        unsafe {
            self.item_width(v);
            if v.flag("integer", false) {
                let (min, max) = Self::range(v, 0.0, 100.0, 1e9);
                let mut i = v.value.as_f64().filter(|x| x.is_finite()).unwrap_or(min).clamp(min, max).round() as c_int;
                let changed = gvui_slider_int(lbl.as_ptr(), &mut i, min.round() as c_int, max.round() as c_int, fmt, 1);
                v.rect = Some(rect());
                if changed != 0 {
                    self.emit(v, "change", Value::from(i));
                }
                self.commit(v, Value::from(i));
            } else {
                let (min, max) = Self::range(v, 0.0, 1.0, 1e15);
                let mut x = v.value.as_f64().filter(|x| x.is_finite()).unwrap_or(min).clamp(min, max);
                let flags = 1 | if v.flag("log", false) { 2 } else { 0 };
                let changed = gvui_slider(lbl.as_ptr(), &mut x, min, max, fmt, flags);
                v.rect = Some(rect());
                if changed != 0 {
                    self.emit(v, "change", number(x));
                }
                self.commit(v, number(x));
            }
        }
    }

    unsafe fn number(&mut self, v: &mut View) {
        let lbl = widget(&v.text("label"));
        let fmt = v.prop("format").and_then(Value::as_str).map(cs);
        let fmt = fmt.as_ref().map_or(std::ptr::null(), |f| f.as_ptr());
        let integer = v.flag("integer", false);
        let min = v.num("min").map(|m| m.clamp(-1e15, 1e15));
        let max = v.num("max").map(|m| m.clamp(-1e15, 1e15));
        let step = v.num("step").map_or(0.0, |s| s.clamp(0.0, 1e9));
        let clamp = |x: f64| {
            let x = if integer { x.round() } else { x };
            let x = min.map_or(x, |m| x.max(m));
            max.map_or(x, |m| x.min(m))
        };
        let mut x = clamp(v.value.as_f64().filter(|x| x.is_finite()).unwrap_or(0.0));
        // SAFETY: inside a window; pointers to live locals.
        let changed = unsafe {
            self.item_width(v);
            if v.flag("drag", false) {
                let (lo, hi) = match (min, max) {
                    (Some(a), Some(b)) if b > a => (a, b),
                    _ => (0.0, 0.0),
                };
                let speed = if step > 0.0 {
                    step
                } else if integer {
                    1.0
                } else {
                    0.01
                };
                gvui_drag(lbl.as_ptr(), &mut x, speed as f32, lo, hi, fmt)
            } else if integer {
                let mut i = x.clamp(-1e9, 1e9) as c_int;
                let c = gvui_input_int(lbl.as_ptr(), &mut i, step.min(1e6) as c_int);
                x = i as f64;
                c
            } else {
                gvui_input_number(lbl.as_ptr(), &mut x, step, fmt)
            }
        };
        v.rect = Some(rect());
        let x = clamp(if x.is_finite() { x } else { 0.0 });
        if changed != 0 {
            self.emit(v, "change", number(x));
        }
        // SAFETY: right after the item.
        unsafe { self.commit(v, number(x)) };
    }

    unsafe fn input(&mut self, v: &mut View) {
        let max = v.num("max").map_or(256, |m| m.clamp(1.0, 65_536.0) as usize);
        let lines = v.num("lines").map_or(1, |l| l.clamp(1.0, 200.0) as c_int);
        let want = text(&v.value);
        let frame = self.b.frame;
        let f = self.b.texts.entry(v.id.clone()).or_insert_with(|| TextField {
            buf: Vec::new(),
            shown: String::new(),
            active: false,
            seen: frame,
        });
        f.seen = frame;
        if f.buf.len() != max + 1 || (!f.active && f.shown != want) {
            let mut end = want.len().min(max);
            while !want.is_char_boundary(end) {
                end -= 1;
            }
            f.buf = vec![0; max + 1];
            f.buf[..end].copy_from_slice(&want.as_bytes()[..end]);
            f.shown = want[..end].to_string();
        }
        let submit = lines == 1 && v.node.actions.contains_key("submit");
        let mut flags: c_uint = 0;
        if submit {
            flags |= 1;
        }
        if v.flag("password", false) {
            flags |= 4;
        }
        let lbl = widget(&v.text("label"));
        let hint = cs(&v.text("hint"));
        let focus = self.rising(v, "focus");
        // SAFETY: inside a window; the buffer holds max + 1 bytes and stays NUL-terminated.
        let (r, st) = unsafe {
            self.item_width(v);
            if focus || (v.flag("focus", false) && gvui_window_appearing() != 0) {
                gvui_focus_next();
            }
            let f = self.b.texts.get_mut(&v.id).expect("inserted above");
            let r = gvui_input_text(lbl.as_ptr(), hint.as_ptr(), f.buf.as_mut_ptr() as *mut c_char, f.buf.len() as c_int, flags, lines);
            (r, gvui_item_state())
        };
        v.rect = Some(rect());
        let f = self.b.texts.get_mut(&v.id).expect("inserted above");
        f.active = st & ITEM_ACTIVE != 0;
        let end = f.buf.iter().position(|&b| b == 0).unwrap_or(f.buf.len());
        let now = String::from_utf8_lossy(&f.buf[..end]).into_owned();
        if now != f.shown {
            f.shown = now.clone();
            self.emit(v, "change", Value::String(now.clone()));
        }
        if submit && r & 1 != 0 {
            self.emit(v, "submit", Value::String(now));
        }
    }

    unsafe fn combo(&mut self, v: &mut View) {
        let opts: Vec<(Value, String)> = v
            .prop("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .take(1000)
                    .map(|o| match o.as_object().and_then(|m| m.get("value").map(|val| (val, m))) {
                        Some((val, m)) => (val.clone(), label(&m.get("label").map_or_else(|| text(val), text))),
                        None => (o.clone(), label(&text(o))),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let preview = opts.iter().find(|(o, _)| *o == v.value).map_or_else(|| label(&text(&v.value)), |(_, l)| l.clone());
        let lbl = widget(&v.text("label"));
        // SAFETY: inside a window; EndCombo only after a BeginCombo that returned true.
        unsafe {
            self.item_width(v);
            let open = gvui_begin_combo(lbl.as_ptr(), cs(&preview).as_ptr());
            v.rect = Some(rect());
            if open != 0 {
                for (i, (val, l)) in opts.iter().enumerate() {
                    let key = i.to_string();
                    gvui_push_id(key.as_ptr() as *const c_char, key.len() as c_int);
                    if gvui_selectable(cs(&format!("{l}###o")).as_ptr(), (*val == v.value) as c_int, 0, 0.0, 0.0) & 1 != 0 {
                        self.emit(v, "change", val.clone());
                    }
                    gvui_pop_id();
                }
                gvui_end_combo();
            }
        }
    }

    unsafe fn shapes(&mut self, v: &mut View) {
        let layer: c_int = if v.prop("layer").and_then(Value::as_str) == Some("back") { 0 } else { 1 };
        let Some(items) = v.prop("items").and_then(Value::as_array) else { return };
        let accent = self.theme.role("accent").unwrap_or([1.0; 4]);
        let nums = |x: Option<&Value>, n: usize| -> Option<Vec<f32>> {
            let a = x?.as_array().filter(|a| a.len() == n)?;
            a.iter().map(|x| x.as_f64().filter(|x| x.is_finite()).map(|x| x.clamp(-1e6, 1e6) as f32)).collect()
        };
        for it in items.iter().take(10_000) {
            let Some(o) = it.as_object() else { continue };
            let c = o.get("color").and_then(|c| self.theme.color(c)).unwrap_or(accent);
            let fill = o.get("fill").is_some_and(truthy);
            let th = o.get("thickness").and_then(Value::as_f64).map_or(1.0, |t| fin(t as f32, 0.0, 64.0, 1.0)).max(0.5);
            let rounding = o.get("rounding").and_then(Value::as_f64).map_or(0.0, |r| fin(r as f32, 0.0, 256.0, 0.0));
            // SAFETY: draw lists exist between NewFrame and Render.
            unsafe {
                if let Some(r) = nums(o.get("rect"), 4) {
                    gvui_draw_rect(layer, r[0], r[1], r[2], r[3], c.as_ptr(), rounding, if fill { 0.0 } else { th });
                } else if let Some(l) = nums(o.get("line"), 4) {
                    gvui_draw_line(layer, l[0], l[1], l[2], l[3], c.as_ptr(), th);
                } else if let Some(k) = nums(o.get("circle"), 3) {
                    gvui_draw_circle(layer, k[0], k[1], k[2].clamp(0.0, 1e5), c.as_ptr(), if fill { 0.0 } else { th });
                } else if let (Some(t), Some(at)) = (o.get("text"), nums(o.get("at"), 2)) {
                    let t = text(t);
                    gvui_draw_text(layer, at[0], at[1], c.as_ptr(), t.as_ptr() as *const c_char, t.len().min(1 << 16) as c_int);
                }
            }
        }
    }
}
