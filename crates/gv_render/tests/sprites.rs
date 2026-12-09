//! Unlit sprites, without a GPU: the source and its feeders, the order, the limits and their
//! counters, `render.draw {sprites}` and `render.stats`. Run natively (`cargo test -p gv_render`)
//! and under node (`cargo wtest -p gv_render`).
use gv_core::{App, Stage, codes, json};
use gv_render::{
    Camera, RenderFrame, RenderPlugin, Sprite, SpriteBlend, SpriteInstance, SpriteShape, Sprites,
    settings::DebugDraw,
    sprite::{DRAW_FEEDER, MAX_DEBUG_SPRITES, MAX_SPRITES, SPRITE_FLOATS, SpriteFeeder},
};
use serde_json::Value;

fn app() -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(RenderPlugin::default());
    app
}

fn frame(app: &App) -> RenderFrame {
    app.world.runtime::<RenderFrame>().unwrap().clone()
}

/// A camera on the +z side looking straight at the origin, as the game's does.
fn camera(app: &mut App) -> gv_core::Entity {
    let e = app.world.spawn_named("camera");
    app.world.insert(e, Camera { position: [0.0, 0.0, 1.0], target: [0.0, 0.0, 0.0], ..Camera::default() });
    e
}

fn at(x: f32, y: f32, z: f32) -> Sprite {
    Sprite { pos: [x, y, z], ..Sprite::default() }
}

fn feed(app: &mut App, feeder: &'static str, sprites: &[Sprite]) -> usize {
    app.world.runtime_or_default::<Sprites>().feed(feeder).extend(sprites.iter().copied())
}

fn positions(f: &RenderFrame) -> Vec<[f32; 3]> {
    f.sprites.iter().map(|s| s.pos).collect()
}

/// Back to front for the frame's camera; sprites at one depth keep the order they were fed in;
/// the same input gives the same list.
#[test]
fn sprites_are_sorted_back_to_front_and_ties_keep_their_order() {
    let mut app = app();
    camera(&mut app);
    // three depth layers 8 mm apart, fed front to back and interleaved; x tells them apart
    let mut fed = Vec::new();
    for i in 0..30 {
        fed.push(at(i as f32 * 0.001, 0.0, [0.008, 0.0, -0.008][i % 3]));
    }
    feed(&mut app, "test", &fed);
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.sprites.len(), 30);
    assert_eq!(f.stats.sprites.drawn, 30);
    let got = positions(&f);
    // the far layer first, then the middle one, then the near one, each in feeding order
    let mut want = Vec::new();
    for z in [-0.008, 0.0, 0.008] {
        want.extend(fed.iter().filter(|s| s.pos[2] == z).map(|s| s.pos));
    }
    assert_eq!(got, want);
    // depth along the view direction never grows
    let view = f.camera.view();
    let depth = |s: &SpriteInstance| -(view * glam::Vec3::from(s.pos).extend(1.0)).z;
    assert!(f.sprites.windows(2).all(|w| depth(&w[0]) >= depth(&w[1])));

    // the same input again: the same list, bit for bit
    feed(&mut app, "test", &fed);
    app.update(0.0);
    let again = frame(&app);
    assert_eq!(again.sprites, f.sprites);
    assert_eq!(again.stats.sprites, f.stats.sprites);
    let bits = |f: &RenderFrame| f.sprites.iter().flat_map(|s| s.pos.map(f32::to_bits)).collect::<Vec<_>>();
    assert_eq!(bits(&again), bits(&f));

    // another camera, another order: seen from the +x side, far is small x
    let side = app.world.spawn_named("side");
    app.world.insert(side, Camera { position: [1.0, 0.0, 0.0], target: [0.0, 0.0, 0.0], priority: 5, ..Camera::default() });
    feed(&mut app, "test", &fed);
    app.update(0.0);
    let got = positions(&frame(&app));
    let mut want: Vec<[f32; 3]> = fed.iter().map(|s| s.pos).collect();
    want.sort_by(|a, b| a[0].total_cmp(&b[0]));
    assert_eq!(got, want);
}

/// What the GPU gets: twelve floats, and the blend told apart by the alpha.
#[test]
fn the_gpu_layout_is_twelve_floats() {
    assert_eq!(SPRITE_FLOATS, 12);
    assert_eq!(std::mem::size_of::<SpriteInstance>(), 48);
    assert_eq!(std::mem::align_of::<SpriteInstance>(), 4);
    let mut app = app();
    camera(&mut app);
    let s = Sprite {
        pos: [0.1, 0.2, 0.008],
        half_length: 0.004,
        half_width: 0.001,
        axis: Some([0.0, 2.0]),
        shape: SpriteShape::Spark,
        color: [8.0, 4.0, 1.0, 0.5],
        blend: SpriteBlend::Add,
        layer: 0,
    };
    feed(&mut app, "test", &[s, Sprite { blend: SpriteBlend::Alpha, shape: SpriteShape::Puff, axis: None, ..s }]);
    app.update(0.0);
    let f = frame(&app);
    let floats = |i: &SpriteInstance| -> [f32; 12] {
        // SAFETY: SpriteInstance is repr(C), twelve f32 and nothing else (asserted above).
        unsafe { std::mem::transmute(*i) }
    };
    assert_eq!(floats(&f.sprites[0]), [0.1, 0.2, 0.008, 0.004, 0.0, 1.0, 0.001, 2.0, 4.0, 2.0, 0.5, 0.0]);
    assert_eq!(floats(&f.sprites[1]), [0.1, 0.2, 0.008, 0.004, 0.0, 0.0, 0.001, 1.0, 8.0, 4.0, 1.0, 0.5]);
}

/// At most MAX_SPRITES in a frame; the excess and everything non-finite or out of range is
/// dropped and counted, per feeder, per frame and since startup. Nothing panics.
#[test]
fn limits_and_counters() {
    let mut app = app();
    camera(&mut app);
    // a frame holds at least 16 384 (checked when the test is compiled)
    const { assert!(MAX_SPRITES >= 16_384) };
    let n = MAX_SPRITES + 100;
    let all: Vec<Sprite> = (0..n).map(|i| at(i as f32 * 1e-5, 0.0, 0.0)).collect();
    assert_eq!(feed(&mut app, "many", &all), MAX_SPRITES);
    let bad = [
        at(f32::NAN, 0.0, 0.0),
        at(0.0, f32::INFINITY, 0.0),
        at(0.0, 0.0, -3.0e6),
        Sprite { half_length: -1.0, ..at(0.0, 0.0, 0.0) },
        Sprite { half_length: f32::NAN, ..at(0.0, 0.0, 0.0) },
        Sprite { half_width: 1.0e9, ..at(0.0, 0.0, 0.0) },
        Sprite { axis: Some([0.0, 0.0]), ..at(0.0, 0.0, 0.0) },
        Sprite { axis: Some([f32::NAN, 1.0]), ..at(0.0, 0.0, 0.0) },
        Sprite { color: [17.0, 0.0, 0.0, 1.0], ..at(0.0, 0.0, 0.0) },
        Sprite { color: [1.0, 1.0, 1.0, -0.5], ..at(0.0, 0.0, 0.0) },
        Sprite { color: [1.0, f32::NEG_INFINITY, 1.0, 1.0], ..at(0.0, 0.0, 0.0) },
        Sprite { layer: 200, ..at(0.0, 0.0, 0.0) },
    ];
    assert_eq!(feed(&mut app, "hostile", &bad), 0, "none of them is taken");
    // a good one after the frame is full is dropped, not invalid
    assert!(!app.world.runtime_or_default::<Sprites>().push("hostile", at(0.0, 0.0, 0.0)));
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.sprites.len(), MAX_SPRITES);
    assert!(f.sprites.iter().all(|s| s.pos.iter().all(|v| v.is_finite())));
    // the first MAX_SPRITES fed are the ones kept
    assert_eq!(f.sprites[MAX_SPRITES - 1].pos, all[MAX_SPRITES - 1].pos);
    let st = &f.stats.sprites;
    assert_eq!((st.drawn, st.dropped, st.invalid, st.hidden, st.max), (MAX_SPRITES, 101, bad.len(), 0, MAX_SPRITES));
    assert_eq!(
        st.feeders,
        vec![
            SpriteFeeder { name: "many", fed: MAX_SPRITES, dropped: 100, invalid: 0 },
            SpriteFeeder { name: "hostile", fed: 0, dropped: 1, invalid: bad.len() },
        ]
    );
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["stats"]["sprites"]["drawn"], MAX_SPRITES);
    assert_eq!(s["stats"]["sprites"]["dropped"], 101);
    assert_eq!(s["stats"]["sprites"]["invalid"], bad.len());
    assert_eq!(s["stats"]["sprites"]["max"], MAX_SPRITES);
    assert_eq!(s["stats"]["sprites"]["feeders"][1], json!({"name": "hostile", "fed": 0, "dropped": 1, "invalid": bad.len()}));
    assert_eq!(s["sprites_total"], json!({"dropped": 101, "invalid": bad.len()}));
    // the next frame starts from nothing; the totals stay
    app.update(0.0);
    let f = frame(&app);
    assert!(f.sprites.is_empty());
    assert_eq!(f.stats.sprites.feeders, vec![]);
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["stats"]["sprites"]["drawn"], 0);
    assert_eq!(s["sprites_total"], json!({"dropped": 101, "invalid": bad.len()}));
}

/// Who feeds in this test's Frame systems.
#[derive(Default)]
struct Feeding {
    a: usize,
    b: usize,
}

/// Feeders only add: two feeders in one frame both show, in feeding order. A feeder that stops
/// feeding is gone from the next frame, whether or not anybody else still feeds. Between two
/// frames the source holds what the last frame drew.
#[test]
fn two_feeders_in_one_frame_and_a_feeder_that_stops() {
    let mut app = app();
    camera(&mut app);
    app.world.insert_runtime(Feeding::default());
    // feeders are Frame systems that run before render.extract (order 0)
    app.add_system(Stage::Frame, "test.feed_a", -20, |app| {
        let n = app.world.runtime::<Feeding>().unwrap().a;
        let mut s = app.world.runtime_mut::<Sprites>().unwrap();
        let mut f = s.feed("a");
        for i in 0..n {
            f.push(at(i as f32, 1.0, 0.0));
        }
    });
    app.add_system(Stage::Frame, "test.feed_b", -10, |app| {
        let n = app.world.runtime::<Feeding>().unwrap().b;
        let mut s = app.world.runtime_mut::<Sprites>().unwrap();
        for i in 0..n {
            s.push("b", at(i as f32, 2.0, 0.0));
        }
    });
    let set = |app: &mut App, a: usize, b: usize| *app.world.runtime_mut::<Feeding>().unwrap() = Feeding { a, b };
    let ys = |app: &App| frame(app).sprites.iter().map(|s| s.pos[1]).collect::<Vec<_>>();
    let feeders = |app: &App| frame(app).stats.sprites.feeders.iter().map(|f| (f.name, f.fed)).collect::<Vec<_>>();

    set(&mut app, 3, 2);
    app.update(0.0);
    assert_eq!(ys(&app), [1.0, 1.0, 1.0, 2.0, 2.0], "b did not wipe a, a did not wipe b");
    assert_eq!(feeders(&app), [("a", 3), ("b", 2)]);
    // between two frames the source still holds what the frame drew, so a fresh extraction
    // (render.stats) reports what is on screen
    assert_eq!(app.world.runtime::<Sprites>().unwrap().len(), 5);
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["stats"]["sprites"]["drawn"], 5);
    assert_eq!(
        s["stats"]["sprites"]["feeders"],
        json!([{"name": "a", "fed": 3, "dropped": 0, "invalid": 0}, {"name": "b", "fed": 2, "dropped": 0, "invalid": 0}])
    );
    // the same again: not six and four
    app.update(0.0);
    assert_eq!(ys(&app), [1.0, 1.0, 1.0, 2.0, 2.0]);

    // a stops, b goes on: a's sprites do not stay
    set(&mut app, 0, 2);
    app.update(0.0);
    assert_eq!(ys(&app), [2.0, 2.0]);
    assert_eq!(feeders(&app), [("a", 0), ("b", 2)]);
    // b stops too: nobody feeds, and nothing stays
    set(&mut app, 0, 0);
    app.update(0.0);
    assert_eq!(ys(&app), Vec::<f32>::new());
    app.update(0.0);
    assert_eq!(ys(&app), Vec::<f32>::new());
    // and they come back
    set(&mut app, 1, 1);
    app.update(0.0);
    assert_eq!(ys(&app), [1.0, 2.0]);

    // feeders whose systems are gone altogether: what was fed last is drawn once, never again
    let mut app = self::app();
    camera(&mut app);
    feed(&mut app, "once", &[at(0.0, 0.0, 0.0), at(1.0, 0.0, 0.0)]);
    feed(&mut app, "other", &[at(2.0, 0.0, 0.0)]);
    app.update(0.0);
    assert_eq!(frame(&app).sprites.len(), 3);
    app.update(0.0);
    assert_eq!(frame(&app).sprites.len(), 0);
    // a sprite fed between two frames starts the next frame's list: the drawn ones do not come back
    feed(&mut app, "once", &[at(5.0, 0.0, 0.0)]);
    assert_eq!(app.world.runtime::<Sprites>().unwrap().len(), 1);
    app.update(0.0);
    assert_eq!(positions(&frame(&app)), [[5.0, 0.0, 0.0]]);
}

/// A sprite has a render layer like a visual: a camera draws the layers of its mask.
#[test]
fn camera_layer_masks_apply() {
    let mut app = app();
    let cam = camera(&mut app);
    let fed = [at(0.0, 0.0, 0.0), Sprite { layer: 3, ..at(1.0, 0.0, 0.0) }, Sprite { layer: 31, ..at(2.0, 0.0, 0.0) }];
    feed(&mut app, "test", &fed);
    app.update(0.0);
    assert_eq!(frame(&app).sprites.len(), 3, "the default mask shows every layer");
    app.call("render.camera", json!({"entity": cam, "layers": 1u32 << 3})).unwrap();
    feed(&mut app, "test", &fed);
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(positions(&f), [[1.0, 0.0, 0.0]]);
    assert_eq!((f.stats.sprites.drawn, f.stats.sprites.hidden), (1, 2));
    // render.draw's sprites too
    app.call(
        "render.draw",
        json!({"sprites": [{"pos": [7, 0, 0], "half_length": 0.01}, {"pos": [8, 0, 0], "half_length": 0.01, "layer": 3}], "seconds": 0}),
    )
    .unwrap();
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(positions(&f), [[8.0, 0.0, 0.0]]);
    assert_eq!((f.stats.sprites.drawn, f.stats.sprites.hidden), (1, 1));
}

/// The scene's bounds, the automatic camera, `render.pick` and the "nothing was drawn" hint:
/// sprites are in none of the first three, and a frame with sprites is not an empty picture.
#[test]
fn bounds_and_pick_do_not_know_sprites() {
    let mut app = app();
    app.update(0.0);
    assert!(gv_render::api::empty_picture_hint(&frame(&app)).is_some());
    let big = Sprite { half_length: 5.0, half_width: 5.0, ..at(100.0, 100.0, 0.0) };
    app.world.runtime_or_default::<DebugDraw>().sprite(big, 60.0);
    app.update(0.0);
    let f = frame(&app);
    assert_eq!(f.sprites.len(), 1);
    assert_eq!(f.bounds, None);
    assert!(f.auto_camera);
    assert_eq!(f.camera.target, glam::Vec3::ZERO, "the automatic camera does not frame sprites");
    assert_eq!(gv_render::api::empty_picture_hint(&f), None, "something was drawn");
    let s = app.call("render.stats", json!({})).unwrap();
    assert!(s["bounds"].is_null(), "{s}");
    assert_eq!(s["stats"]["drawn"], 0);
    // a sprite right in front of the camera is not picked
    let mut app = self::app();
    camera(&mut app);
    app.world.runtime_or_default::<DebugDraw>().sprite(Sprite { half_length: 0.2, half_width: 0.2, ..at(0.0, 0.0, 0.0) }, 60.0);
    app.update(0.0);
    let p = app.call("render.pick", json!({"x": 640, "y": 360})).unwrap();
    assert_eq!(p["hit"], false, "{p}");
    let e = app.call("render.camera", json!({"fit": true})).unwrap_err();
    assert!(e.message.contains("nothing visible"), "{e:?}");
}

fn draw(app: &mut App, sprites: Value, seconds: f64) -> Result<Value, gv_core::ApiError> {
    app.call("render.draw", json!({"sprites": sprites, "seconds": seconds}))
}

/// `render.draw {sprites}`: defaults, the lifetime rule of its other items, `clear`, and the
/// counts in its reply and in `render.stats`.
#[test]
fn render_draw_takes_sprites() {
    let mut app = app();
    camera(&mut app);
    let r = draw(
        &mut app,
        json!([
            {"pos": [0, 0, 0.008], "half_length": 0.002},
            {"pos": [0.01, 0, 0], "half_length": 0.004, "half_width": 0.001, "axis": [3, 4], "shape": "spark",
             "color": [8, 4, 1, 0.5], "blend": "add", "layer": 2},
            {"pos": [0.02, 0, -0.008], "half_length": 0.01, "shape": "puff", "color": [0.2, 0.2, 0.2, 0.6], "blend": "alpha"}
        ]),
        0.0,
    )
    .unwrap();
    assert_eq!(
        (r["sprites"].as_u64(), r["total_sprites"].as_u64(), r["max_sprites"].as_u64()),
        (Some(3), Some(3), Some(MAX_DEBUG_SPRITES as u64))
    );
    assert_eq!((r["lines"].as_u64(), r["total_lines"].as_u64()), (Some(0), Some(0)));
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["stats"]["debug_sprites"], 3);
    assert_eq!(s["stats"]["sprites"]["drawn"], 3);
    assert_eq!(s["stats"]["sprites"]["feeders"], json!([{"name": DRAW_FEEDER, "fed": 3, "dropped": 0, "invalid": 0}]));
    app.update(0.0);
    let f = frame(&app);
    // back to front: the puff at -8 mm, the spark at 0, the dot at +8 mm
    assert_eq!(
        f.sprites,
        vec![
            SpriteInstance {
                pos: [0.02, 0.0, -0.008],
                half_length: 0.01,
                axis: [0.0, 0.0],
                half_width: 0.01,
                shape: 1.0,
                color: [0.2, 0.2, 0.2, 0.6]
            },
            SpriteInstance {
                pos: [0.01, 0.0, 0.0],
                half_length: 0.004,
                axis: [0.6, 0.8],
                half_width: 0.001,
                shape: 2.0,
                color: [4.0, 2.0, 0.5, 0.0]
            },
            // the defaults: as wide as long, a dot, white, alpha blended, layer 0
            SpriteInstance {
                pos: [0.0, 0.0, 0.008],
                half_length: 0.002,
                axis: [0.0, 0.0],
                half_width: 0.002,
                shape: 0.0,
                color: [1.0, 1.0, 1.0, 1.0]
            },
        ]
    );
    // seconds = 0: the next frame only
    app.update(0.0);
    assert!(frame(&app).sprites.is_empty());
    assert_eq!(app.call("render.stats", json!({})).unwrap()["stats"]["debug_sprites"], 0);

    // a lifetime: drawn in every frame until it ends or `clear` removes it
    draw(&mut app, json!([{"pos": [0, 0, 0], "half_length": 0.002}]), 3600.0).unwrap();
    for _ in 0..3 {
        app.update(0.0);
        assert_eq!(frame(&app).sprites.len(), 1);
    }
    // they come after what the feeders gave at the same depth
    app.world.runtime_or_default::<Sprites>().push("test", at(1.0, 0.0, 0.0));
    app.update(0.0);
    assert_eq!(positions(&frame(&app)), [[1.0, 0.0, 0.0], [0.0, 0.0, 0.0]]);
    let r =
        app.call("render.draw", json!({"sprites": [{"pos": [2, 0, 0], "half_length": 0.002}], "seconds": 3600, "clear": true})).unwrap();
    assert_eq!(r["total_sprites"], 1);
    app.update(0.0);
    assert_eq!(positions(&frame(&app)), [[2.0, 0.0, 0.0]]);
    let r = app.call("render.draw", json!({"clear": true})).unwrap();
    assert_eq!(r["total_sprites"], 0);
    app.update(0.0);
    assert!(frame(&app).sprites.is_empty());
}

/// Hostile input through `render.draw`: an error with a hint that names the sprite and the
/// field, no panic, and nothing of the call is kept (not its valid sprites, not its lines).
#[test]
fn hostile_sprites_are_refused_whole() {
    let mut app = app();
    camera(&mut app);
    let ok = json!({"pos": [0, 0, 0], "half_length": 0.002});
    let with = |k: &str, v: Value| {
        let mut s = ok.clone();
        s[k] = v;
        s
    };
    // 1e39 is a number in JSON and infinite as an f32
    let cases = [
        ("pos", with("pos", json!([0, 1e39, 0]))),
        ("pos", with("pos", json!([0, 0, -1e39]))),
        ("pos", with("pos", json!([2.0e6, 0, 0]))),
        ("half_length", with("half_length", json!(1e39))),
        ("half_length", with("half_length", json!(-0.001))),
        ("half_length", with("half_length", json!(1000.5))),
        ("half_width", with("half_width", json!(-1))),
        ("half_width", with("half_width", json!(1e39))),
        ("axis", with("axis", json!([0, 0]))),
        ("axis", with("axis", json!([1e39, 0]))),
        ("color", with("color", json!([17, 0, 0, 1]))),
        ("color", with("color", json!([1, 1, 1, 1.01]))),
        ("color", with("color", json!([-0.1, 1, 1, 1]))),
        ("color", with("color", json!([1, 1e39, 1, 1]))),
        ("layer", with("layer", json!(32))),
    ];
    for (field, bad) in &cases {
        let line = json!({"a": [0, 0, 0], "b": [1, 0, 0]});
        let e = app
            .call("render.draw", json!({"lines": [line], "sprites": [ok, ok, bad], "seconds": 3600}))
            .expect_err(&format!("{bad} must be refused"));
        assert_eq!(e.code, codes::INVALID_PARAMS, "{bad}: {e:?}");
        assert!(e.message.contains(&format!("sprites[2].{field}")), "{bad}: {e:?}");
        assert!(e.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{bad}: {e:?}");
        assert_eq!((e.data["index"].as_u64(), e.data["field"].as_str()), (Some(2), Some(*field)), "{e:?}");
        let dd = app.world.runtime::<DebugDraw>().unwrap();
        assert!(dd.sprites.is_empty() && dd.lines.is_empty(), "{bad}: nothing of a refused call is kept");
    }
    // what serde refuses: an error too, with the schema, and nothing kept
    let malformed = [
        json!([{"pos": [0, 0], "half_length": 0.002}]),
        json!([{"pos": [0, 0, 0]}]),
        json!([{"pos": [0, 0, 0], "half_length": "big"}]),
        json!([{"pos": [0, 0, 0], "half_length": null}]),
        json!([{"pos": [0, 0, 0], "half_length": 0.002, "shape": "square"}]),
        json!([{"pos": [0, 0, 0], "half_length": 0.002, "blend": "multiply"}]),
        json!([{"pos": [0, 0, 0], "half_length": 0.002, "colour": [1, 0, 0, 1]}]),
        json!([{"pos": [0, 0, 0], "half_length": 0.002, "layer": -1}]),
        json!([{"pos": [0, 0, 0], "half_length": 0.002, "layer": 256}]),
        json!([{"pos": [0, 0, 0], "half_length": 0.002, "color": [1, 0, 0]}]),
        json!([{"pos": [0, null, 0], "half_length": 0.002}]),
        json!(["dot"]),
        json!({"pos": [0, 0, 0], "half_length": 0.002}),
    ];
    for bad in &malformed {
        let e = draw(&mut app, bad.clone(), 3600.0).expect_err(&format!("{bad} must be refused"));
        assert_eq!(e.code, codes::INVALID_PARAMS, "{bad}: {e:?}");
        assert!(app.world.runtime::<DebugDraw>().unwrap().sprites.is_empty());
    }
    // the lifetime is checked as for the other items
    assert!(draw(&mut app, json!([ok]), -1.0).is_err());
    assert!(draw(&mut app, json!([ok]), 1e9).is_err());
    assert!(app.world.runtime::<DebugDraw>().unwrap().sprites.is_empty());
    // and the engine still extracts frames
    app.update(0.0);
    assert!(frame(&app).sprites.is_empty());
    assert!(!app.control.paused, "nothing paused the simulation");
    // code that adds directly is held to the same rules
    let mut dd = app.world.runtime_mut::<DebugDraw>().unwrap();
    assert!(!dd.sprite(at(f32::NAN, 0.0, 0.0), 1.0));
    assert!(dd.sprites.is_empty());
    assert_eq!(dd.dropped, 1);
}

/// The limits of `render.draw`: 100 000 items per call, MAX_DEBUG_SPRITES live; a call over
/// either adds nothing. Live `render.draw` sprites take their room in the frame first.
#[test]
fn render_draw_sprites_are_bounded() {
    let mut app = app();
    camera(&mut app);
    let one = json!({"pos": [0, 0, 0], "half_length": 0.002});
    let many = |n: usize| Value::Array(vec![one.clone(); n]);
    let e = draw(&mut app, many(100_001), 1.0).unwrap_err();
    assert!(e.message.contains("too many items") && e.data["hint"].is_string(), "{e:?}");
    let e = draw(&mut app, many(MAX_DEBUG_SPRITES + 1), 1.0).unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE);
    assert!(e.data["hint"].as_str().unwrap().contains("clear"), "{e:?}");
    assert_eq!(e.data["total_sprites"], 0);
    assert!(app.world.runtime::<DebugDraw>().unwrap().sprites.is_empty());
    let r = draw(&mut app, many(MAX_DEBUG_SPRITES - 10), 3600.0).unwrap();
    assert_eq!(r["total_sprites"], MAX_DEBUG_SPRITES - 10);
    let e = draw(&mut app, many(11), 3600.0).unwrap_err();
    assert_eq!((e.code, e.data["total_sprites"].as_u64()), (codes::BAD_STATE, Some(MAX_DEBUG_SPRITES as u64 - 10)));
    draw(&mut app, many(10), 3600.0).unwrap();
    // the frame is full of them: what a feeder gives now is dropped and counted
    assert_eq!(feed(&mut app, "late", &[at(1.0, 0.0, 0.0), at(2.0, 0.0, 0.0)]), 2);
    app.update(0.0);
    let f = frame(&app);
    assert_eq!((f.sprites.len(), f.stats.sprites.drawn, f.stats.sprites.dropped), (MAX_SPRITES, MAX_SPRITES, 2));
    assert!(f.sprites.iter().all(|s| s.pos == [0.0, 0.0, 0.0]));
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["sprites_total"]["dropped"], 2);
    // with room for one, the first fed gets it
    app.call("render.draw", json!({"sprites": many(MAX_DEBUG_SPRITES - 1), "seconds": 3600, "clear": true})).unwrap();
    feed(&mut app, "late", &[at(1.0, 0.0, 0.0), at(2.0, 0.0, 0.0)]);
    app.update(0.0);
    let f = frame(&app);
    assert_eq!((f.sprites.len(), f.stats.sprites.dropped), (MAX_SPRITES, 1));
    assert_eq!(f.sprites.iter().filter(|s| s.pos[0] != 0.0).map(|s| s.pos[0]).collect::<Vec<_>>(), [1.0]);
    // code that adds directly is capped as well
    let mut dd = app.world.runtime_mut::<DebugDraw>().unwrap();
    assert!(dd.sprite(at(0.0, 0.0, 0.0), 10.0));
    assert!(!dd.sprite(at(0.0, 0.0, 0.0), 10.0));
    assert_eq!(dd.sprites.len(), MAX_DEBUG_SPRITES);
}

/// What a system inside a tick was answered by `render.draw`, and what it is to draw there.
#[derive(Default)]
struct InTick {
    /// How many sprites, texts and lines each call of the tick draws (one call for each).
    calls: Vec<usize>,
    seconds: f64,
    told: Vec<Result<Value, String>>,
}

/// An app whose Tick system draws what [`InTick`] says, as a script's hook would.
fn drawing_in_ticks(calls: Vec<usize>, seconds: f64) -> App {
    let mut app = app();
    camera(&mut app);
    app.world.insert_runtime(InTick { calls, seconds, told: Vec::new() });
    app.add_system(Stage::Tick, "test.draw", 0, |app| {
        let (calls, seconds) = {
            let t = app.world.runtime::<InTick>().unwrap();
            (t.calls.clone(), t.seconds)
        };
        for n in calls {
            let sprites = Value::Array(vec![json!({"pos": [0, 0, 0], "half_length": 0.002}); n]);
            let texts = Value::Array(vec![json!({"pos": [0, 0, 0], "text": "x"}); n.min(1)]);
            let lines = Value::Array(vec![json!({"a": [0, 0, 0], "b": [1, 0, 0]}); n.min(1)]);
            let r = app.call("render.draw", json!({"sprites": sprites, "texts": texts, "lines": lines, "seconds": seconds}));
            app.world.runtime_mut::<InTick>().unwrap().told.push(r.map_err(|e| format!("{}: {}", e.code, e.message)));
        }
    });
    app
}

/// Drawn inside a tick (a script's hook, a game system), `render.draw` answers from the call
/// alone: what is live depends on the frames that ran, and a tick must not see those.
/// - Its reply has what the call drew and the limits, no totals of what is live.
/// - It is never refused for what is live: with a frame after every tick, with none, with a
///   list that is full, the replies are the same.
/// - "One frame" (`seconds: 0`) is every picture of the world as the tick left it: in all the
///   frames until the next tick, gone with the next tick, and nothing piles up without frames.
#[test]
fn render_draw_inside_a_tick_does_not_see_the_frames() {
    let run = |frames: usize| {
        let mut app = drawing_in_ticks(vec![3], 0.0);
        let mut seen = Vec::new();
        for _ in 0..200 {
            assert_eq!(app.step(1), 1);
            for _ in 0..frames {
                app.update(0.0);
                let f = frame(&app);
                seen.push((f.sprites.len(), f.texts.len(), f.stats.debug_sprites, f.stats.debug_texts, f.stats.debug_lines));
            }
        }
        let live = {
            let dd = app.world.runtime::<DebugDraw>().unwrap();
            (dd.sprites.len(), dd.texts.len(), dd.lines.len(), dd.dropped)
        };
        let told = app.world.runtime::<InTick>().unwrap().told.clone();
        (app, told, seen, live)
    };
    let (mut app, told, seen, live) = run(0);
    assert_eq!(told.len(), 200);
    let reply = told[0].clone().unwrap();
    assert_eq!(
        reply,
        json!({"lines": 1, "texts": 1, "sprites": 3, "max_lines": gv_render::settings::MAX_DEBUG_LINES,
            "max_texts": gv_render::settings::MAX_DEBUG_TEXTS, "max_sprites": MAX_DEBUG_SPRITES}),
        "no totals of what is live"
    );
    assert!(told.iter().all(|r| *r == told[0]), "200 ticks without a frame: every call is answered the same");
    assert!(seen.is_empty());
    assert_eq!(live, (3, 1, 1, 0), "what the last tick drew is all that is live: nothing piled up, nothing was dropped");
    // The pictures of the world as that tick left it: every frame until the next tick.
    for _ in 0..3 {
        app.update(0.0);
        let f = frame(&app);
        assert_eq!((f.sprites.len(), f.texts.len(), f.stats.debug_sprites, f.stats.debug_texts, f.stats.debug_lines), (3, 1, 3, 1, 1));
    }
    // A tick that draws nothing: what the tick before drew for one frame is gone.
    app.world.runtime_mut::<InTick>().unwrap().calls.clear();
    assert_eq!(app.step(1), 1);
    app.update(0.0);
    let f = frame(&app);
    assert_eq!((f.sprites.len(), f.texts.len(), f.stats.debug_sprites), (0, 0, 0));
    assert_eq!(app.world.runtime::<DebugDraw>().unwrap().sprites.len(), 0, "and it is not kept");
    // With one frame after every tick and with three: the same replies, and every frame has
    // what its tick drew.
    for frames in [1, 3] {
        let (_, watched, seen, live) = run(frames);
        assert_eq!(watched, told, "{frames} frames a tick");
        assert_eq!(seen.len(), 200 * frames);
        assert!(seen.iter().all(|s| *s == (3, 1, 3, 1, 1)), "{frames} frames a tick: {:?}", seen.iter().find(|s| **s != (3, 1, 3, 1, 1)));
        assert_eq!(live, (3, 1, 1, 0));
    }
}

/// Inside a tick a call that does not fit is not refused for what is live: what does not fit
/// is dropped and counted (`render.stats.debug_dropped`), the reply is the same, and a call
/// between ticks is still refused whole. Only a call that could never fit is refused inside
/// a tick, which the call alone decides.
#[test]
fn render_draw_inside_a_tick_drops_what_does_not_fit() {
    // Two calls in every tick that fit only one after the other's "one frame" is gone.
    let n = MAX_DEBUG_SPRITES - 1;
    let mut app = drawing_in_ticks(vec![n, n], 0.0);
    assert_eq!(app.step(3), 3);
    let told = app.world.runtime::<InTick>().unwrap().told.clone();
    assert_eq!(told.len(), 6);
    assert!(told.iter().all(|r| r.as_ref().is_ok_and(|r| r["sprites"] == n && r.get("total_sprites").is_none())), "{:?}", told[1]);
    let live = app.world.runtime::<DebugDraw>().unwrap().sprites.len();
    assert_eq!(live, MAX_DEBUG_SPRITES, "the list is full of what the last tick drew");
    // every tick: the second call's sprites but one, and its text (a tick's texts fit)
    let dropped = 3 * (n as u64 - 1);
    let s = app.call("render.stats", json!({})).unwrap();
    assert_eq!(s["debug_dropped"], dropped, "{s}");
    // between ticks the call is refused whole, as before, and says what is live
    let e = draw(&mut app, json!([{"pos": [0, 0, 0], "half_length": 0.002}]), 1.0).unwrap_err();
    assert_eq!((e.code, e.data["total_sprites"].as_u64()), (codes::BAD_STATE, Some(MAX_DEBUG_SPRITES as u64)), "{e:?}");
    // Items that live for seconds pile up while no frame runs (their time is the display's):
    // the calls are answered the same when the list is full, and the rest is counted.
    let mut app = drawing_in_ticks(vec![4096], 3600.0);
    assert_eq!(app.step(6), 6);
    let told = app.world.runtime::<InTick>().unwrap().told.clone();
    assert!(told.iter().all(|r| r.is_ok() && *r == told[0]), "{:?}", told[5]);
    let dd = app.world.runtime::<DebugDraw>().unwrap();
    assert_eq!((dd.sprites.len(), dd.dropped), (MAX_DEBUG_SPRITES, 6 * 4096 - MAX_DEBUG_SPRITES as u64));
    drop(dd);
    // A call that could never fit is refused by its own size, the same in every tick.
    let mut app = drawing_in_ticks(vec![MAX_DEBUG_SPRITES + 1], 0.0);
    assert_eq!(app.step(2), 2);
    let told = app.world.runtime::<InTick>().unwrap().told.clone();
    assert!(told[0].as_ref().is_err_and(|e| e.contains("more items in one call")), "{:?}", told[0]);
    assert_eq!(told[0], told[1]);
    assert!(app.world.runtime::<DebugDraw>().unwrap().sprites.is_empty());
}

/// The method says what it takes: documented fields with their ranges, no unknown fields.
#[test]
fn the_sprite_fields_are_documented_in_the_schema() {
    let mut app = app();
    let d = app.call("rpc.discover", json!({"method": "render.draw"})).unwrap();
    let text = d.to_string();
    for needle in ["half_length", "half_width", "axis", "0..16", "0..1000", "dot", "puff", "spark", "alpha", "add", "0..31", "16384"] {
        assert!(text.contains(needle), "the schema of render.draw does not mention {needle}: {text}");
    }
    // the example of the method is one that works
    let m = &d["methods"][0];
    assert!(m["example"]["sprites"].is_array(), "{m}");
    let r = app.call("render.draw", m["example"].clone()).unwrap();
    assert_eq!(r["sprites"], 1);
}

/// Presentation is never state: with sprites fed in every frame and drawn through
/// `render.draw`, with frames or without, the state hash and the snapshot are the same, and
/// the world has no component or resource of theirs.
#[test]
fn the_state_hash_is_the_same_with_and_without_sprites() {
    let scene = |app: &mut App| {
        gv_render::demo::spawn_showcase(app);
        camera(app);
    };
    // without sprites, without frames
    let mut plain = app();
    scene(&mut plain);
    plain.step(20);
    // with sprites from a feeder system and from render.draw, a frame after every tick
    let mut busy = app();
    scene(&mut busy);
    busy.add_system(Stage::Frame, "test.feed", -10, |app| {
        let tick = app.world.tick;
        let mut s = app.world.runtime_mut::<Sprites>().unwrap();
        let mut f = s.feed("test");
        for i in 0..200 {
            f.push(Sprite { blend: SpriteBlend::Add, shape: SpriteShape::Spark, ..at(i as f32 * 0.01, tick as f32 * 0.01, 0.0) });
        }
        f.push(at(f32::NAN, 0.0, 0.0));
    });
    for _ in 0..20 {
        busy.step(1);
        busy.call("render.draw", json!({"sprites": [{"pos": [0, 0, 0], "half_length": 0.01, "shape": "puff"}], "seconds": 1})).unwrap();
        let _ = busy.call("render.draw", json!({"sprites": [{"pos": [0, 0, 0], "half_length": -1}]}));
        busy.update(0.0);
        let f = frame(&busy);
        assert!(f.stats.debug_sprites >= 1 && f.sprites.len() == 200 + f.stats.debug_sprites, "{:?}", f.stats.sprites);
        assert_eq!(f.stats.sprites.invalid, 1);
    }
    assert!(frame(&busy).stats.sprites.drawn > 200);
    assert_eq!(plain.world.tick, busy.world.tick);
    assert_eq!(plain.state_hash_hex(), busy.state_hash_hex());
    assert_eq!(plain.snapshot().unwrap(), busy.snapshot().unwrap());
    // nothing of the sprites is a component or a resource of the world
    let names = busy.call("world.schemas", json!({})).unwrap().to_string().to_lowercase();
    assert!(!names.contains("sprite"), "{names}");
    // a restore does not bring sprites back or lose the source
    let snap = busy.snapshot().unwrap();
    busy.restore(&snap).unwrap();
    busy.update(0.0);
    assert!(frame(&busy).stats.sprites.drawn > 200);
    assert_eq!(plain.state_hash_hex(), busy.state_hash_hex());
}

/// Extraction with sprites changes nothing: a fresh extraction (as `render.stats` makes one)
/// neither consumes what was fed nor marks it as drawn.
#[test]
fn a_fresh_extraction_does_not_consume_the_sprites() {
    let mut app = app();
    camera(&mut app);
    feed(&mut app, "test", &[at(0.0, 0.0, 0.0), at(1.0, 0.0, 0.0)]);
    for _ in 0..3 {
        assert_eq!(app.call("render.stats", json!({})).unwrap()["stats"]["sprites"]["drawn"], 2);
        assert_eq!(gv_render::extract::extract(&mut app).sprites.len(), 2);
    }
    // more can still be fed for the same frame
    feed(&mut app, "test", &[at(2.0, 0.0, 0.0)]);
    app.update(0.0);
    assert_eq!(frame(&app).sprites.len(), 3);
}
