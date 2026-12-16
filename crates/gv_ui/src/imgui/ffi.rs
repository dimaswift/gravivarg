//! The C API of `cpp/gv_imgui.cpp`. Keep the two files in step: every function and struct here
//! mirrors one there.
#![allow(dead_code)]
use std::ffi::{c_char, c_int, c_uint, c_void};

#[repr(C)]
pub struct GvUi {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct GvDrawInfo {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub scale: [f32; 2],
    pub lists: c_int,
    pub total_vtx: c_int,
    pub total_idx: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GvListInfo {
    pub vtx: *const c_void,
    pub idx: *const c_void,
    pub vtx_count: c_int,
    pub idx_count: c_int,
    pub cmd_count: c_int,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct GvCmdInfo {
    pub clip: [f32; 4],
    pub tex: u64,
    pub vtx_offset: c_uint,
    pub idx_offset: c_uint,
    pub elem_count: c_uint,
    pub callback: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GvTexInfo {
    pub id: u64,
    pub pixels: *const c_void,
    pub status: c_int,
    pub width: c_int,
    pub height: c_int,
    pub bpp: c_int,
    pub unused_frames: c_int,
}

pub const TEX_OK: c_int = 0;
pub const TEX_DESTROYED: c_int = 1;
pub const TEX_WANT_CREATE: c_int = 2;
pub const TEX_WANT_UPDATES: c_int = 3;
pub const TEX_WANT_DESTROY: c_int = 4;

pub const WIN_NO_TITLE: c_uint = 1 << 0;
pub const WIN_NO_RESIZE: c_uint = 1 << 1;
pub const WIN_NO_MOVE: c_uint = 1 << 2;
pub const WIN_NO_SCROLLBAR: c_uint = 1 << 3;
pub const WIN_NO_COLLAPSE: c_uint = 1 << 4;
pub const WIN_AUTO_RESIZE: c_uint = 1 << 5;
pub const WIN_NO_BACKGROUND: c_uint = 1 << 6;
pub const WIN_NO_INPUTS: c_uint = 1 << 7;
pub const WIN_MENU_BAR: c_uint = 1 << 8;
pub const WIN_NO_FOCUS_ON_APPEARING: c_uint = 1 << 9;
pub const WIN_NO_BRING_TO_FRONT: c_uint = 1 << 10;
pub const WIN_NO_NAV: c_uint = 1 << 11;
pub const WIN_HORIZONTAL_SCROLL: c_uint = 1 << 12;

pub const ITEM_HOVERED: c_uint = 1;
pub const ITEM_ACTIVE: c_uint = 2;
pub const ITEM_CLICKED: c_uint = 4;
pub const ITEM_EDIT_ENDED: c_uint = 8;
pub const ITEM_RIGHT_CLICKED: c_uint = 16;

unsafe extern "C" {
    pub fn gvui_take_asserts(buf: *mut c_char, cap: c_int) -> c_int;
    pub fn gvui_create() -> *mut GvUi;
    pub fn gvui_destroy(u: *mut GvUi);
    pub fn gvui_make_current(u: *mut GvUi);
    pub fn gvui_version() -> *const c_char;
    pub fn gvui_vertex_size() -> c_int;
    pub fn gvui_index_size() -> c_int;
    pub fn gvui_has_glyph(u: *mut GvUi, c: c_uint) -> c_int;

    pub fn gvui_mouse_pos(x: f32, y: f32);
    pub fn gvui_mouse_leave();
    pub fn gvui_mouse_button(button: c_int, down: c_int);
    pub fn gvui_mouse_wheel(x: f32, y: f32);
    pub fn gvui_focus(focused: c_int);
    pub fn gvui_char(c: c_uint);
    pub fn gvui_key(name: *const c_char, down: c_int) -> c_int;
    pub fn gvui_want() -> c_uint;
    pub fn gvui_set_clipboard(u: *mut GvUi, text: *const c_char);
    pub fn gvui_take_clipboard(u: *mut GvUi) -> *const c_char;

    pub fn gvui_new_frame(w: f32, h: f32, scale: f32, dt: f32);
    pub fn gvui_render(out: *mut GvDrawInfo);
    pub fn gvui_end_frame();
    pub fn gvui_draw_list(i: c_int, out: *mut GvListInfo) -> c_int;
    pub fn gvui_draw_cmd(list: c_int, cmd: c_int, out: *mut GvCmdInfo) -> c_int;

    pub fn gvui_tex_count() -> c_int;
    pub fn gvui_tex_info(i: c_int, out: *mut GvTexInfo) -> c_int;
    pub fn gvui_tex_done(u: *mut GvUi, i: c_int) -> u64;

    pub fn gvui_style_reset(base: c_int);
    pub fn gvui_color_count() -> c_int;
    pub fn gvui_color_name(i: c_int) -> *const c_char;
    pub fn gvui_color_get(i: c_int, rgba: *mut f32);
    pub fn gvui_color_set(i: c_int, rgba: *const f32);
    pub fn gvui_style_var_count() -> c_int;
    pub fn gvui_style_var_name(i: c_int) -> *const c_char;
    pub fn gvui_style_var_size(i: c_int) -> c_int;
    pub fn gvui_style_var_get(i: c_int, out: *mut f32) -> c_int;
    pub fn gvui_style_var_set(i: c_int, x: f32, y: f32);
    pub fn gvui_style_scale(scale: f32);
    pub fn gvui_style_font(size: f32, scale: f32);

    pub fn gvui_next_window_pos(x: f32, y: f32, cond: c_int, pivot_x: f32, pivot_y: f32);
    pub fn gvui_next_window_size(w: f32, h: f32, cond: c_int);
    pub fn gvui_next_window_size_limits(min_w: f32, min_h: f32, max_w: f32, max_h: f32);
    pub fn gvui_next_window_bg_alpha(a: f32);
    pub fn gvui_next_window_focus();
    pub fn gvui_begin(name: *const c_char, flags: c_uint, closable: c_int) -> c_int;
    pub fn gvui_end();
    pub fn gvui_begin_child(id: *const c_char, w: f32, h: f32, border: c_int, auto_y: c_int, flags: c_uint) -> c_int;
    pub fn gvui_end_child();
    pub fn gvui_work_rect(out: *mut f32);
    pub fn gvui_window_rect(out: *mut f32);

    pub fn gvui_separator();
    pub fn gvui_same_line(offset: f32, spacing: f32);
    pub fn gvui_spacing();
    pub fn gvui_dummy(w: f32, h: f32);
    pub fn gvui_indent(w: f32);
    pub fn gvui_unindent(w: f32);
    pub fn gvui_begin_group();
    pub fn gvui_end_group();
    pub fn gvui_next_item_width(w: f32);
    pub fn gvui_align_text_to_frame();
    pub fn gvui_content_avail(out: *mut f32);
    pub fn gvui_text_size(text: *const c_char, len: c_int, out: *mut f32);
    pub fn gvui_frame_height() -> f32;
    pub fn gvui_style_metrics(out: *mut f32);

    pub fn gvui_push_id(id: *const c_char, len: c_int);
    pub fn gvui_pop_id();
    pub fn gvui_begin_disabled(disabled: c_int);
    pub fn gvui_end_disabled();
    pub fn gvui_push_color(idx: c_int, rgba: *const f32);
    pub fn gvui_pop_color(n: c_int);
    pub fn gvui_push_font_size(size: f32);
    pub fn gvui_pop_font();
    pub fn gvui_push_wrap(x: f32);
    pub fn gvui_pop_wrap();

    pub fn gvui_text(text: *const c_char, len: c_int);
    pub fn gvui_text_wrapped(text: *const c_char, len: c_int);
    pub fn gvui_text_disabled(text: *const c_char, len: c_int);
    pub fn gvui_separator_text(label: *const c_char);
    pub fn gvui_bullet();

    pub fn gvui_button(label: *const c_char, w: f32, h: f32) -> c_int;
    pub fn gvui_small_button(label: *const c_char) -> c_int;
    pub fn gvui_checkbox(label: *const c_char, value: *mut c_int) -> c_int;
    pub fn gvui_radio(label: *const c_char, active: c_int) -> c_int;
    pub fn gvui_selectable(label: *const c_char, selected: c_int, flags: c_uint, w: f32, h: f32) -> c_int;
    pub fn gvui_slider(label: *const c_char, value: *mut f64, min: f64, max: f64, fmt: *const c_char, flags: c_uint) -> c_int;
    pub fn gvui_slider_int(label: *const c_char, value: *mut c_int, min: c_int, max: c_int, fmt: *const c_char, flags: c_uint) -> c_int;
    pub fn gvui_drag(label: *const c_char, value: *mut f64, speed: f32, min: f64, max: f64, fmt: *const c_char) -> c_int;
    pub fn gvui_input_number(label: *const c_char, value: *mut f64, step: f64, fmt: *const c_char) -> c_int;
    pub fn gvui_input_int(label: *const c_char, value: *mut c_int, step: c_int) -> c_int;
    pub fn gvui_input_text(label: *const c_char, hint: *const c_char, buf: *mut c_char, cap: c_int, flags: c_uint, lines: c_int) -> c_int;
    pub fn gvui_begin_combo(label: *const c_char, preview: *const c_char) -> c_int;
    pub fn gvui_end_combo();
    pub fn gvui_collapsing(label: *const c_char, open: c_int) -> c_int;
    pub fn gvui_tree_node(label: *const c_char, open: c_int) -> c_int;
    pub fn gvui_tree_pop();
    pub fn gvui_begin_tab_bar(id: *const c_char) -> c_int;
    pub fn gvui_end_tab_bar();
    pub fn gvui_begin_tab(label: *const c_char, select: c_int) -> c_int;
    pub fn gvui_end_tab();
    pub fn gvui_begin_main_menu_bar() -> c_int;
    pub fn gvui_end_main_menu_bar();
    pub fn gvui_begin_menu_bar() -> c_int;
    pub fn gvui_end_menu_bar();
    pub fn gvui_begin_menu(label: *const c_char, enabled: c_int) -> c_int;
    pub fn gvui_end_menu();
    pub fn gvui_menu_item(label: *const c_char, shortcut: *const c_char, selected: c_int, enabled: c_int) -> c_int;
    pub fn gvui_open_popup(id: *const c_char);
    pub fn gvui_is_popup_open(id: *const c_char) -> c_int;
    pub fn gvui_begin_popup(id: *const c_char) -> c_int;
    pub fn gvui_begin_modal(name: *const c_char, closable: c_int, flags: c_uint) -> c_int;
    pub fn gvui_end_popup();
    pub fn gvui_close_popup();
    pub fn gvui_item_tooltip(text: *const c_char);
    pub fn gvui_begin_table(id: *const c_char, columns: c_int, flags: c_uint, w: f32, h: f32) -> c_int;
    pub fn gvui_end_table();
    pub fn gvui_table_column(label: *const c_char, width: f32);
    pub fn gvui_table_headers();
    pub fn gvui_table_next_row();
    pub fn gvui_table_next_column() -> c_int;
    pub fn gvui_progress(fraction: f32, w: f32, h: f32, overlay: *const c_char);
    pub fn gvui_color_button(id: *const c_char, rgba: *const f32, w: f32, h: f32) -> c_int;
    pub fn gvui_color_edit(label: *const c_char, rgba: *mut f32) -> c_int;

    pub fn gvui_item_state() -> c_uint;
    pub fn gvui_item_rect(out: *mut f32);
    pub fn gvui_focus_next();
    pub fn gvui_default_focus();
    pub fn gvui_window_appearing() -> c_int;

    pub fn gvui_draw_rect(layer: c_int, x0: f32, y0: f32, x1: f32, y1: f32, rgba: *const f32, rounding: f32, thickness: f32);
    pub fn gvui_draw_line(layer: c_int, x0: f32, y0: f32, x1: f32, y1: f32, rgba: *const f32, thickness: f32);
    pub fn gvui_draw_circle(layer: c_int, x: f32, y: f32, r: f32, rgba: *const f32, thickness: f32);
    pub fn gvui_draw_text(layer: c_int, x: f32, y: f32, rgba: *const f32, text: *const c_char, len: c_int);
}
