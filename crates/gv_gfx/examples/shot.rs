//! Render the gv_render showcase scene headlessly (no window) and write a PNG.
//!
//! ```text
//! cargo run -p gv_gfx --example shot -- --out /tmp/x.png [--width 1280] [--height 720]
//!     [--stats] [--debug] [--ortho] [--no-shadows] [--msaa N] [--bench N] [--many N]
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
    if let Some(n) = arg::<usize>(&args, "--many") {
        // stress: n extra parts (4 meshes x 4 materials) on a grid behind the showcase
        let meshes = [
            "builtin:/prim/gear?teeth=12",
            "builtin:/prim/box?w=0.3&h=0.3&d=0.3",
            "builtin:/prim/cylinder?r=0.15&h=0.2",
            "builtin:/prim/sphere?r=0.15",
        ];
        let mats = ["pm/steel_brushed", "pm/brass", "pm/plastic", "pm/rubber"];
        let side = (n as f32).sqrt().ceil() as usize;
        for i in 0..n {
            let e = app.world.spawn();
            let (x, y) = ((i % side) as f32 * 0.4 - side as f32 * 0.2, (i / side) as f32 * 0.4 - side as f32 * 0.2);
            app.world.insert(e, gv_core::Transform2D { pos: [x, y], rot: i as f32 * 0.3 });
            let v = gv_render::Visual {
                mesh: meshes[i % 4].into(),
                material: mats[(i / 4) % 4].into(),
                scale: [0.4, 0.4, 0.4],
                z: -0.4,
                ..Default::default()
            };
            app.world.insert(e, v);
        }
        let h = side as f32 * 0.45 + 2.0;
        app.call("render.camera", json!({"position": [0.0, 0.0, h * 1.9], "target": [0.0, 0.0, 0.0]})).unwrap();
    }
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
        // the render.screenshot path (render + readback, PNG, base64; the whole request) at
        // this size: medians of n
        let median = |mut v: Vec<f64>| {
            v.sort_by(|a, b| a.total_cmp(b));
            v[v.len() / 2]
        };
        let ms = |t: std::time::Instant| t.elapsed().as_secs_f64() * 1000.0;
        let (mut png_ms, mut b64_ms, mut req_ms) = (Vec::new(), Vec::new(), Vec::new());
        let mut png_len = 0;
        for _ in 0..n {
            let t = std::time::Instant::now();
            let png = img.to_png().unwrap();
            png_ms.push(ms(t));
            png_len = png.len();
            let t = std::time::Instant::now();
            use base64::Engine;
            std::hint::black_box(base64::engine::general_purpose::STANDARD.encode(&png));
            b64_ms.push(ms(t));
            app.update(0.0);
            let req = json!({"jsonrpc": "2.0", "id": 1, "method": "render.screenshot", "params": {"width": width, "height": height}});
            let t = std::time::Instant::now();
            app.handle_json(&req.to_string());
            gfx.fulfil_screenshots(&mut app);
            let done = app.api.take_completed();
            req_ms.push(ms(t));
            assert!(done.len() == 1 && done[0].1.is_ok(), "screenshot failed: {:?}", done.first().map(|d| &d.1));
        }
        println!(
            "{width}x{height} render.screenshot: {:.1} ms in all; PNG encode {:.1} ms ({} KiB), base64 {:.1} ms (n={n})",
            median(req_ms),
            median(png_ms),
            png_len >> 10,
            median(b64_ms)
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
