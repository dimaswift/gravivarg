//! Performance measurements quoted in docs/systems/assets.md. Ignored by default; run with
//! `cargo test -p gv_assets --release --test perf -- --ignored --nocapture`
//! (and `cargo wtest -p gv_assets --release --test perf -- --ignored --nocapture` for wasm/node).
mod common;
use common::*;
use gv_assets::{Assets, MeshData, Priority, Vertex, glb, gvpk, io::SyncBackend, types::encode_mesh};
use gv_core::json;

fn now() -> f64 {
    gv_core::perf::now()
}

fn big_mesh(n_quads: usize) -> MeshData {
    let mut v = Vec::new();
    let mut idx = Vec::new();
    for q in 0..n_quads {
        let x = (q % 300) as f32 * 0.01;
        let y = (q / 300) as f32 * 0.01;
        let b = v.len() as u32;
        for (dx, dy) in [(0.0, 0.0), (0.01, 0.0), (0.01, 0.01), (0.0, 0.01)] {
            v.push(Vertex { pos: [x + dx, y + dy, 0.0], normal: [0.0, 0.0, 1.0] });
        }
        idx.extend([b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    MeshData::single(v, idx, "pm/default")
}

fn glb_of(m: &MeshData) -> Vec<u8> {
    let mut bin = Vec::new();
    for v in &m.vertices {
        for x in v.pos {
            bin.extend(x.to_le_bytes());
        }
    }
    let n_off = bin.len();
    for v in &m.vertices {
        for x in v.normal {
            bin.extend(x.to_le_bytes());
        }
    }
    let i_off = bin.len();
    for i in &m.indices {
        bin.extend(i.to_le_bytes());
    }
    let nv = m.vertices.len();
    let g = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "root", "rotation": [-std::f64::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f64::consts::FRAC_1_SQRT_2], "scale": [0.001, 0.001, 0.001], "mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2}]}],
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": n_off},
            {"buffer": 0, "byteOffset": n_off, "byteLength": i_off - n_off},
            {"buffer": 0, "byteOffset": i_off, "byteLength": bin.len() - i_off}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": nv, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5126, "count": nv, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5125, "count": m.indices.len(), "type": "SCALAR"}]
    });
    glb::encode_glb(&g, &bin)
}

#[test]
#[ignore]
fn perf_numbers() {
    let target = if cfg!(target_os = "emscripten") { "wasm/node" } else { "native" };
    println!("== gv_assets perf ({target}, {}) ==", if cfg!(debug_assertions) { "debug" } else { "release" });

    // Mount: 20 packages x 200 files.
    let root = tmp_dir("perf_mount");
    for p in 0..20 {
        let d = package(&root, &format!("pkg{p:02}"), "1.0.0", "");
        for f in 0..200 {
            write(&d, &format!("data/f{f:03}.bin"), [p as u8; 64]);
        }
    }
    let t = now();
    let a = Assets::with_backend(vec![root.clone()], gv_assets::io::default_backend(), config());
    println!("mount 20 packages / 4000 files: {:.2} ms", (now() - t) * 1000.0);
    assert_eq!(a.vfs().mounts.len(), 20);
    let t = now();
    for _ in 0..10_000 {
        let _ = a.vfs().resolve(&gv_assets::AssetPath::parse("/data/f150.bin").unwrap());
    }
    println!("resolve '/x' through a 20-deep stack: {:.2} us", (now() - t) * 1e6 / 10_000.0);
    drop(a);

    // Throughput: 400 x 256 KiB files.
    let root = tmp_dir("perf_io");
    let d = package(&root, "big", "1.0.0", "");
    for f in 0..400 {
        write(&d, &format!("blobs/b{f:03}.bin"), vec![f as u8; 256 << 10]);
    }
    for (label, io) in [
        ("default backend", gv_assets::io::default_backend()),
        ("sync backend", Box::new(SyncBackend::new()) as Box<dyn gv_assets::io::IoBackend>),
    ] {
        let mut a = Assets::with_backend(vec![root.clone()], io, config());
        let t = now();
        for f in 0..400 {
            a.request(&format!("/blobs/b{f:03}.bin"), Priority::Normal).unwrap();
        }
        let mut polls = 0;
        while !a.is_idle() {
            a.poll();
            polls += 1;
        }
        let s = (now() - t).max(1e-9);
        println!("load 400 x 256 KiB ({label}, {}): {:.1} ms = {:.0} MiB/s, {polls} polls", a.backend_name(), s * 1000.0, 100.0 / s);
    }

    // Decoders.
    let m = big_mesh(50_000); // 100k triangles, 200k vertices
    let gvmesh = encode_mesh(&m);
    let g = glb_of(&m);
    let t = now();
    let _ = gv_assets::types::decode_mesh(&gvmesh).unwrap();
    println!("decode .gvmesh 100k tris ({:.1} MiB): {:.2} ms", gvmesh.len() as f64 / 1048576.0, (now() - t) * 1000.0);
    let t = now();
    let dm = glb::decode_glb(&g).unwrap();
    println!("decode .glb 100k tris ({:.1} MiB, transforms + normals): {:.2} ms", g.len() as f64 / 1048576.0, (now() - t) * 1000.0);
    assert_eq!(dm.triangle_count(0), 100_000);

    // GVPK.
    let src = tmp_dir("perf_gvpk_src");
    let d = package(&src, "packed", "1.0.0", "");
    for f in 0..1000 {
        write(&d, &format!("data/f{f:04}.bin"), vec![f as u8; 4096]);
    }
    let t = now();
    let bytes = gvpk::pack_dir(&d).unwrap();
    println!("gvpk pack 1000 x 4 KiB: {:.2} ms", (now() - t) * 1000.0);
    let proot = tmp_dir("perf_gvpk");
    std::fs::write(proot.join("packed.gvpk"), &bytes).unwrap();
    let t = now();
    let mut a = Assets::with_backend(vec![proot], gv_assets::io::default_backend(), config());
    println!("gvpk mount (header + index, 1000 entries): {:.2} ms", (now() - t) * 1000.0);
    let t = now();
    for f in 0..1000 {
        a.request(&format!("/data/f{f:04}.bin"), Priority::Normal).unwrap();
    }
    while !a.is_idle() {
        a.poll();
    }
    println!("gvpk load 1000 entries (range reads, hash-checked): {:.2} ms", (now() - t) * 1000.0);

    // Scenes and prefabs.
    let root = tmp_dir("perf_scene");
    let d = package(&root, "game", "1.0.0", "");
    write(
        &d,
        "prefabs/m.prefab.json",
        r#"{"vars": {"x": 0, "y": 0, "label": "m"}, "name": "{{label}}", "components": {"core.Transform2D": {"pos": ["{{x}}", "{{y}}"]}}}"#,
    );
    let ents: Vec<serde_json::Value> = (0..1000)
        .map(|i| {
            if i % 2 == 0 {
                json!({"name": format!("e{i}"), "components": {"core.Transform2D": {"pos": [i, 0]}}})
            } else {
                json!({"prefab": "/prefabs/m.prefab.json", "vars": {"x": i, "y": 1, "label": format!("p{i}")}})
            }
        })
        .collect();
    write(&d, "scenes/big.scene.json", json!({"entities": ents}).to_string());
    let mut app = app_with(vec![root]);
    app.call("assets.request", json!({"path": "/scenes/big.scene.json", "wait": true})).unwrap();
    let t = now();
    let r = app.call("scene.load", json!({"path": "/scenes/big.scene.json"})).unwrap();
    println!("scene.load 1000 entities (500 via prefab, cached file): {:.2} ms", (now() - t) * 1000.0);
    assert_eq!(r["count"], 1000);
    let t = now();
    for i in 0..1000 {
        app.call("scene.spawn", json!({"prefab": "/prefabs/m.prefab.json", "vars": {"x": i}, "at": {"pos": [1, 2], "rot": 0.5}})).unwrap();
    }
    println!("scene.spawn prefab via API: {:.1} us each", (now() - t) * 1e6 / 1000.0);
    let t = now();
    let r = app.call("scene.save", json!({"path": "game:/scenes/out.scene.json", "dry_run": true})).unwrap();
    println!("scene.save (dry run) {} entities: {:.2} ms", r["entities"], (now() - t) * 1000.0);
}
