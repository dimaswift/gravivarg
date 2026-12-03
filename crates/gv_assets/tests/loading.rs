//! Loading: decoders (incl. a generated SolidCraft-style GLB), async completion via poll,
//! priorities, the loading gate, cancellation, LRU eviction and hot reload.
mod common;
use common::*;
use gv_assets::{
    AssetData, AssetPath, Assets, AssetsConfig, LoadState, MeshData, PartDef, Priority, Vertex,
    decode::DecodeKind,
    glb,
    io::SyncBackend,
    types::{Collider2D, encode_collider, encode_mesh},
};
use gv_core::{Stage, codes, json};
use serde_json::Value;
use std::{cell::Cell, rc::Rc};

fn id(p: &str) -> gv_assets::AssetId {
    AssetPath::parse(p).unwrap().id()
}

/// A GLB like SolidCraft writes: millimetres, Z up, root node rotated -90° about X and scaled
/// 0.001. Two primitives (with/without normals, two materials), a mirrored instance and a
/// collider helper node that must be skipped.
fn solidcraft_like_glb() -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let f32s = |bin: &mut Vec<u8>, v: &[f32]| {
        let off = bin.len();
        for x in v {
            bin.extend(x.to_le_bytes());
        }
        (off, bin.len() - off)
    };
    // triangle in the CAD XY plane (normal +Z), mm
    let (p_off, p_len) = f32s(&mut bin, &[0.0, 0.0, 0.0, 100.0, 0.0, 0.0, 0.0, 100.0, 0.0]);
    let (n_off, n_len) = f32s(&mut bin, &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    let i_off = bin.len();
    for i in [0u16, 1, 2] {
        bin.extend(i.to_le_bytes());
    }
    bin.extend([0, 0]); // pad to 4
    let g = json!({
        "asset": {"version": "2.0", "generator": "test"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [
            {"name": "root", "rotation": [-std::f64::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f64::consts::FRAC_1_SQRT_2],
             "scale": [0.001, 0.001, 0.001], "children": [1, 2, 3, 4]},
            {"name": "body", "mesh": 0, "translation": [10.0, 0.0, 0.0]},
            {"name": "col.body", "mesh": 0},
            {"name": "mirrored", "mesh": 1, "scale": [-1.0, 1.0, 1.0], "translation": [0.0, 0.0, 5.0]},
            {"name": "ref_axis", "mesh": 1}
        ],
        "meshes": [
            {"name": "body", "primitives": [
                {"attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2, "material": 0},
                {"attributes": {"POSITION": 0}}
            ]},
            {"name": "plate", "primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2, "material": 0}]}
        ],
        "materials": [{"name": "pm/brushed_steel?tint=#b0b4ba"}],
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": p_off, "byteLength": p_len},
            {"buffer": 0, "byteOffset": n_off, "byteLength": n_len},
            {"buffer": 0, "byteOffset": i_off, "byteLength": 6}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5123, "count": 3, "type": "SCALAR"}
        ]
    });
    glb::encode_glb(&g, &bin)
}

fn tri_mesh() -> MeshData {
    let v = |x: f32, y: f32| Vertex { pos: [x, y, 0.0], normal: [0.0, 0.0, 1.0] };
    MeshData::single(vec![v(0.0, 0.0), v(1.0, 0.0), v(0.0, 1.0)], vec![0, 1, 2], "pm/default")
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-6)
}

fn cross(u: [f32; 3], v: [f32; 3]) -> [f32; 3] {
    [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
}

#[test]
fn glb_decode_solidcraft_conventions() {
    let m = glb::decode_glb(&solidcraft_like_glb()).unwrap();
    // body (normals) 3 + body (flat) 3 + mirrored plate 3; helpers skipped
    assert_eq!(m.vertices.len(), 9, "{m:?}");
    assert_eq!(m.triangle_count(0), 3);
    let mats: Vec<&str> = m.lods[0].iter().map(|s| s.material.as_str()).collect();
    assert_eq!(mats, ["pm/brushed_steel?tint=#b0b4ba", glb::DEFAULT_MATERIAL]);
    // engine = (x_cad, z_cad, -y_cad) / 1000 (+ child translation 10 mm on CAD X)
    let p: Vec<[f32; 3]> = m.vertices.iter().map(|v| v.pos).collect();
    assert!(close(p[0], [0.01, 0.0, 0.0]) && close(p[1], [0.11, 0.0, 0.0]) && close(p[2], [0.01, 0.0, -0.1]), "{p:?}");
    // CAD +Z normal -> engine +Y (and flat normals agree)
    for v in &m.vertices[..6] {
        assert!(close(v.normal, [0.0, 1.0, 0.0]), "{v:?}");
    }
    // Every triangle's winding agrees with its vertex normals (mirrored instance flipped).
    for s in &m.lods[0] {
        for t in m.indices[s.first_index as usize..(s.first_index + s.index_count) as usize].chunks(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| m.vertices[i as usize]);
            let u = [b.pos[0] - a.pos[0], b.pos[1] - a.pos[1], b.pos[2] - a.pos[2]];
            let v = [c.pos[0] - a.pos[0], c.pos[1] - a.pos[1], c.pos[2] - a.pos[2]];
            let g = cross(u, v);
            let d = g[0] * a.normal[0] + g[1] * a.normal[1] + g[2] * a.normal[2];
            assert!(d > 0.0, "winding disagrees with normal: {t:?}");
        }
    }
    let mirrored = &m.vertices[6..];
    assert!(mirrored.iter().all(|v| v.pos[0] <= 1e-9), "mirrored in X: {mirrored:?}");
    assert!(close(m.aabb[0], [-0.1, 0.0, -0.1]) && close(m.aabb[1], [0.11, 0.005, 0.0]), "{:?}", m.aabb);

    // Malformed input never panics.
    let good = solidcraft_like_glb();
    for cut in [0, 12, 20, good.len() / 2, good.len() - 4] {
        assert!(glb::decode_glb(&good[..cut]).is_err());
    }
    let mut big = good.clone();
    let s = String::from_utf8_lossy(&big).replace("\"count\":3", "\"count\":9999999999999");
    big = s.into_bytes();
    assert!(glb::decode_glb(&big).is_err());
}

/// `verts` positions in one accessor, one mesh of `prims` primitives that all use it, and a root
/// node listing the mesh node `copies` times (a DAG: every reference is decoded again).
fn glb_bomb(verts: usize, prims: usize, copies: usize) -> Vec<u8> {
    let mut bin = Vec::new();
    for i in 0..verts {
        for v in [(i % 100) as f32, (i / 100) as f32, 0.0f32] {
            bin.extend(v.to_le_bytes());
        }
    }
    let primitives: Vec<Value> = (0..prims).map(|_| json!({"attributes": {"POSITION": 0}})).collect();
    let g = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "root", "children": vec![1; copies]}, {"name": "m", "mesh": 0}],
        "meshes": [{"primitives": primitives}],
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": bin.len()}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": verts, "type": "VEC3"}]
    });
    glb::encode_glb(&g, &bin)
}

/// assets-4: instancing one mesh many times must not expand a small file into gigabytes; the
/// decode fails quickly with an actionable error instead.
#[test]
fn glb_instancing_bomb_is_capped() {
    // Fine: 30 instances of 10 x 300 vertices.
    let m = glb::decode_glb(&glb_bomb(300, 10, 30)).unwrap();
    assert_eq!(m.vertices.len(), 300 * 10 * 30);
    // A 36 KB file asking for 3000 x 10 x 10_000 = 300 M vertices.
    let bomb = glb_bomb(3000, 10, 10_000);
    assert!(bomb.len() < 64 * 1024);
    let e = glb::decode_glb(&bomb).unwrap_err();
    assert!(e.contains("would exceed 4194304 vertices"), "{e}");
    // Reads that emit nothing (zero indices) are bounded too.
    let mut bin = Vec::new();
    for i in 0..3000 {
        for v in [i as f32, 0.0f32, 0.0] {
            bin.extend(v.to_le_bytes());
        }
    }
    let primitives: Vec<Value> = (0..10).map(|_| json!({"attributes": {"POSITION": 0}, "indices": 1})).collect();
    let g = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "root", "children": vec![1; 50_000]}, {"name": "m", "mesh": 0}],
        "meshes": [{"primitives": primitives}],
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": [{"buffer": 0, "byteLength": bin.len()}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3000, "type": "VEC3"},
            {"bufferView": 0, "componentType": 5125, "count": 0, "type": "SCALAR"}
        ]
    });
    let e = glb::decode_glb(&glb::encode_glb(&g, &bin)).unwrap_err();
    assert!(e.contains("accessor elements"), "{e}");
}

/// gap3-9: integers above u32::MAX are rejected identically natively and on wasm32 (where
/// `as usize` used to wrap 2^32+3 to 3 and load a different mesh), and a huge chunk length is
/// an error, not an overflow panic.
#[test]
fn glb_oversized_integers_fail_the_same_everywhere() {
    let good = solidcraft_like_glb();
    assert!(glb::decode_glb(&good).is_ok());
    let json_len = u32::from_le_bytes(good[12..16].try_into().unwrap()) as usize;
    let bin_len = u32::from_le_bytes(good[20 + json_len..24 + json_len].try_into().unwrap()) as usize;
    let bin = &good[28 + json_len..28 + json_len + bin_len];
    let edit = |pointer: &str, v: u64| {
        let mut g: Value = serde_json::from_slice(&good[20..20 + json_len]).unwrap();
        *g.pointer_mut(pointer).unwrap_or_else(|| panic!("{pointer}")) = json!(v);
        glb::encode_glb(&g, bin)
    };
    let cases = [
        (edit("/accessors/0/count", (1 << 32) + 3), "accessor 0 count 4294967299 is too large"),
        (edit("/bufferViews/0/byteOffset", 1 << 32), "bufferView 0 byteOffset 4294967296 is too large"),
        (edit("/meshes/0/primitives/0/attributes/POSITION", 1 << 32), "accessor index 4294967296 is too large"),
        (edit("/nodes/1/mesh", 1 << 32), "mesh 4294967296 does not exist"),
        (edit("/nodes/0/children/0", (1 << 32) + 1), "node 4294967297 does not exist"),
    ];
    for (bytes, want) in cases {
        let e = glb::decode_glb(&bytes).unwrap_err();
        assert!(e.contains(want), "want '{want}', got '{e}'");
    }
    // A chunk length near u32::MAX (overflowed `o + 8 + len` on wasm32).
    let mut b = good.clone();
    b[12..16].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    assert_eq!(glb::decode_glb(&b).unwrap_err(), "glb: chunk extends past end of file");
}

#[test]
fn decoders_through_the_cache() {
    let root = tmp_dir("decoders");
    let d = package(&root, "game", "1.0.0", "");
    let mesh = tri_mesh();
    write(&d, "meshes/tri.gvmesh", encode_mesh(&mesh));
    let col = Collider2D { convex_parts: vec![vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]], outlines: vec![], z_range: [0.0, 0.1], area: 0.5 };
    write(&d, "colliders/tri.gvcol", encode_collider(&col));
    write(
        &d,
        "parts/tri.part.json",
        r#"{"name": "tri", "mesh": "/meshes/tri.gvmesh", "collider": "/colliders/tri.gvcol", "mass": 1.5, "anchors": {"axle": [0, 0]}}"#,
    );
    write(&d, "parts/bad.part.json", r#"{"name": "bad", "mesh": "/meshes/tri.gvmesh", "mass": -1}"#);
    write(&d, "meshes/gear.glb", solidcraft_like_glb());
    write(&d, "meshes/broken.glb", b"glTF....");
    write(&d, "meshes/broken.gvmesh", b"GVMESH01\xff\xff\xff");
    write(&d, "notes.txt", "plain bytes");
    let mut app = app_with(vec![root]);
    let paths = [
        "/meshes/tri.gvmesh",
        "/colliders/tri.gvcol",
        "/parts/tri.part.json",
        "/parts/bad.part.json",
        "/meshes/gear.glb",
        "/meshes/broken.glb",
        "/meshes/broken.gvmesh",
        "/notes.txt",
    ];
    for p in paths {
        app.call("assets.request", json!({"path": p})).unwrap();
    }
    settle(&mut app);
    let a = app.world.runtime::<Assets>().unwrap();
    assert_eq!(*a.mesh(id("/meshes/tri.gvmesh")).unwrap(), mesh);
    assert_eq!(*a.collider(id("/colliders/tri.gvcol")).unwrap(), col);
    let part: std::sync::Arc<PartDef> = a.part(id("/parts/tri.part.json")).unwrap();
    assert_eq!(part.mass, Some(1.5));
    assert_eq!(part.anchors["axle"], [0.0, 0.0]);
    assert!(matches!(a.state(id("/parts/bad.part.json")), LoadState::Failed(m) if m.contains("mass")));
    let gear = a.mesh(id("/meshes/gear.glb")).unwrap();
    assert_eq!(gear.triangle_count(0), 3);
    assert!(matches!(a.state(id("/meshes/broken.glb")), LoadState::Failed(_)));
    assert!(matches!(a.state(id("/meshes/broken.gvmesh")), LoadState::Failed(m) if m.contains("gvmesh")));
    assert!(matches!(a.data(id("/notes.txt")), Some(AssetData::Bytes(b)) if &*b == b"plain bytes"));
    assert_eq!(DecodeKind::for_path("/x/y.part.json"), DecodeKind::Part);
    #[cfg(not(target_os = "emscripten"))]
    assert_eq!(a.stats().decodes_main_thread, 0, "native decodes run on IO workers");
    drop(a);
    let info = app.call("assets.info", json!({"path": "/meshes/gear.glb"})).unwrap();
    assert_eq!(info["data"]["kind"], "mesh");
    assert_eq!(info["data"]["triangles_lod0"], 3);
    let info = app.call("assets.info", json!({"path": "/meshes/broken.glb"})).unwrap();
    assert_eq!(info["entry"]["state"], "failed");
    let failed = app.call("assets.list", json!({"state": "failed"})).unwrap();
    assert_eq!(failed["total"], 3, "{failed:#}");
}

#[test]
fn async_loads_complete_via_poll() {
    let root = tmp_dir("async");
    let d = package(&root, "game", "1.0.0", "");
    for i in 0..20 {
        write(&d, &format!("data/f{i:02}.bin"), vec![i as u8; 1000 + i]);
    }
    let mut a = Assets::with_backend(vec![root], gv_assets::io::default_backend(), config());
    assert!(a.is_mounted(), "sync mounting natively and with NODERAWFS");
    let ids: Vec<_> = (0..20).map(|i| a.request(&format!("/data/f{i:02}.bin"), Priority::Normal).unwrap()).collect();
    assert!(ids.iter().all(|&i| a.state(i) != LoadState::Ready), "nothing completes before poll");
    assert!(ids.iter().all(|&i| a.generation(i) == 0));
    let mut polls = 0;
    while !a.is_idle() {
        a.poll();
        polls += 1;
        assert!(polls < 100_000);
        #[cfg(not(target_os = "emscripten"))]
        std::thread::sleep(std::time::Duration::from_micros(50));
    }
    for (i, &aid) in ids.iter().enumerate() {
        assert_eq!(a.state(aid), LoadState::Ready);
        assert_eq!(a.bytes(aid).unwrap().len(), 1000 + i);
        assert_eq!(a.generation(aid), 1);
    }
    let s = a.stats();
    assert_eq!(s.loads_completed, 20);
    assert_eq!(s.bytes_read_total, (0..20).map(|i| 1000 + i as u64).sum::<u64>());
    // Requesting again is a no-op; the cache answers.
    a.request("/data/f00.bin", Priority::High).unwrap();
    assert!(a.is_idle());
}

#[test]
fn priorities_order_submissions() {
    let root = tmp_dir("priorities");
    let d = package(&root, "game", "1.0.0", "");
    for n in ["a", "b", "c", "d"] {
        write(&d, &format!("{n}.txt"), n);
    }
    let cfg = AssetsConfig { max_in_flight: 1, ..config() };
    let mut a = Assets::with_backend(vec![root], Box::new(SyncBackend::new()), cfg);
    let ia = a.request("/a.txt", Priority::Low).unwrap(); // takes the only IO slot
    let ib = a.request("/b.txt", Priority::Low).unwrap();
    let ic = a.request("/c.txt", Priority::Critical).unwrap();
    let id_ = a.request("/d.txt", Priority::High).unwrap();
    let mut order = Vec::new();
    while !a.is_idle() {
        a.poll();
        for (n, i) in [("a", ia), ("b", ib), ("c", ic), ("d", id_)] {
            if a.state(i) == LoadState::Ready && !order.contains(&n) {
                order.push(n);
            }
        }
    }
    assert_eq!(order, ["a", "c", "d", "b"]);
}

#[test]
fn sim_pending_gates_ticks() {
    let root = tmp_dir("gate");
    let d = package(&root, "game", "1.0.0", "");
    write(
        &d,
        "colliders/ground.gvcol",
        encode_collider(&Collider2D { convex_parts: vec![vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]], ..Default::default() }),
    );
    write(&d, "music.bin", vec![7u8; 4096]);
    // Without mount-time preload (the browser's view of a file nobody preloaded): a Critical
    // request is asynchronous and holds the gate until it completes.
    let cfg = AssetsConfig { preload: false, ..config() };
    let mut app = app_with_assets(Assets::with_backend(vec![root], Box::new(SyncBackend::new()), cfg));
    let ticks = Rc::new(Cell::new(0u32));
    let t = ticks.clone();
    app.add_system(Stage::Tick, "test.count", 0, move |_| t.set(t.get() + 1));
    assert_eq!(gv_assets::sim_pending(&app), 0);

    // Normal priority never gates; Critical does until it is ready (or failed).
    app.call("assets.request", json!({"path": "/music.bin", "priority": "low"})).unwrap();
    let r = app.call("assets.request", json!({"path": "/colliders/ground.gvcol", "priority": "critical"})).unwrap();
    assert_eq!(r["sim_pending"], 1);
    app.call("assets.request", json!({"path": "/colliders/missing.gvcol", "priority": "critical"})).unwrap();
    // The engine's frame loop: pump IO, tick only when the gate is open.
    let mut gated_frames = 0;
    for _ in 0..10 {
        if gv_assets::sim_pending(&app) > 0 {
            gated_frames += 1;
        } else {
            app.tick();
        }
        gv_assets::pump(&mut app);
    }
    assert_eq!(gated_frames, 1);
    assert_eq!(ticks.get(), 9);
    let a = app.world.runtime::<Assets>().unwrap();
    assert!(a.collider(id("/colliders/ground.gvcol")).is_some());
    assert!(matches!(a.state(id("/colliders/missing.gvcol")), LoadState::Failed(_)), "failures open the gate");
    assert!(a.info(id("/colliders/ground.gvcol")).unwrap().pinned, "critical assets are pinned");
    drop(a);
    assert_eq!(app.perf.gauges.get("assets.sim_pending").copied(), Some(0.0));
}

#[test]
fn cancellation_and_lru_eviction() {
    let root = tmp_dir("lru");
    let d = package(&root, "game", "1.0.0", "");
    for n in 0..6 {
        write(&d, &format!("blob{n}.bin"), vec![n as u8; 1000]);
    }
    let cfg = AssetsConfig { memory_budget: 3500, ..config() };
    let mut a = Assets::with_backend(vec![root], Box::new(SyncBackend::new()), cfg);
    let pinned = a.request("/blob0.bin", Priority::Normal).unwrap();
    a.poll();
    a.pin(pinned, true);
    let ids: Vec<_> = (1..6).map(|n| a.request(&format!("/blob{n}.bin"), Priority::Normal).unwrap()).collect();
    a.poll();
    // Loaded in this poll = in use: nothing is evicted yet (assets-17).
    let state = |a: &Assets| ids.iter().map(|&i| a.state(i) == LoadState::Ready).collect::<Vec<_>>();
    assert_eq!(a.bytes_cached(), 6000);
    assert_eq!(state(&a), [true; 5]);
    a.poll();
    // 6000 bytes loaded, budget 3500, none used since: least recently used unpinned ones go first.
    assert_eq!(a.bytes_cached(), 3000);
    assert_eq!(a.state(pinned), LoadState::Ready, "pinned survives");
    assert_eq!(state(&a), [false, false, false, true, true], "blob1..3 (oldest) evicted");
    assert_eq!(a.state(ids[0]), LoadState::Unknown);
    assert_eq!(a.generation(ids[0]), 1, "generation survives eviction");
    assert_eq!(a.stats().evictions, 3);
    // Touching blob4 makes blob5 the least recently used.
    let _ = a.bytes(ids[3]);
    a.request("/blob1.bin", Priority::Normal).unwrap();
    a.poll();
    assert_eq!(state(&a), [true, false, false, true, false]);
    assert_eq!(a.generation(ids[0]), 2, "re-loaded after eviction");

    // Cancel a queued load: never completes.
    let q = a.request("/blob2.bin", Priority::Low).unwrap();
    assert!(a.cancel(q));
    a.poll();
    assert_eq!(a.state(q), LoadState::Unknown);
    assert!(!a.cancel(q));
}

#[test]
fn api_errors_and_queries() {
    let root = tmp_dir("api");
    let d = package(&root, "game", "1.0.0", "");
    write(&d, "a.txt", "aaa");
    let mut app = app_with(vec![root]);
    let r = app.call("assets.request", json!({"path": "game:/a.txt", "wait": true})).unwrap();
    assert_eq!(r["entry"]["state"], "ready");
    let e = app.call("assets.list", json!({"state": "done"})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.data["hint"].is_string());
    let e = app.call("assets.list", json!({"source": "disk"})).unwrap_err();
    assert!(e.data["hint"].is_string());
    let e = app.call("assets.request", json!({"path": "/a.txt", "priority": "urgent"})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    let e = app.call("assets.reload", json!({"path": "/never.txt"})).unwrap_err();
    assert!(e.data["hint"].is_string(), "{e:?}");
    let cache = app.call("assets.list", json!({"source": "cache"})).unwrap();
    assert_eq!(cache["items"][0]["path"], "game:/a.txt");
    // u64 params: the same answer natively and in wasm (usize is 32-bit there).
    let big = app.call("assets.list", json!({"source": "cache", "limit": 4294967296u64, "offset": 4294967296u64})).unwrap();
    assert_eq!(big["items"].as_array().unwrap().len(), 0, "{big}");
    let s = app.call("assets.stats", json!({})).unwrap();
    assert_eq!(s["ready"], 1);
    let c = app.call("assets.cancel", json!({"path": "game:/a.txt"})).unwrap();
    assert_eq!(c["removed"], true);
    // in-memory assets
    app.world.runtime_mut::<Assets>().unwrap().insert_bytes("mem:/x.bin", vec![1, 2, 3]).unwrap();
    let info = app.call("assets.info", json!({"path": "mem:/x.bin"})).unwrap();
    assert_eq!(info["entry"]["in_memory"], true);
    let e = app.call("assets.reload", json!({"path": "mem:/x.bin"})).unwrap_err();
    assert!(e.message.contains("memory"), "{e:?}");
    let methods: Value = app.call("rpc.discover", json!({})).unwrap();
    let text = methods.to_string();
    for m in [
        "assets.packages",
        "assets.list",
        "assets.info",
        "assets.request",
        "assets.reload",
        "assets.stats",
        "assets.enable_package",
        "scene.load",
        "scene.save",
        "scene.spawn",
        "scene.list",
    ] {
        assert!(text.contains(m), "{m} missing from rpc.discover");
    }
}

/// Native hot reload: mtime/size polling, reload, generation bump.
#[cfg(not(target_os = "emscripten"))]
#[test]
fn hot_reload_bumps_generation() {
    let root = tmp_dir("hot");
    let d = package(&root, "game", "1.0.0", "");
    write(&d, "cfg/tuning.json", r#"{"speed": 1}"#);
    write(&d, "meshes/m.gvmesh", encode_mesh(&tri_mesh()));
    let cfg = AssetsConfig { hot_reload: true, hot_reload_interval_s: 0.0, ..config() };
    let mut app = app_with_assets(Assets::with_backend(vec![root], gv_assets::io::default_backend(), cfg));
    app.call("assets.request", json!({"path": "/cfg/tuning.json", "wait": true})).unwrap();
    app.call("assets.request", json!({"path": "/meshes/m.gvmesh", "wait": true})).unwrap();
    let tid = id("/cfg/tuning.json");
    assert_eq!(app.world.runtime::<Assets>().unwrap().generation(tid), 1);

    write(&d, "cfg/tuning.json", r#"{"speed": 2.5}"#); // different size => stamp changes even with coarse mtimes
    let t0 = std::time::Instant::now();
    loop {
        app.update(0.0); // Frame stage: assets.poll -> hot reload sweep
        if app.world.runtime::<Assets>().unwrap().generation(tid) == 2 {
            break;
        }
        assert!(t0.elapsed().as_secs() < 10, "hot reload did not happen");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let a = app.world.runtime::<Assets>().unwrap();
    assert_eq!(&*a.bytes(tid).unwrap(), br#"{"speed": 2.5}"#);
    assert_eq!(a.stats().hot_reloads, 1);
    drop(a);

    // A broken edit keeps the previous version (and reports the error).
    write(&d, "meshes/m.gvmesh", b"GVMESH01garbage");
    let mid = id("/meshes/m.gvmesh");
    let t0 = std::time::Instant::now();
    loop {
        app.update(0.0);
        if app.world.runtime::<Assets>().unwrap().info(mid).unwrap().error.is_some() {
            break;
        }
        assert!(t0.elapsed().as_secs() < 10);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let a = app.world.runtime::<Assets>().unwrap();
    assert_eq!(a.state(mid), LoadState::Ready);
    assert_eq!(a.generation(mid), 1);
    assert!(a.mesh(mid).is_some());
    drop(a);

    // Explicit reload via the API.
    write(&d, "cfg/tuning.json", r#"{"speed": 3}"#);
    let r = app.call("assets.reload", json!({"path": "/cfg/tuning.json"})).unwrap();
    assert_eq!(r["entry"]["generation"], 3, "{r:#}");
}
