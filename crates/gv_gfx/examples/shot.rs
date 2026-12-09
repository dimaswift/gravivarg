//! Render the gv_render showcase scene headlessly (no window) and write a PNG.
//!
//! ```text
//! cargo run -p gv_gfx --example shot -- --out /tmp/x.png [--width 1280] [--height 720]
//!     [--stats] [--debug] [--ortho] [--no-shadows] [--msaa N] [--bench N] [--many N]
//!     [--camera '<render.camera JSON>'] [--settings '<render.settings JSON>'] [--debug-flags '<render.debug JSON>']
//!     [--sprite-card] [--draw '<render.draw JSON>'] [--sprites N] [--puffs N]
//! ```
//! `--sprite-card` renders the test card of the unlit sprites instead of the showcase.
//! `--sprites N` feeds N small sprites in every frame (a third each: dots of 1 to 3 mm, puffs
//! of 1.5 to 4.5 mm, additive sparks 3 to 9 mm long), `--puffs N` feeds N large overlapping
//! puffs (4 cm each: the fill cost); with `--bench` the sprite count, extraction and draw times
//! are printed. An argument that is not one of these is an error (exit code 2).
use gv_core::{App, json};
use gv_gfx::{Gfx, GfxDesc, headless};
use gv_render::RenderPlugin;

fn arg<T: std::str::FromStr>(args: &[String], name: &str) -> Option<T> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok())
}

/// Options that take a value, and flags.
const VALUE_OPTIONS: &[&str] = &[
    "--out",
    "--width",
    "--height",
    "--msaa",
    "--bench",
    "--many",
    "--camera",
    "--settings",
    "--debug-flags",
    "--draw",
    "--sprites",
    "--puffs",
];
const FLAGS: &[&str] = &["--stats", "--debug", "--ortho", "--no-shadows", "--sprite-card"];

/// Every argument is a known option (with its value) or a known flag: a mistyped or wrongly
/// quoted one must not silently render (or time) the default scene.
fn check_args(args: &[String]) -> Result<(), String> {
    let mut rest = args.iter().skip(1);
    while let Some(a) = rest.next() {
        if VALUE_OPTIONS.contains(&a.as_str()) {
            if rest.next().is_none() {
                return Err(format!("{a} needs a value"));
            }
        } else if !FLAGS.contains(&a.as_str()) {
            return Err(format!("unknown argument {a:?}; options: {} <value>; flags: {}", VALUE_OPTIONS.join(", "), FLAGS.join(", ")));
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Err(e) = check_args(&args) {
        eprintln!("shot: {e}");
        std::process::exit(2);
    }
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
    let (n_sprites, n_puffs) = (arg::<usize>(&args, "--sprites").unwrap_or(0), arg::<usize>(&args, "--puffs").unwrap_or(0));
    let card = flag("--sprite-card") || n_sprites + n_puffs > 0;
    if card {
        gv_render::demo::spawn_sprite_card(&mut app);
    } else {
        gv_render::demo::spawn_showcase(&mut app);
    }
    if n_sprites + n_puffs > 0 {
        // a feeder, as a game's particles are: a Frame system before render.extract
        app.call("render.draw", json!({"clear": true})).unwrap();
        app.add_system(gv_core::Stage::Frame, "shot.sprites", -10, move |app| {
            use gv_render::{Sprite, SpriteBlend, SpriteShape, Sprites};
            let mut s = app.world.runtime_or_default::<Sprites>();
            let mut feed = s.feed("shot");
            // a cheap fixed scatter over the card (37 cm x 28 cm), three depth layers
            let mut h = 0x9e37_79b9_u32;
            let mut rnd = move || {
                h ^= h << 13;
                h ^= h >> 17;
                h ^= h << 5;
                (h >> 8) as f32 / (1u32 << 24) as f32
            };
            for i in 0..n_sprites {
                let (x, y, z) = (rnd() * 0.36 - 0.18, rnd() * 0.27 - 0.135, [-0.004, 0.004, 0.012][i % 3]);
                let half = 0.0005 + rnd() * 0.001;
                let a = rnd() * std::f32::consts::TAU;
                feed.push(match i % 3 {
                    0 => Sprite { pos: [x, y, z], half_length: half, half_width: half, color: [0.9, 0.9, 0.85, 0.8], ..Sprite::default() },
                    1 => Sprite {
                        pos: [x, y, z],
                        half_length: half * 1.5,
                        half_width: half * 1.5,
                        shape: SpriteShape::Puff,
                        color: [0.3, 0.3, 0.32, 0.6],
                        ..Sprite::default()
                    },
                    _ => Sprite {
                        pos: [x, y, z],
                        half_length: half * 3.0,
                        half_width: half * 0.6,
                        axis: Some([a.cos(), a.sin()]),
                        shape: SpriteShape::Spark,
                        color: [6.0, 2.6, 0.6, 1.0],
                        blend: SpriteBlend::Add,
                        ..Sprite::default()
                    },
                });
            }
            for i in 0..n_puffs {
                // 4 cm puffs: each covers about 1 % of the picture
                let (x, y) = (rnd() * 0.3 - 0.15, rnd() * 0.2 - 0.1);
                feed.push(Sprite {
                    pos: [x, y, 0.02 + (i % 8) as f32 * 0.001],
                    half_length: 0.02,
                    half_width: 0.02,
                    shape: SpriteShape::Puff,
                    color: [0.5, 0.5, 0.52, 0.02],
                    ..Sprite::default()
                });
            }
        });
    }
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
    if let Some(c) = arg::<String>(&args, "--draw") {
        let v: serde_json::Value = serde_json::from_str(&c).expect("--draw takes render.draw params as JSON");
        app.call("render.draw", v).unwrap();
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
        // the frame's own extraction (the Frame system) and the draw without the readback
        let (mut extract, mut draw) = (Vec::new(), Vec::new());
        for _ in 0..n {
            app.update(0.0);
            extract.push(app.world.runtime::<gv_render::RenderFrame>().map_or(0.0, |f| f.stats.extract_ms));
            let t = std::time::Instant::now();
            gfx.render_offscreen(&mut app, width, height).unwrap();
            v.push(t.elapsed().as_secs_f64() * 1000.0);
            draw.push(app.world.runtime::<gv_render::RendererStatus>().map_or(0.0, |s| s.render_ms));
        }
        v.sort_by(|a, b| a.total_cmp(b));
        extract.sort_by(|a, b| a.total_cmp(b));
        draw.sort_by(|a, b| a.total_cmp(b));
        let sprites = app.world.runtime::<gv_render::RenderFrame>().map_or(0, |f| f.sprites.len());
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
        println!(
            "sprites {sprites}: extract median {:.3} ms, min {:.3} ms (the whole frame's extraction); render+readback median {:.3} ms (RendererStatus.render_ms)",
            extract[extract.len() / 2],
            extract[0],
            draw[draw.len() / 2],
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
