//! Every component and resource the engine registers has a complete layout trace: the snapshot
//! fingerprint reads every variant of every enum and every field to its end under every value
//! set the type accepts (see `gv_core::layout`), so a layout change in a saved type refuses old
//! saves instead of misreading them. Payloads a type nests as bytes (physics.World's) are not
//! traced: their own format number guards them, pinned by a test where they are defined. Runs
//! natively and as wasm under node (`cargo wtest -p gv_engine`).
use gv_engine::{EngineConfig, build_app};

#[test]
fn every_registered_type_has_a_complete_layout_trace() {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--packages="].iter().map(|s| s.to_string()).collect();
    let cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    let app = build_app(&cfg);
    let reg = app.world.registry();
    let mut checked = 0;
    let mut gaps = Vec::new();
    for name in reg.names() {
        let Some(t) = reg.info(name).and_then(|i| i.layout_trace()) else { continue };
        checked += 1;
        if !t.complete {
            gaps.push(format!("component {name}: {}", t.text));
        }
    }
    for name in reg.resource_names() {
        let t = reg.resource_info(name).expect("listed resource").layout_trace();
        checked += 1;
        if !t.complete {
            gaps.push(format!("resource {name}: {}", t.text));
        }
    }
    for name in ["core.Transform2D", "physics.Joint", "render.Camera", "audio.Emitter", "script.Script", "input.State", "physics.World"] {
        assert!(reg.info(name).is_some() || reg.resource_info(name).is_some(), "{name} not registered: is every plugin in build_app?");
    }
    assert!(checked >= 20, "{checked} types checked");
    assert!(
        gaps.is_empty(),
        "layout traces not finished ('!' marks a stream not read to its end under every value set \
         it accepts; |<truncated> a depth cut, a node or run budget, or variants left unexplored): a layout change there could be \
         misread from old saves. Make the type's Deserialize accept one of the probe's value sets \
         (ones, varied, zeros, large: see gv_core::layout) or check the value after loading, and \
         do not swallow errors:\n{}",
        gaps.join("\n")
    );
}
