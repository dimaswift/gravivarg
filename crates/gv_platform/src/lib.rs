//! # gv_platform — sokol_app window/loop, input, audio device, web glue
//!
//! The only crate besides gv_gfx that touches sokol. Same code natively (macOS/Metal) and on
//! the web (wasm32-unknown-emscripten/WebGL2). See docs/systems/platform.md.
//!
//! - [`run`] + [`FrameHandler`]: the sokol_app window and frame loop. The platform performs
//!   `sg::setup` (sokol_glue environment + engine logger) before `handler.init()` and
//!   `sg::shutdown` after `handler.cleanup()`. Natively `run` never returns (the process exits
//!   with [`set_exit_code`]'s code); on the web it returns immediately.
//! - [`input`]: platform-neutral [`InputEvent`]s with stable key/button names, high-DPI aware
//!   pixel + normalized coordinates, touch, resize, focus, visibility, quit-requested.
//! - [`audio::AudioDevice`]: sokol_audio stream callback driving a render closure (CoreAudio
//!   thread natively, browser main thread on the web).
//! - [`web`]: URL `?k=v` → `--k=v` args, page visibility, loading/error/exit hooks for the
//!   page shell, a windowless browser main loop. No-ops natively.
//!
//! Web linking: every wasm artifact that links this crate needs the flags from
//! `web_link_args.rs` (WebGL2, sokol EM_JS deps, `--js-library js/gv_platform.js`, ...);
//! `apps/gravivarg/build.rs` and the build scripts of crates whose tests link it `include!` it.
mod app;
pub mod audio;
pub mod input;
pub mod web;

pub use app::{
    FrameHandler, WindowConfig, cancel_quit, clipboard, dpi_scale, exit_code, frame_count, framebuffer_size, request_quit, run,
    set_clipboard, set_exit_code, set_window_title, show_mouse, sokol_logger, swapchain, toggle_fullscreen, window_running,
};
pub use input::{InputEvent, Key, Modifiers, MouseButton, TouchPhase, TouchPoint};
/// sokol_gfx swapchain type returned by [`swapchain`] (re-exported so callers need no sokol dep).
pub use sokol::gfx::Swapchain;

/// True when compiled for the browser (wasm32-unknown-emscripten).
pub const IS_WEB: bool = cfg!(target_os = "emscripten");

/// Path of this crate's JS library (for build scripts and docs).
pub const JS_LIBRARY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/js/gv_platform.js");
