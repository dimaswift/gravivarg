# Platform (gv_platform)

## Purpose

gv_platform is the only crate besides gv_gfx that touches sokol. It hides sokol_app and
sokol_audio behind a small, platform-neutral API, and the same code runs natively
(macOS, Metal, CoreAudio) and on the web (wasm32-unknown-emscripten, WebGL2, WebAudio):

| Piece | What it does |
|---|---|
| `run(WindowConfig, Box<dyn FrameHandler>)` | Opens the sokol_app window or canvas and calls `init` / `frame(dt)` / `event(&InputEvent)` / `cleanup` on the main thread. It runs `sg::setup` (sokol_glue environment and the engine logger) before `init`, and `sg::shutdown` after `cleanup`. |
| `input` | `InputEvent` covers keys, chars, mouse, wheel, touch, resize, focus, iconify, suspend, page visibility, quit requests, clipboard and dropped files. Keys and buttons have stable names, and positions come both as framebuffer pixels and normalized 0..1 (high-DPI aware). |
| `audio::AudioDevice` | A sokol_audio stream callback that pulls interleaved f32 samples from a render closure. |
| `web` | Turns URL `?k=v` into `--k=v` args, reports page visibility, calls the page-shell hooks (status, progress, ready, error, exit) and runs a windowless browser main loop. Every function exists natively as a no-op, so callers never need `cfg`. |
| `web_link_args.rs` | The emscripten link flags every wasm artifact that links sokol needs, in one place. |

The crate has no ECS types and no API methods. gv_engine owns all of that (see
[engine.md](engine.md)). gv_platform only translates OS and browser facts into plain Rust values.

## Public surface

```rust
pub trait FrameHandler { fn init(&mut self); fn frame(&mut self, dt: f64); fn event(&mut self, ev: &InputEvent); fn cleanup(&mut self); }
pub struct WindowConfig { title, width, height, high_dpi, sample_count, swap_interval, fullscreen,
                          enable_clipboard, clipboard_size, enable_dragndrop, max_dropped_files, canvas_selector }
pub fn run(cfg: WindowConfig, handler: Box<dyn FrameHandler>);
pub fn request_quit(); cancel_quit(); set_exit_code(i32); exit_code() -> i32; window_running() -> bool;
pub fn swapchain() -> Swapchain; framebuffer_size() -> [i32; 2]; dpi_scale() -> f32; frame_count() -> u64;
pub fn set_window_title(&str); toggle_fullscreen(); show_mouse(bool); set_clipboard(&str); clipboard() -> Option<String>;
pub const IS_WEB: bool; pub const JS_LIBRARY: &str;

input:  InputEvent, Key (from_name / name / names / similar), MouseButton, Modifiers, TouchPhase, TouchPoint,
        RawEvent + map_event(raw, dpi_scale)  (pure mapping from sokol's event, tested without a window)
audio:  AudioDevice::start(rate, channels, render) -> Result<AudioDevice, String>;
        sample_rate / channels / buffer_frames / suspended / backend / stats() / stop()
web:    args(), url_args(), parse_query_args(q), url_query(), page_visible(), set_status(&str), set_progress(f32),
        notify_ready(), report_error(&str), notify_exit(i32), main_loop(FnMut() -> bool),
        import_node_env() -> Vec<String>, parse_env_block(&str)
```

### Lifecycle facts

- **Native:** `run` never returns, because sokol_app owns the loop. After `handler.cleanup()` the
  platform shuts sokol_gfx down and the process exits with the code from `set_exit_code`
  (default 0). A user closing the window raises `InputEvent::QuitRequested`. The handler may
  veto it with `cancel_quit()`.
- **Web:** `run` returns at once and the browser drives frames through requestAnimationFrame.
  After `cleanup` the page gets `Module.gvExit(code)` on a fresh task. Calling `exit()` inside a
  Rust callback would throw through Rust frames and abort, so it is never done.
- Every handler call runs inside `catch_unwind`. A panic is logged (target `platform`), sets
  exit code 101 and requests quit instead of unwinding into an `extern "C"` frame.
- **Release web builds abort on panic.** The `web-size` profile (`cargo xtask web --release`,
  gv-mcp `engine_launch {mode: "web", release: true}`) sets `panic = "abort"`: unwinding would
  cost +15% wasm (4.91 → 5.63 MB raw, 1.44 → 1.57 MB brotli). There `catch_unwind` catches
  nothing, so any panic (in a handler, a system or an API method) kills the wasm instance:
  no `last_panic`, no PANIC 1005, no exit code 101. The page shell reports
  `window.gravivarg.status = "aborted"` (exit code 134) and closes its control sockets with code
  4011. `engine.mode` reports `panic: "abort"` (else `"unwind"`). Debug with `web-dev`, which
  unwinds through wasm exceptions like native builds.

### Input mapping

- **Key names** are stable lowercase names: `"a"`, `"1"`, `"space"`, `"left_shift"`, `"f5"`,
  `"kp_enter"`. `Key::from_name` also accepts aliases (`esc`, `return`, `ctrl`, `cmd`,
  `arrow_left`), web `KeyboardEvent.code` style (`KeyA`, `Digit1`, `ArrowLeft`) and single
  characters, all case-insensitive. `Key::similar` feeds "did you mean" hints. Keys and buttons
  serialize by name.
- **Mouse positions** come as framebuffer pixels with a top-left origin, plus a normalized
  `norm = pos / framebuffer` value. A zero-sized framebuffer never divides by zero.
- **Wheel:** +y means scroll up.
- **Touch:** each event carries the full touch list, with a `changed` flag per point.
- **`Resized`** is sent once before the first frame and again on every change.
- **`VisibilityChanged`** is web-only. It comes from a `visibilitychange` listener installed
  when the window starts.
- **Web DPR changes:** sokol_app recomputes the canvas backing size and `dpi_scale` only on
  a window `resize`. A `devicePixelRatio` change alone (window dragged to a monitor with a
  different scale, zoom that keeps the CSS size) fires none, so `gv_platform.js` dispatches a
  synthetic `resize` when the ratio changes. It learns of the change from
  `matchMedia("(resolution: <dpr>dppx)")`, re-armed after every change, and from a 500 ms
  poll for browsers that never fire that query (headless Chrome's device emulation). The
  canvas then follows the new ratio, and a `Resized` event follows.

### Audio device

- `AudioDevice::start(48000, 2, move |out, ch| mixer.render(out, ch))` opens the default
  output. The render closure runs on the **CoreAudio thread** natively. On the web it runs on
  the **browser main thread**, from a ScriptProcessorNode between frames.
- The closure must be real-time safe: no locks, allocation or logging.
- A panicking closure is caught once. The device then outputs silence and `stats().panics`
  counts it.
- **Browsers** start audio suspended until a user gesture. sokol_audio resumes it on the first
  click, touch or key, and `suspended()` reports the state in the meantime.
- Only one device can be open, because sokol_audio is a global singleton.
- On the web, dropping the device first unhooks the ScriptProcessorNode handler
  (`gv_platform_audio_detach`), then shuts sokol_audio down. Otherwise an `audioprocess` event
  the browser had already queued would pull into sokol's freed buffer, which aborts debug builds.
  `web/smoke.mjs --query=?exit-after=1` covers this.

### Web glue (`js/gv_platform.js`)

- It is linked with `--js-library`.
- It provides URL query access, page visibility and the `Module.gv*` page hooks. The hooks are
  optional, so the same build runs under node (tests, `--mode=nogpu`) with no `document`.
- **Node environment.** Emscripten gives the program its own fixed environment, not node's.
  `web::import_node_env()` copies node's `GV_*` variables (names `GV_[A-Z0-9_]+`, through
  `gv_platform_node_env`) into `std::env`, keeping any variable that is already set, and
  returns the names it set. It is a no-op natively and in a browser. apps/gravivarg calls it
  first thing in `main`, so `GV_CONTROL_TOKEN` (and every other `GV_*` setting) works under node
  as natively: gv-mcp passes the token there instead of in argv.
- Conventions for every engine JS library are written at the top of the file:
  - JS calls into Rust go through `#[no_mangle] extern "C"` exports listed in `__deps`.
  - Never cache `HEAPU8` across a call into wasm.
  - Defer `exit`.

### Link flags (`web_link_args.rs`)

`cargo:rustc-link-arg` from a dependency's build script never reaches the final binary. So
every package that produces a wasm artifact linking sokol `include!`s this file from its own
`build.rs` and calls `gv_web_link_args(root, for_node_tests)`. Those packages are gv_platform,
gv_engine and apps/gravivarg. The function emits:

- `-sMIN_WEBGL_VERSION=2 -sMAX_WEBGL_VERSION=2`
- `-sDEFAULT_LIBRARY_FUNCS_TO_INCLUDE=$withStackSave,$stringToUTF8OnStack,$findCanvasEventTarget`
  (sokol's `EM_JS_DEPS` sit inside an rlib and emcc sees them too late)
- `-lidbfs.js`, used by gv_persist
- `-lnodefs.js`, only for node-run test binaries
- `--js-library=<file>` for **every** `crates/*/js/*.js`, sorted. To add browser glue to a
  crate, create `crates/<crate>/js/<name>.js` and it is linked automatically.

## Components / resources / API / stages

None, since this layer has no ECS. gv_engine turns `InputEvent`s into the deterministic
`input.State` resource and owns the frame loop.

## Determinism

gv_platform delivers events and frame times, and these are inherently non-deterministic. Nothing
here reaches the simulation directly:

- Events go into gv_engine's pending queue and are folded in at tick boundaries.
- `dt` only feeds the fixed-step accumulator.
- Audio output never feeds back into the simulation.

## Measured

All measurements are on an Apple Silicon Mac, macOS 26, with a debug build unless noted.

- **Windowed** `gravivarg --exit-after=2`: Metal, 125–126 ticks in 143–200 frames over 2 s (the frame count follows display refresh), exit code 0.
- **Audio device:** CoreAudio at 48 kHz, 2 channels, 2048 frames per buffer (42.7 ms).
- **Web:** WebGL2 (sokol backend `Gles3`). Audio is `webaudio`, suspended until the first gesture.
- **Startup:** about 1.1 s from navigation to the sandbox banner (debug build, 8.2 MB wasm,
  local server, `node web/smoke.mjs`).

## Tests

```
cargo test  -p gv_platform        # 12 tests: key names/aliases/serde, event mapping (keys, mouse, wheel,
                                  #   chars, touch, resize, lifecycle, zero framebuffer), URL args, no-op hooks,
                                  #   the node env block (GV_* names only)
cargo wtest -p gv_platform        # 11 of them under node (native_web_hooks_are_harmless is native-only);
                                  #   node_env_reaches_std_env sets process.env.GV_* and reads it back
```

The window and the device are exercised end to end by `cargo run -p gravivarg -- --exit-after=2`
natively and by `node web/smoke.mjs` in headless Chrome (see [engine.md](engine.md)).

## Known limits

- The web audio path uses sokol_audio's ScriptProcessorNode, which is deprecated but universally
  supported. An AudioWorklet would need threads or a SharedArrayBuffer.
- Web audio renders on the main thread, so a long frame can underrun it. The 2048-frame buffer
  hides about 40 ms.
- Clipboard and dropped files are reported as events but not yet mapped into `input.State`.
- On the web, dropped files give names only.
- There is one window and one audio device per process, because sokol_app and sokol_audio are
  singletons.
- `run` cannot be called twice in one process.
