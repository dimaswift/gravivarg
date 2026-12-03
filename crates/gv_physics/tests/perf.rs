//! Performance measurement (ignored by default; numbers go to docs/systems/physics.md):
//!
//! ```text
//! cargo test  -p gv_physics --test perf -- --ignored --nocapture            # native debug
//! cargo test  -p gv_physics --test perf --release -- --ignored --nocapture  # native release
//! cargo wtest -p gv_physics --test perf --release -- --ignored --nocapture  # wasm (node)
//! ```
mod common;
use common::*;
use gv_core::{App, json};
use gv_physics::{PhysicsPlugin, PhysicsRuntime};

/// 500 dynamic bodies (boxes, balls, triangles) dropped into a walled bin.
fn bin(can_sleep: bool) -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(gv_assets::AssetsPlugin { roots: vec![] });
    app.add_plugin(PhysicsPlugin::default());
    spawn(
        &mut app,
        "floor",
        json!({"core.Transform2D": {"pos": [0.0, -0.5]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [12.0, 0.5]}}}}),
    );
    for (name, x) in [("wall_l", -12.5), ("wall_r", 12.5)] {
        spawn(
            &mut app,
            name,
            json!({"core.Transform2D": {"pos": [x, 20.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 20.0]}}}}),
        );
    }
    for i in 0..500 {
        let x = -10.0 + (i % 25) as f32 * 0.8 + if (i / 25) % 2 == 0 { 0.0 } else { 0.3 };
        let y = 1.0 + (i / 25) as f32 * 0.9;
        let shape = match i % 3 {
            0 => json!({"cuboid": {"half_extents": [0.3, 0.3]}}),
            1 => json!({"circle": {"radius": 0.3}}),
            _ => json!({"polygon": {"points": [[-0.3, -0.25], [0.3, -0.25], [0.0, 0.3]]}}),
        };
        spawn(
            &mut app,
            &format!("b{i}"),
            json!({"core.Transform2D": {"pos": [x, y]}, "physics.RigidBody": {"can_sleep": can_sleep}, "physics.Collider": {"shape": shape}}),
        );
    }
    app
}

struct Report {
    step_avg: f64,
    step_p95: f64,
    step_max: f64,
    sync_avg: f64,
    writeback_avg: f64,
    tick_avg: f64,
}

fn measure(app: &mut App, ticks: usize) -> Report {
    let (mut step, mut sync, mut wb) = (Vec::new(), Vec::new(), Vec::new());
    let t0 = gv_core::perf::now();
    for _ in 0..ticks {
        run(app, 1);
        let rt = app.world.runtime::<PhysicsRuntime>().unwrap();
        step.push(rt.last_step_ms);
        sync.push(rt.last_sync_ms);
        wb.push(rt.last_writeback_ms);
    }
    let wall = (gv_core::perf::now() - t0) * 1000.0;
    let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let mut sorted = step.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    Report {
        step_avg: avg(&step),
        step_p95: sorted[sorted.len() * 95 / 100],
        step_max: sorted[sorted.len() - 1],
        sync_avg: avg(&sync),
        writeback_avg: avg(&wb),
        tick_avg: wall / ticks as f64,
    }
}

#[test]
#[ignore]
fn perf_500_bodies() {
    let build = if cfg!(debug_assertions) { "debug (deps opt-level 3)" } else { "release" };
    let target = if cfg!(target_arch = "wasm32") { "wasm32/node" } else { std::env::consts::ARCH };
    for can_sleep in [false, true] {
        let mut app = bin(can_sleep);
        let r = measure(&mut app, 600);
        let stats = app.call("physics.stats", json!({})).unwrap();
        eprintln!(
            "PERF [{target} {build}] 500 bodies, can_sleep={can_sleep}, 600 ticks: step avg {:.3} ms p95 {:.3} max {:.3}; sync {:.3} ms; writeback {:.3} ms; whole tick {:.3} ms; awake at end {}, contact pairs {}",
            r.step_avg, r.step_p95, r.step_max, r.sync_avg, r.writeback_avg, r.tick_avg, stats["awake"], stats["contact_pairs"]
        );
        assert_eq!(stats["bodies"], json!(503));
        if !can_sleep {
            // A sync with nothing to do (pure change detection over 503 entities).
            let q0 = gv_core::perf::now();
            for _ in 0..100 {
                gv_physics::sync_world(&mut app.world);
            }
            let noop_sync_ms = (gv_core::perf::now() - q0) * 1000.0 / 100.0;
            eprintln!("PERF [{target} {build}] no-op sync over 503 entities: {noop_sync_ms:.3} ms");
            // Query and snapshot costs on the settled pile.
            let q0 = gv_core::perf::now();
            for i in 0..1000 {
                let x = -10.0 + (i % 100) as f32 * 0.2;
                app.call("physics.raycast", json!({"origin": [x, 40.0], "dir": [0.0, -1.0]})).unwrap();
            }
            let ray_us = (gv_core::perf::now() - q0) * 1e6 / 1000.0;
            let q0 = gv_core::perf::now();
            for i in 0..1000 {
                let x = -10.0 + (i % 100) as f32 * 0.2;
                app.call("physics.query_aabb", json!({"min": [x, 0.0], "max": [x + 1.0, 1.0]})).unwrap();
            }
            let aabb_us = (gv_core::perf::now() - q0) * 1e6 / 1000.0;
            let q0 = gv_core::perf::now();
            let snap = app.snapshot().unwrap();
            let snap_ms = (gv_core::perf::now() - q0) * 1000.0;
            let q0 = gv_core::perf::now();
            app.restore(&snap).unwrap();
            let restore_ms = (gv_core::perf::now() - q0) * 1000.0;
            eprintln!(
                "PERF [{target} {build}] queries over 503 colliders: raycast {ray_us:.1} us, query_aabb {aabb_us:.1} us; snapshot {} KiB: save {snap_ms:.2} ms, restore {restore_ms:.2} ms",
                snap.len() / 1024
            );
        }
    }
}
