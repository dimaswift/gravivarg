//! Render the gv_render showcase scene headlessly (no window) and write a PNG.
//!
//! ```text
//! cargo run -p gv_gfx --example shot -- --out /tmp/x.png [--width 1280] [--height 720]
//!     [--stats] [--debug] [--ortho] [--no-shadows] [--msaa N] [--bench N]
//!     [--camera '<render.camera JSON>'] [--settings '<render.settings JSON>'] [--debug-flags '<render.debug JSON>']
//! ```
use gv_core::{App, json};
use gv_gfx::{Gfx, GfxDesc, headless};
use gv_render::RenderPlugin;

fn arg<T: std::str::FromStr>(args: &[String], name: &str) -> Option<T> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let flag = |n: &str| args.iter().any(|a| a == n);
    let out: String = arg(&args, "--out").unwrap_or_else(|| "target/shot.png".into());
    let width: u32 = arg(&args, "--width").unwrap_or(1280);
    let height: u32 = arg(&args, "--height").unwrap_or(720);
    if let Err(e) = headless::setup() {
        eprintln!("shot: {e}");
        std::process::exit(1);
    }
    let mut app = App::new();
    app.add_plugin(RenderPlugin::default());
    gv_render::demo::spawn_showcase(&mut app);
    if flag("--stats") {
        app.call("render.debug", json!({"stats": true})).unwrap();
    }
    if flag("--debug") {
        app.call("render.debug", json!({"names": true, "origins": true, "aabbs": true, "lights": true})).unwrap();
    }
    if flag("--ortho") {
        app.call(
            "render.camera",
            json!({"projection": {"ortho": {"height": 4.4}}, "position": [0.0, 0.0, 20.0], "target": [0.0, 0.0, 0.0]}),
        )
        .unwrap();
    }
    if let Some(c) = arg::<String>(&args, "--camera") {
        let v: serde_json::Value = serde_json::from_str(&c).expect("--camera takes render.camera params as JSON");
        app.call("render.camera", v).unwrap();
    }
    if let Some(c) = arg::<String>(&args, "--debug-flags") {
        let v: serde_json::Value = serde_json::from_str(&c).expect("--debug-flags takes render.debug params as JSON");
        app.call("render.debug", v).unwrap();
    }
    if let Some(c) = arg::<String>(&args, "--settings") {
        let v: serde_json::Value = serde_json::from_str(&c).expect("--settings takes render.settings params as JSON");
        app.call("render.settings", v).unwrap();
    }
    if flag("--no-shadows") {
        app.call("render.settings", json!({"shadows": false})).unwrap();
    }
    if let Some(m) = arg::<u32>(&args, "--msaa") {
        app.call("render.settings", json!({"msaa": m})).unwrap();
    }
    app.update(0.0);
    let mut gfx = Gfx::new(&GfxDesc::default());
    let t0 = std::time::Instant::now();
    let img = match gfx.render_offscreen(&mut app, width, height) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("shot: {e}");
            std::process::exit(1);
        }
    };
    let first = t0.elapsed().as_secs_f64() * 1000.0;
    if let Some(n) = arg::<usize>(&args, "--bench") {
        let mut v = Vec::new();
        for _ in 0..n {
            app.update(0.0);
            let t = std::time::Instant::now();
            gfx.render_offscreen(&mut app, width, height).unwrap();
            v.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        v.sort_by(|a, b| a.total_cmp(b));
        let s = app.call("render.stats", json!({})).unwrap();
        println!(
            "{}x{} render+readback: first {first:.2} ms, median {:.2} ms, min {:.2} ms (n={n}); extract {:.3} ms; draws {}",
            width,
            height,
            v[v.len() / 2],
            v[0],
            s["stats"]["extract_ms"].as_f64().unwrap_or(0.0),
            s["renderer"]["draw_calls"]
        );
    }
    if let Err(e) = img.save_png(std::path::Path::new(&out)) {
        eprintln!("shot: {e}");
        std::process::exit(1);
    }
    println!("wrote {out} ({}x{}, {} backend, {first:.1} ms)", img.width, img.height, gfx.backend());
    gfx.shutdown();
    headless::shutdown();
}
