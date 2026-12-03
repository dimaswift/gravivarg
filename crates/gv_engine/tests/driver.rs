//! The engine driver around the frame loop: log setup, quits served while no frames come, and
//! on-demand rendering of a paused headless engine. Runs natively (`cargo test -p gv_engine`);
//! the process and GPU tests are native/macOS-only, the rest also run as wasm under node.
use gv_control::{ControlConfig, Hub, HubOptions, mem};
use gv_core::json;
use gv_engine::{Engine, EngineConfig, Step, exit};

fn config(args: &[&str]) -> EngineConfig {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    EngineConfig::from_args_and_env(&args, &|_| None).unwrap()
}

/// The engine's hub replaced by an in-memory link the test drives as the bridge.
fn connect(e: &mut Engine) -> mem::MemPeer {
    let (link, peer) = mem::pair();
    e.hub = Hub::with_link(ControlConfig::default(), HubOptions::default(), Box::new(link));
    peer.connect();
    peer
}

fn reply(peer: &mem::MemPeer, id: u64) -> gv_core::Value {
    let msgs = peer.take();
    msgs.into_iter().find(|m| m["id"] == id).unwrap_or_else(|| panic!("no reply {id}"))
}

/// engine-log-off: `--log=off` must silence what is logged while the app is built (the package
/// mount, the simulation preload). Those lines printed because the level was applied after
/// `build_app`. The echo level is process-wide, so the engine runs in a child process: this
/// test binary again, with an env flag. Native only (node runs no child processes).
#[cfg(not(target_os = "emscripten"))]
#[test]
fn log_off_silences_the_startup_lines() {
    const CHILD: &str = "GV_TEST_LOG_LEVEL_CHILD";
    if let Ok(level) = std::env::var(CHILD) {
        let packages = format!("--packages={}", concat!(env!("CARGO_MANIFEST_DIR"), "/../../packages"));
        let mut e = Engine::new(config(&["--mode=nogpu", "--audio=off", &packages, "--scene=none", &format!("--log={level}")]), |_| {});
        let _ = e.frame(1.0 / 60.0);
        e.finish(exit::OK);
        return;
    }
    let run = |level: &str| {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "log_off_silences_the_startup_lines", "--nocapture", "--test-threads=1"])
            .env(CHILD, level)
            .env_remove("GV_LOG")
            .output()
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "child (--log={level}) failed:\n{text}");
        text
    };
    let info = run("info");
    assert!(info.contains("mounted ") && info.contains(" package(s)"), "the child logs the mount at info:\n{info}");
    let off = run("off");
    for line in ["mounted", "preload", "exit 0"] {
        assert!(!off.contains(line), "--log=off printed a `{line}` line:\n{off}");
    }
}

/// engine-quit-hidden: a hidden browser tab gets no frames, so its control link is served by
/// `pump_idle`. A quit served there used to wait for frames that may never come; now it ends
/// the run at once (reply sent, `finish` run, exit code returned for the page).
#[test]
fn quit_served_by_the_idle_pump_finishes_the_run() {
    let mut e = Engine::new(config(&["--mode=nogpu", "--audio=off", "--packages="]), |_| {});
    let peer = connect(&mut e);
    assert_eq!(e.pump_idle(), None, "hello only");
    peer.request(1, "engine.quit", json!({"code": 9}));
    assert_eq!(e.pump_idle(), Some(9));
    assert_eq!(reply(&peer, 1)["result"]["quitting"], true, "the reply went out before the link closed");
    assert_eq!(e.finished(), Some(9));
    // frames that resume see the exit; finish runs once (the window cleanup calls it again)
    assert_eq!(e.frame(1.0 / 60.0), Step::Exit(9));
    assert_eq!(e.finish(exit::OK), 9);
    assert_eq!(e.pump_idle(), None, "nothing is served after the finish");

    // control.quit (what gv-mcp's engine_stop sends) as well
    let mut e = Engine::new(config(&["--mode=nogpu", "--audio=off", "--packages="]), |_| {});
    let peer = connect(&mut e);
    peer.request(1, "control.quit", json!({}));
    assert_eq!(e.pump_idle(), Some(exit::OK));
    assert_eq!(e.frame(1.0 / 60.0), Step::Exit(exit::OK));

    // other requests leave the run alone
    let mut e = Engine::new(config(&["--mode=nogpu", "--audio=off", "--packages="]), |_| {});
    let peer = connect(&mut e);
    peer.request(1, "world.stats", json!({}));
    assert_eq!(e.pump_idle(), None);
    assert!(reply(&peer, 1)["result"].is_object());
    assert_eq!(e.finished(), None);
    assert_eq!(e.frame(1.0 / 60.0), Step::Continue);
}

/// headless-idle-render: a paused real-time headless engine drew the same picture every frame
/// (60 renders a second for nobody). It renders on demand now: after a tick, after control
/// requests, and for screenshots; unpaused it renders every frame as before.
#[cfg(target_os = "macos")]
#[test]
fn paused_headless_engine_renders_on_demand() {
    let cfg = config(&["--mode=headless", "--audio=off", "--packages=", "--paused", "--width=64", "--height=48"]);
    assert!(!cfg.fast());
    let mut e = Engine::new(cfg, |_| {});
    e.start_headless_gpu();
    assert!(e.gfx.is_some(), "headless Metal");
    let peer = connect(&mut e);
    let frames = |e: &Engine| e.app.world.runtime::<gv_render::RendererStatus>().map_or(0, |s| s.frames);
    let run = |e: &mut Engine, n: usize| {
        for _ in 0..n {
            assert_eq!(e.frame(1.0 / 60.0), Step::Continue);
            e.render_headless();
        }
    };
    run(&mut e, 3);
    let first = frames(&e);
    assert!(first >= 1, "the first frame renders");
    run(&mut e, 10);
    assert_eq!(frames(&e), first, "paused with nothing new: no renders");

    peer.request(1, "sim.step", json!({"ticks": 1}));
    run(&mut e, 5);
    assert_eq!(frames(&e), first + 1, "a step renders once");
    peer.request(2, "render.debug", json!({"aabbs": true}));
    run(&mut e, 5);
    assert_eq!(frames(&e), first + 2, "a request renders once");

    // screenshots are answered while paused, without per-frame renders
    peer.request(3, "render.screenshot", json!({"width": 32, "height": 16}));
    run(&mut e, 3);
    let shot = reply(&peer, 3);
    assert_eq!(shot["result"]["width"], 32, "{shot}");

    // running: every frame renders
    peer.request(4, "sim.resume", json!({}));
    run(&mut e, 1);
    let before = frames(&e);
    run(&mut e, 5);
    assert_eq!(frames(&e), before + 5, "unpaused renders every frame");
    e.finish(exit::OK);
}

/// render-debug-physics: `render.debug {"physics": true}` draws the `physics.debug_shapes`
/// outlines in every frame (gv_engine wires the two sibling plugins), so bodies without a
/// render.Visual can be seen; they follow the simulation and go away with the toggle.
#[test]
fn physics_debug_toggle_draws_collider_outlines() {
    let mut e = Engine::new(config(&["--mode=nogpu", "--audio=off", "--packages=", "--paused"]), |_| {});
    let lines = |e: &mut Engine| {
        assert_eq!(e.frame(1.0 / 60.0), Step::Continue);
        e.app.world.runtime::<gv_render::RenderFrame>().unwrap().lines.clone()
    };
    assert!(lines(&mut e).is_empty());
    let spawn = |e: &mut Engine, c: gv_core::Value| e.app.call("entity.spawn", json!({"components": c})).unwrap();
    spawn(
        &mut e,
        json!({"core.Transform2D": {"pos": [0.0, 2.0]}, "physics.RigidBody": {"kind": "dynamic"},
            "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}),
    );
    spawn(
        &mut e,
        json!({"core.Transform2D": {"pos": [0.0, -0.5]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [5.0, 0.5]}}}}),
    );
    e.app.call("sim.step", json!({"ticks": 1})).unwrap(); // the bodies exist in physics from the first tick
    assert!(lines(&mut e).is_empty(), "off by default");

    e.app.call("render.debug", json!({"physics": true})).unwrap();
    let l = lines(&mut e);
    assert_eq!(l.len(), 24 + 1 + 4, "circle (24 segments + a radius line) and box");
    let top = |l: &[gv_render::settings::DebugLine]| l.iter().map(|x| x.a[1].max(x.b[1])).fold(f32::MIN, f32::max);
    let y0 = top(&l);
    assert!((y0 - 2.5).abs() < 0.05, "the ball's top at y = 2.5, got {y0}");
    assert!(l.iter().all(|x| x.a[2] == 0.0 && x.b[2] == 0.0), "outlines lie in the z = 0 plane");

    e.app.call("sim.step", json!({"ticks": 20})).unwrap();
    let y1 = top(&lines(&mut e));
    assert!(y1 < y0 - 0.1, "the outline follows the falling ball: {y0} -> {y1}");

    e.app.call("render.debug", json!({"physics": false})).unwrap();
    assert!(lines(&mut e).is_empty(), "gone with the toggle");
}
