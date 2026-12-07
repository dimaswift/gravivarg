//! Sandbox components with data from scenes or agents.
use gv_core::{Transform2D, json};
use gv_engine::{Engine, EngineConfig, Step, exit};

/// A negative `sandbox.Player.bounds` (scene or agent data) must not panic the player system
/// (engine_tools-6): the sign is ignored.
#[test]
fn player_with_negative_bounds_does_not_panic() {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--packages=", "--ticks=60"].iter().map(|s| s.to_string()).collect();
    let cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    let mut e = Engine::new(cfg, |app| {
        app.add_plugin(gravivarg::sandbox::SandboxPlugin { mode: "test", marker: true });
    });
    e.app.startup();
    let p = e.app.world.find_by_name("player")[0];
    e.app.call("entity.patch", json!({"entity": p, "component": "sandbox.Player", "pointer": "/bounds/0", "value": -0.05})).unwrap();
    e.app.call("input.press", json!({"key": "right"})).unwrap();
    let mut code = None;
    for _ in 0..1000 {
        if let Step::Exit(c) = e.frame(0.0) {
            code = Some(c);
            break;
        }
    }
    assert_eq!(code, Some(exit::OK), "last panic: {:?}", e.app.last_panic);
    assert!(e.app.last_panic.is_none(), "{:?}", e.app.last_panic);
    let x = e.app.world.get::<Transform2D>(p).unwrap().pos[0];
    assert!((x - 0.05).abs() < 1e-6, "starts at -0.2, held right for 60 ticks at 0.12 m/s: clamped at |bound| = 0.05, got {x}");
}
