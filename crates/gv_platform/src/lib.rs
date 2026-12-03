//! # gv_platform — sokol_app window/loop, input, audio device, web glue
//!
//! **Status: stub.** To implement (docs/ARCHITECTURE.md §10–11, spikes: sokol-rust-build,
//! web-platform):
//! - `run(config, handler)`: sokol_app with init/frame/event/cleanup callbacks forwarding to a
//!   `FrameHandler` trait implemented by gv_engine. Same code native and web (emscripten main
//!   loop owned by sokol_app; never `exit()` inside a callback).
//! - Input: sokol_app events → platform-neutral `InputEvent`s (keys, mouse, touch, wheel,
//!   resize, focus) handed to the engine (which maps them into the deterministic input resource).
//! - Audio device: saudio with a stream callback pulling from a `gv_audio::MixerHandle`-like
//!   closure (CoreAudio thread natively; main thread on web).
//! - Web: `--js-library` glue (`js/gv_platform.js`): fetch-with-Range for gv_assets, IDBFS
//!   mount/sync for gv_persist, URL `?args` → argv, page visibility.
