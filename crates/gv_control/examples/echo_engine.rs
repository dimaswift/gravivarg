//! echo_engine — a minimal engine for testing the control plane without gv_engine.
//!
//! A gv_core `App` with a tiny deterministic plugin, driven by a `gv_control::Hub`: real-time
//! 60 Hz ticking, requests served every ~1 ms between frames (`Hub::pump_until`).
//!
//! ```text
//! cargo run -p gv_control --example echo_engine -- --control=auto            # attach to gv-mcp
//! cargo run -p gv_control --example echo_engine -- --control=ws://127.0.0.1:47800/engine --control-token=T
//! cargo run -p gv_control --example echo_engine -- --ticks=600 --print-hash  # no control; print state hash
//! # web/node: cargo build -p gv_control --example echo_engine --target wasm32-unknown-emscripten
//! #           node target/wasm32-unknown-emscripten/debug/examples/echo_engine.js --control=ws://... --control-token=T
//! ```
//! Extra API (besides gv_core's and control.*):
//! - `test.echo {value}`                      → `{value, tick}`
//! - `test.later {frames, value?, fail?}`     → deferred; replies after N frames
//! - `test.spam {count, level?}`              → emits N log records (push/rate-limit tests)
//! - `render.screenshot {width?, height?}`    → deferred; a generated PNG `{png_base64, width, height, tick}`
//!
//! Accepts and reports `--mode=<m>` (like the real engine) and `--paused`.
use base64::Engine as _;
use gv_control::{ControlConfig, Hub};
use gv_core::{ApiError, App, Component, JsonSchema, Plugin, ReplyToken, Stage, Transform2D, json, spec};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Spin {
    /// Angular speed in rad/s.
    speed: f32,
}
impl Component for Spin {
    const NAME: &'static str = "echo.Spin";
}

#[derive(Default)]
struct Deferred {
    later: Vec<(ReplyToken, u32, Value, bool)>,
    shots: Vec<(ReplyToken, u32, u32)>,
    frames: u64,
    mode: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EchoParams {
    /// Any JSON value; returned unchanged.
    #[serde(default)]
    value: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LaterParams {
    /// Frames to wait before replying (1..=600, default 3).
    #[serde(default = "three")]
    frames: u32,
    /// Returned in the reply.
    #[serde(default)]
    value: Value,
    /// Reply with an error instead of a result.
    #[serde(default)]
    fail: bool,
}
fn three() -> u32 {
    3
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpamParams {
    /// Number of log records to emit (max 100000).
    count: u32,
    /// error|warn|info|debug (default info).
    #[serde(default = "info")]
    level: String,
}
fn info() -> String {
    "info".into()
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShotParams {
    /// Width in pixels (8..=1920, default 320).
    #[serde(default = "w320")]
    width: u32,
    /// Height in pixels (8..=1080, default 180).
    #[serde(default = "h180")]
    height: u32,
}
fn w320() -> u32 {
    320
}
fn h180() -> u32 {
    180
}

struct EchoPlugin {
    mode: String,
}

impl Plugin for EchoPlugin {
    fn name(&self) -> &'static str {
        "echo"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Spin>("Spins core.Transform2D.rot at `speed` rad/s (echo engine test component)");
        app.world.insert_runtime(Deferred { mode: self.mode.clone(), ..Default::default() });
        app.add_system(Stage::Tick, "echo.spin", 200, |app| {
            let dt = app.world.resource::<gv_core::Time>().dt;
            let spins = app.world.store::<Spin>();
            let mut tr = app.world.store_mut::<Transform2D>();
            for (e, s) in spins.iter() {
                if let Some(t) = tr.get_mut(e) {
                    t.rot += s.speed * dt;
                }
            }
        });
        // Completes deferred replies once per frame (stands in for the renderer).
        app.add_system(Stage::Frame, "echo.complete_deferred", 0, complete_deferred);

        app.api.add(
            "test.echo",
            spec("test", "Return `value` unchanged (round-trip tests)").example(json!({"value": 42})),
            |app, p: EchoParams| Ok(json!({"value": p.value, "tick": app.world.tick})),
        );
        app.api.add_deferred(
            "test.later",
            spec("test", "Deferred reply after N frames (tests deferred matching)").example(json!({"frames": 3, "value": "hi"})),
            |app, p: LaterParams, tok| {
                if !(1..=600).contains(&p.frames) {
                    return Err(ApiError::invalid("frames must be within 1..=600").hint("use a small frame count, e.g. 3"));
                }
                app.world.runtime_mut::<Deferred>().expect("echo plugin state").later.push((tok, p.frames, p.value, p.fail));
                Ok(())
            },
        );
        app.api.add(
            "test.spam",
            spec("test", "Emit N log records (log push / rate-limit tests)").example(json!({"count": 100})),
            |app, p: SpamParams| {
                if p.count > 100_000 {
                    return Err(ApiError::invalid("count must be <= 100000").hint("call test.spam repeatedly"));
                }
                let lvl = gv_core::log::parse_level(&p.level)
                    .ok_or_else(|| ApiError::invalid("level must be error|warn|info|debug").hint("e.g. \"warn\""))?;
                for i in 0..p.count {
                    log::log!(target: "echo", lvl, "spam {i}/{}", p.count);
                }
                Ok(json!({"emitted": p.count, "cursor": gv_core::log::cursor(), "tick": app.world.tick}))
            },
        );
        app.api.add_deferred(
            "render.screenshot",
            spec("render", "Fake screenshot: a generated PNG after the next frame").example(json!({"width": 160, "height": 90})),
            |app, p: ShotParams, tok| {
                if !(8..=1920).contains(&p.width) || !(8..=1080).contains(&p.height) {
                    return Err(
                        ApiError::invalid("width must be 8..=1920 and height 8..=1080").hint("e.g. {\"width\": 320, \"height\": 180}")
                    );
                }
                app.world.runtime_mut::<Deferred>().expect("echo plugin state").shots.push((tok, p.width, p.height));
                Ok(())
            },
        );
        app.api.add("echo.mode", spec("echo", "The --mode this echo engine was started with"), |app, _: NoParams| {
            Ok(json!({"mode": app.world.runtime::<Deferred>().map(|d| d.mode.clone())}))
        });
    }
}

fn complete_deferred(app: &mut App) {
    let tick = app.world.tick;
    let (done, shots) = {
        let Some(mut d) = app.world.runtime_mut::<Deferred>() else { return };
        d.frames += 1;
        let mut done = Vec::new();
        d.later.retain_mut(|(tok, left, value, fail)| {
            *left -= 1;
            if *left == 0 {
                done.push((*tok, value.clone(), *fail));
                false
            } else {
                true
            }
        });
        (done, std::mem::take(&mut d.shots))
    };
    for (tok, value, fail) in done {
        let r = if fail {
            Err(ApiError::bad_state("test.later failed on request").hint("this error was requested with fail=true"))
        } else {
            Ok(json!({"value": value, "tick": tick}))
        };
        app.api.complete(tok, r);
    }
    for (tok, w, h) in shots {
        let png = gradient_png(w, h, tick);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        app.api.complete(tok, Ok(json!({"png_base64": b64, "width": w, "height": h, "tick": tick, "format": "png"})));
    }
}

fn gradient_png(w: u32, h: u32, tick: u64) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    let shift = (tick % 256) as u32;
    for y in 0..h {
        for x in 0..w {
            let checker = ((x / 16) + (y / 16)) % 2 == 0;
            rgba.extend_from_slice(&[((x * 255 / w + shift) % 256) as u8, (y * 255 / h) as u8, if checker { 200 } else { 40 }, 255]);
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().expect("png header");
    wr.write_image_data(&rgba).expect("png data");
    wr.finish().expect("png finish");
    out
}

fn build_app(args: &[String]) -> App {
    let mode = args.iter().find_map(|a| a.strip_prefix("--mode=")).unwrap_or("nogpu").to_string();
    let mut app = App::new();
    app.add_plugin(EchoPlugin { mode });
    app.seed(7);
    for i in 0..3 {
        app.call(
            "entity.spawn",
            json!({"name": format!("spinner{i}"), "components": {"core.Transform2D": {"pos": [i as f32, 0.0]}, "echo.Spin": {"speed": 1.0 + i as f32}}}),
        )
        .expect("spawn spinner");
    }
    if args.iter().any(|a| a == "--paused") {
        app.control.paused = true;
    }
    app
}

fn config(args: &[String]) -> ControlConfig {
    let mut cfg = ControlConfig::from_env_and_args(args);
    if !args.iter().any(|a| a.starts_with("--control-name")) && std::env::var("GV_CONTROL_NAME").is_err() {
        cfg.client_name = "echo-engine".into();
    }
    cfg
}

/// `--ticks=N --print-hash`: step without control and print `hash=<hex>` (parity checks).
fn batch_mode(args: &[String], app: &mut App) -> bool {
    let Some(n) = args.iter().find_map(|a| a.strip_prefix("--ticks=")).and_then(|n| n.parse::<u64>().ok()) else { return false };
    app.step(n);
    if args.iter().any(|a| a == "--print-hash") {
        println!("hash={}", app.state_hash_hex());
    }
    true
}

#[cfg(not(target_os = "emscripten"))]
fn main() {
    use std::time::{Duration, Instant};
    let args: Vec<String> = std::env::args().collect();
    let mut app = build_app(&args);
    if batch_mode(&args, &mut app) {
        return;
    }
    let mut hub = Hub::start(config(&args));
    if !hub.enabled() {
        eprintln!("echo_engine: control plane disabled; pass --control=auto or --control=ws://127.0.0.1:<port>/engine --control-token=<t>");
    }
    let frame = Duration::from_secs_f64(1.0 / 60.0);
    let mut last = Instant::now();
    let mut next = last + frame;
    loop {
        hub.pump(&mut app);
        let now = Instant::now();
        if now >= next {
            app.update((now - last).as_secs_f64());
            last = now;
            next += frame;
            if next < now {
                next = now + frame;
            }
        }
        if hub.quit_requested() {
            break;
        }
        // Serve requests as they arrive, waking at least every ~1 ms.
        hub.pump_until(&mut app, (Instant::now() + Duration::from_millis(1)).min(next));
    }
    log::info!(target: "echo", "quitting at tick {}", app.world.tick);
    hub.pump(&mut app);
    hub.shutdown();
}

#[cfg(target_os = "emscripten")]
mod web {
    use super::*;
    use std::{
        cell::RefCell,
        ffi::{CStr, CString, c_char},
    };

    unsafe extern "C" {
        fn emscripten_set_main_loop(f: extern "C" fn(), fps: i32, simulate_infinite_loop: i32);
        fn emscripten_cancel_main_loop();
        fn emscripten_run_script_string(script: *const c_char) -> *const c_char;
        fn emscripten_get_now() -> f64;
    }

    thread_local! {
        static STATE: RefCell<Option<(App, Hub, f64)>> = const { RefCell::new(None) };
    }

    fn js(s: &str) -> String {
        let c = CString::new(s).unwrap_or_default();
        // SAFETY: emscripten returns a NUL-terminated string valid until the next call.
        unsafe { CStr::from_ptr(emscripten_run_script_string(c.as_ptr())).to_string_lossy().into_owned() }
    }

    extern "C" fn frame() {
        let quit = STATE.with(|s| {
            let mut s = s.borrow_mut();
            let Some((app, hub, last)) = s.as_mut() else { return false };
            hub.pump(app);
            // SAFETY: plain clock query.
            let now = unsafe { emscripten_get_now() } / 1000.0;
            app.update((now - *last).max(0.0));
            *last = now;
            hub.pump(app); // deliver deferred replies completed by this frame
            hub.quit_requested()
        });
        if quit {
            STATE.with(|s| {
                if let Some((_, mut hub, _)) = s.borrow_mut().take() {
                    hub.shutdown();
                }
            });
            // SAFETY: stops the loop registered in main; never exit() inside this callback.
            unsafe { emscripten_cancel_main_loop() };
            js("(typeof process!=='undefined') && setTimeout(()=>process.exit(0),100), ''");
        }
    }

    pub fn main() {
        let mut args: Vec<String> = std::env::args().collect();
        // node: env vars are not visible through std::env; read them from process.env.
        for (k, flag) in [("GV_CONTROL_URL", "--control"), ("GV_CONTROL_TOKEN", "--control-token")] {
            let v = js(&format!("(typeof process!=='undefined' && process.env.{k}) || ''"));
            if !v.is_empty() && !args.iter().any(|a| a.starts_with(flag)) {
                args.push(format!("{flag}={v}"));
            }
        }
        let app = build_app(&args);
        let mut cfg = config(&args);
        cfg.client_name = format!("{}-web", cfg.client_name);
        let hub = Hub::start(cfg);
        // SAFETY: plain clock query.
        let now = unsafe { emscripten_get_now() } / 1000.0;
        STATE.with(|s| *s.borrow_mut() = Some((app, hub, now)));
        // SAFETY: registers a static callback; simulate_infinite_loop=1 keeps the runtime alive.
        unsafe { emscripten_set_main_loop(frame, 60, 1) };
    }
}

#[cfg(target_os = "emscripten")]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut app = build_app(&args);
    if batch_mode(&args, &mut app) {
        return;
    }
    web::main();
}
