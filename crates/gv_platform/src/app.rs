//! sokol_app window + frame loop, identical code natively (Metal) and on the web (WebGL2).
//!
//! [`run`] owns the loop: sokol_app calls back into a [`FrameHandler`] (implemented by
//! gv_engine). Before `handler.init()` the platform sets up sokol_gfx (`sg::setup` with the
//! sokol_glue environment and the engine logger), after `handler.cleanup()` it shuts it down.
//!
//! Lifecycle facts (sokol_app):
//! - Native macOS: `run` never returns. After `cleanup` the process exits with the code set by
//!   [`set_exit_code`] (default 0).
//! - Web: `run` returns immediately; the browser drives frames (requestAnimationFrame). After
//!   `cleanup` the page is notified (`Module.gvExit(code)`), the runtime is never `exit()`ed
//!   from inside a callback (that would abort).
//! - Every handler call is wrapped in `catch_unwind`: a panic is logged (target `platform`),
//!   sets exit code 101 and requests quit instead of aborting inside an `extern "C"` frame.
use crate::input::{InputEvent, RawEvent, kind, map_event};
use sokol::{app as sapp, gfx as sg, glue as sglue};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicBool, AtomicI32, Ordering},
};

/// Implemented by the engine; receives the platform callbacks on the main thread.
pub trait FrameHandler {
    /// Window and GPU device (sokol_gfx) are ready.
    fn init(&mut self);
    /// Once per displayed frame. `dt`: seconds since the previous frame (sokol's filtered frame
    /// duration; vsync-locked natively).
    fn frame(&mut self, dt: f64);
    /// One input/window event. Called between frames.
    fn event(&mut self, ev: &InputEvent);
    /// Before sokol_gfx and the window go away. Release GPU resources here.
    fn cleanup(&mut self);
}

/// Window / canvas configuration for [`run`].
#[derive(Clone, Debug)]
pub struct WindowConfig {
    pub title: String,
    /// Initial size in window points (native) — the canvas follows its CSS size on the web.
    pub width: i32,
    pub height: i32,
    /// Render at the display's pixel density (Retina / devicePixelRatio).
    pub high_dpi: bool,
    /// MSAA samples of the swapchain (1 = off).
    pub sample_count: i32,
    /// 1 = vsync. (macOS Metal is always display-synced.)
    pub swap_interval: i32,
    pub fullscreen: bool,
    /// Clipboard support (Cmd/Ctrl+V → [`InputEvent::ClipboardPasted`], [`set_clipboard`]).
    pub enable_clipboard: bool,
    pub clipboard_size: i32,
    /// Drag & drop of files onto the window/canvas → [`InputEvent::FilesDropped`].
    pub enable_dragndrop: bool,
    pub max_dropped_files: i32,
    /// Web: CSS selector of the canvas (default `#canvas`).
    pub canvas_selector: String,
}

impl Default for WindowConfig {
    fn default() -> Self {
        WindowConfig {
            title: "gravivarg".into(),
            width: 1280,
            height: 720,
            high_dpi: true,
            sample_count: 4,
            swap_interval: 1,
            fullscreen: false,
            enable_clipboard: true,
            clipboard_size: 64 * 1024,
            enable_dragndrop: true,
            max_dropped_files: 8,
            canvas_selector: "#canvas".into(),
        }
    }
}

struct State {
    handler: Box<dyn FrameHandler>,
    inited: bool,
}

static RUNNING: AtomicBool = AtomicBool::new(false);
static EXIT_CODE: AtomicI32 = AtomicI32::new(0);
static HANDLER_PANICKED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "emscripten")]
thread_local! {
    /// The live state, for JS-originated callbacks (visibility). Web is single-threaded.
    static WEB_STATE: std::cell::Cell<*mut State> = const { std::cell::Cell::new(std::ptr::null_mut()) };
}

fn panic_msg(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic".into())
}

/// Run `f` guarding against panics crossing the `extern "C"` boundary.
fn guarded(what: &str, f: impl FnOnce()) {
    if let Err(p) = catch_unwind(AssertUnwindSafe(f)) {
        log::error!(target: "platform", "{what} panicked: {}; quitting with exit code 101", panic_msg(p.as_ref()));
        HANDLER_PANICKED.store(true, Ordering::SeqCst);
        EXIT_CODE.store(101, Ordering::SeqCst);
        if sapp::isvalid() {
            sapp::request_quit();
        }
    }
}

extern "C" fn init_cb(user_data: *mut c_void) {
    // SAFETY: user_data is the Box<State> leaked by `run`, alive until cleanup_cb.
    let state = unsafe { &mut *(user_data as *mut State) };
    sg::setup(&sg::Desc {
        environment: sglue::environment(),
        logger: sg::Logger { func: Some(sokol_logger), ..Default::default() },
        // Pools sized for gv_gfx (mesh cache, instance buffers, shadow/offscreen targets); keep in
        // sync with gv_gfx::headless's desc. sokol's defaults (128 buffers) run out with ~60 meshes.
        buffer_pool_size: 4096,
        image_pool_size: 256,
        view_pool_size: 512,
        sampler_pool_size: 32,
        shader_pool_size: 32,
        pipeline_pool_size: 128,
        ..Default::default()
    });
    if !sg::isvalid() {
        log::error!(target: "platform", "sokol_gfx setup failed (see sokol log above)");
    }
    log::info!(
        target: "platform",
        "window ready: {}x{} px (dpi scale {}), backend {:?}, {} samples",
        sapp::width(),
        sapp::height(),
        sapp::dpi_scale(),
        sg::query_backend(),
        sapp::sample_count()
    );
    #[cfg(target_os = "emscripten")]
    {
        WEB_STATE.with(|s| s.set(state as *mut State));
        crate::web::init_page_hooks();
    }
    guarded("FrameHandler::init", || state.handler.init());
    state.inited = true;
}

extern "C" fn frame_cb(user_data: *mut c_void) {
    // SAFETY: see init_cb.
    let state = unsafe { &mut *(user_data as *mut State) };
    if HANDLER_PANICKED.load(Ordering::Relaxed) || !state.inited {
        return;
    }
    let dt = sapp::frame_duration();
    guarded("FrameHandler::frame", || state.handler.frame(dt));
}

extern "C" fn event_cb(ev: *const sapp::Event, user_data: *mut c_void) {
    // SAFETY: see init_cb; `ev` is valid for the duration of the callback.
    let state = unsafe { &mut *(user_data as *mut State) };
    if HANDLER_PANICKED.load(Ordering::Relaxed) || !state.inited {
        return;
    }
    // SAFETY: sokol passes a valid event pointer.
    let mut raw = unsafe { RawEvent::from_sokol(ev) };
    match raw.kind {
        kind::CLIPBOARD_PASTED => raw.clipboard = clipboard().unwrap_or_default(),
        kind::FILES_DROPPED => raw.dropped = dropped_files(),
        _ => {}
    }
    if let Some(e) = map_event(&raw, sapp::dpi_scale()) {
        guarded("FrameHandler::event", || state.handler.event(&e));
    }
}

extern "C" fn cleanup_cb(user_data: *mut c_void) {
    // SAFETY: reclaim the Box leaked by `run`; sokol never calls back after cleanup.
    let mut state = unsafe { Box::from_raw(user_data as *mut State) };
    #[cfg(target_os = "emscripten")]
    WEB_STATE.with(|s| s.set(std::ptr::null_mut()));
    if state.inited {
        guarded("FrameHandler::cleanup", || state.handler.cleanup());
    }
    drop(state);
    sg::shutdown();
    RUNNING.store(false, Ordering::SeqCst);
    let code = EXIT_CODE.load(Ordering::SeqCst);
    log::info!(target: "platform", "window closed (exit code {code})");
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
    }
    #[cfg(target_os = "emscripten")]
    crate::web::notify_exit(code);
    #[cfg(not(target_os = "emscripten"))]
    std::process::exit(code);
}

/// Called from JS (web) when page visibility changes; forwards to the handler as an event.
#[cfg(target_os = "emscripten")]
pub(crate) fn dispatch_visibility(visible: bool) {
    let ptr = WEB_STATE.with(|s| s.get());
    if ptr.is_null() || HANDLER_PANICKED.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: pointer is set in init_cb and cleared in cleanup_cb; single-threaded web.
    let state = unsafe { &mut *ptr };
    let ev = InputEvent::VisibilityChanged { visible };
    guarded("FrameHandler::event", || state.handler.event(&ev));
}

/// Open the window and run the frame loop. See the module docs for platform differences:
/// natively this never returns (the process exits after `cleanup`), on the web it returns
/// immediately. Calling it twice is an error (logged; the second call returns).
pub fn run(cfg: WindowConfig, handler: Box<dyn FrameHandler>) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        log::error!(target: "platform", "gv_platform::run called while a window is already running; ignored");
        return;
    }
    // sokol copies both strings into its own state, but leaking two tiny strings once is the
    // simplest way to make lifetime questions moot on every platform.
    let title: &'static CStr = Box::leak(cstring(&cfg.title).into_boxed_c_str());
    let canvas: &'static CStr = Box::leak(cstring(&cfg.canvas_selector).into_boxed_c_str());
    let state = Box::into_raw(Box::new(State { handler, inited: false }));
    let mut desc = sapp::Desc {
        init_userdata_cb: Some(init_cb),
        frame_userdata_cb: Some(frame_cb),
        cleanup_userdata_cb: Some(cleanup_cb),
        event_userdata_cb: Some(event_cb),
        user_data: state as *mut c_void,
        width: cfg.width,
        height: cfg.height,
        sample_count: cfg.sample_count.max(1),
        swap_interval: cfg.swap_interval.max(1),
        high_dpi: cfg.high_dpi,
        fullscreen: cfg.fullscreen,
        window_title: title.as_ptr(),
        enable_clipboard: cfg.enable_clipboard,
        clipboard_size: cfg.clipboard_size.max(1024),
        enable_dragndrop: cfg.enable_dragndrop,
        max_dropped_files: cfg.max_dropped_files.max(1),
        icon: sapp::IconDesc { sokol_default: true, ..Default::default() },
        logger: sapp::Logger { func: Some(sokol_logger), ..Default::default() },
        ..Default::default()
    };
    desc.html5.canvas_selector = canvas.as_ptr();
    desc.html5.bubble_key_events = false;
    sapp::run(&desc);
}

fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// sokol log callback → the engine log (`log` crate, targets `sokol.sapp`, `sokol.sg`,
/// `sokol.saudio` ...), so agents see sokol messages in `log.tail`. Level 0 (panic) aborts,
/// as sokol requires.
pub extern "C" fn sokol_logger(
    tag: *const c_char,
    log_level: u32,
    log_item: u32,
    message: *const c_char,
    line_nr: u32,
    _filename: *const c_char,
    _user_data: *mut c_void,
) {
    let s = |p: *const c_char| {
        if p.is_null() {
            String::new()
        } else {
            // SAFETY: sokol passes NUL-terminated strings (or null).
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    };
    let tag = s(tag);
    let msg = s(message);
    let target = format!("sokol.{}", if tag.is_empty() { "?" } else { &tag });
    let text = if msg.is_empty() {
        format!("log item {log_item} (line {line_nr})")
    } else {
        format!("{} (item {log_item}, line {line_nr})", msg.trim())
    };
    match log_level {
        0 => {
            log::error!(target: &target, "PANIC: {text}");
            eprintln!("[sokol {tag}] PANIC: {text}; aborting");
            std::process::abort();
        }
        1 => log::error!(target: &target, "{text}"),
        2 => log::warn!(target: &target, "{text}"),
        _ => log::info!(target: &target, "{text}"),
    }
}

// ------------------------------------------------------------------------------------------ queries

/// True while the sokol_app window exists (between init and cleanup).
pub fn window_running() -> bool {
    sapp::isvalid()
}

/// Ask the window to close at the end of this frame. Handlers get [`InputEvent::QuitRequested`]
/// first and may veto with [`cancel_quit`]. No-op when no window is running.
pub fn request_quit() {
    if sapp::isvalid() {
        sapp::request_quit();
    }
}

/// Veto a pending quit request (call while handling [`InputEvent::QuitRequested`]).
pub fn cancel_quit() {
    if sapp::isvalid() {
        sapp::cancel_quit();
    }
}

/// Exit code used when the window closes (native: process exit code; web: passed to
/// `Module.gvExit`). Default 0.
pub fn set_exit_code(code: i32) {
    EXIT_CODE.store(code, Ordering::SeqCst);
}
pub fn exit_code() -> i32 {
    EXIT_CODE.load(Ordering::SeqCst)
}

/// The sokol_gfx swapchain of the window for this frame (pass to `gv_gfx::Gfx::render_to_swapchain`).
pub fn swapchain() -> sg::Swapchain {
    sglue::swapchain()
}

/// Framebuffer size in pixels (0,0 without a window).
pub fn framebuffer_size() -> [i32; 2] {
    if sapp::isvalid() { [sapp::width(), sapp::height()] } else { [0, 0] }
}

/// Framebuffer pixels per window point (2.0 on Retina with `high_dpi`).
pub fn dpi_scale() -> f32 {
    if sapp::isvalid() { sapp::dpi_scale() } else { 1.0 }
}

/// Frames rendered since the window opened.
pub fn frame_count() -> u64 {
    if sapp::isvalid() { sapp::frame_count() } else { 0 }
}

pub fn set_window_title(title: &str) {
    if sapp::isvalid() {
        let c = cstring(title);
        // SAFETY: valid NUL-terminated string; sokol copies it.
        unsafe { sapp::ffi::sapp_set_window_title(c.as_ptr()) };
    }
}

pub fn toggle_fullscreen() {
    if sapp::isvalid() {
        sapp::toggle_fullscreen();
    }
}

pub fn show_mouse(show: bool) {
    if sapp::isvalid() {
        sapp::show_mouse(show);
    }
}

/// Copy text to the system clipboard (needs `WindowConfig::enable_clipboard`). Web: only
/// effective inside a user-input event handler (browser rule).
pub fn set_clipboard(text: &str) {
    if sapp::isvalid() {
        let c = cstring(text);
        // SAFETY: valid NUL-terminated string; sokol copies it.
        unsafe { sapp::ffi::sapp_set_clipboard_string(c.as_ptr()) };
    }
}

/// Current clipboard text as last seen by sokol (native: system clipboard; web: last paste).
pub fn clipboard() -> Option<String> {
    if !sapp::isvalid() {
        return None;
    }
    // SAFETY: sokol returns a pointer into its own NUL-terminated buffer (or null).
    let p = unsafe { sapp::ffi::sapp_get_clipboard_string() };
    if p.is_null() {
        return None;
    }
    // SAFETY: non-null, NUL-terminated (see above).
    Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

fn dropped_files() -> Vec<String> {
    let n = sapp::get_num_dropped_files().max(0);
    (0..n)
        .filter_map(|i| {
            // SAFETY: index in range; sokol returns a NUL-terminated path (or null).
            let p = unsafe { sapp::ffi::sapp_get_dropped_file_path(i) };
            // SAFETY: non-null, NUL-terminated.
            (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
        })
        .collect()
}
