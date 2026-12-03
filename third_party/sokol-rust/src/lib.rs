//! Automatically generated sokol bindings for Rust

// gravivarg patch: generated bindings are not ours to lint (clippy 1.97 denies
// not_unsafe_ptr_arg_deref in log.rs). See VENDORED.md.
#![allow(clippy::all)]

pub mod app;
/// Enable feature "imgui" to use
#[cfg(feature = "imgui")]
pub mod appimgui;
pub mod audio;
pub mod cmdbuf;
pub mod debugtext;
pub mod fetch;
pub mod framebuffer;
pub mod gfx;
/// Enable feature "imgui" to use
#[cfg(feature = "imgui")]
pub mod gfximgui;
pub mod gl;
pub mod glue;
/// Enable feature "imgui" to use
#[cfg(feature = "imgui")]
pub mod imgui;
pub mod letterbox;
pub mod log;
pub mod shape;
pub mod time;
