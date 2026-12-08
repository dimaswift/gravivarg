//! Asset bundles (docs/systems/bundles.md): format and reproducible export, every bundle rule
//! with its structured error, conflicts and upgrades, dependency failures that leave nothing
//! behind, namespacing, drafts, memory mounts on a browser-like async backend, and the golden
//! export hash. Native and `cargo wtest -p gv_assets`.
mod common;
use base64::Engine as _;
use common::*;
use gv_assets::{
    AssetPath, Assets, LoadState, Priority,
    bundle::{self, BundleLimits},
    gvpk::{GVPK_VERSION_2, GvpkArchive, GvpkWriter},
    io::{IoBackend, IoCompletion, IoId, IoRequest, SyncBackend},
    types::{Collider2D, encode_collider},
};
use gv_core::{ApiError, App, codes, json, snapshot::fnv1a};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}
fn unb64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}
fn id(p: &str) -> gv_assets::AssetId {
    AssetPath::parse(p).unwrap().id()
}
fn check(e: &ApiError) -> &str {
    e.data.get("check").and_then(Value::as_str).unwrap_or("")
}

fn tri() -> Vec<u8> {
    encode_collider(&Collider2D { convex_parts: vec![vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]], ..Default::default() })
}
fn wav() -> Vec<u8> {
    let mut w = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0data\0\0\0\0".to_vec();
    w.extend([0u8; 8]);
    w
}
fn png() -> Vec<u8> {
    let mut p = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x10\0\0\0\x10\x08\x06\0\0\0".to_vec();
    p.extend([0u8; 16]);
    p
}

fn manifest(id: &str, version: &str, extra: &str) -> String {
    format!("[package]\nid = \"{id}\"\nversion = \"{version}\"\n{extra}")
}

/// A small machine: mod main script, prefab, collider, sound, texture, README.
fn gadget(version: &str) -> BTreeMap<String, Vec<u8>> {
    let mut f = BTreeMap::new();
    let deps = "[dependencies]\ncore = \">=0.1\"\n[scripts]\nmain = \"scripts/main.lua\"\n";
    f.insert("/package.toml".into(), manifest("gadget", version, &format!("name = \"Gadget\"\n{deps}")).into_bytes());
    f.insert("/scripts/main.lua".into(), b"api = {}\nfunction api.answer() return 42 end\nfunction on_load(self) end\n".repeat(4));
    f.insert("/prefabs/gear.prefab.json".into(), br#"{"name": "gear", "components": {"core.Transform2D": {"pos": [0, 1]}}}"#.to_vec());
    f.insert("/colliders/gear.gvcol".into(), tri());
    f.insert("/sounds/tick.wav".into(), wav());
    f.insert("/textures/face.png".into(), png());
    f.insert("/README.md".into(), b"# Gadget\n\nCall `gv.import(\"gadget\").answer()`.\n".to_vec());
    f
}
fn pack(f: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    bundle::pack(f).unwrap()
}

fn app() -> App {
    app_with(vec![repo_packages()])
}
fn import(app: &mut App, bytes: &[u8], extra: Value) -> Result<Value, ApiError> {
    let mut p = json!({"base64": b64(bytes), "load_mod": false});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    app.call("bundle.import", p)
}
fn assets(app: &App) -> std::cell::RefMut<'_, Assets> {
    app.world.runtime_mut::<Assets>().unwrap()
}

/// GVPK v2 bytes with exactly these (stored) entries, laid out in index (path) order: for
/// archives the writer would refuse to produce.
fn raw_gvpk(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut entries = entries.to_vec();
    entries.sort_by_key(|(p, _)| format!("/{p}"));
    let mut out = vec![0u8; 32];
    let mut index = Vec::new();
    index.extend((entries.len() as u32).to_le_bytes());
    for (p, d) in &entries {
        index.extend((p.len() as u16).to_le_bytes());
        index.extend(p.as_bytes());
        index.extend((out.len() as u64).to_le_bytes());
        index.extend((d.len() as u64).to_le_bytes());
        index.extend((d.len() as u64).to_le_bytes());
        index.extend(fnv1a(d).to_le_bytes());
        index.extend(0u32.to_le_bytes());
        out.extend(d.iter());
    }
    let io = out.len() as u64;
    out[0..4].copy_from_slice(b"GVPK");
    out[4..8].copy_from_slice(&2u32.to_le_bytes());
    out[8..16].copy_from_slice(&io.to_le_bytes());
    out[16..24].copy_from_slice(&(index.len() as u64).to_le_bytes());
    out[24..32].copy_from_slice(&fnv1a(&index).to_le_bytes());
    out.extend(index);
    out
}
const PKG: &[u8] = b"[package]\nid = \"evil\"\nversion = \"1.0.0\"\n";

/// The browser's IO on any platform: async completions, mounting through index.json.
struct AsyncFs(SyncBackend);
impl IoBackend for AsyncFs {
    fn name(&self) -> &'static str {
        "async_fs"
    }
    fn submit(&mut self, id: IoId, req: IoRequest) {
        self.0.submit(id, req)
    }
    fn cancel(&mut self, id: IoId) {
        self.0.cancel(id)
    }
    fn poll(&mut self, out: &mut Vec<IoCompletion>) {
        self.0.poll(out)
    }
    fn is_sync(&self) -> bool {
        false
    }
}
fn async_app(root: &Path) -> App {
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(root).unwrap()).unwrap();
    let mut app = app_with_backend(vec![root.to_path_buf()], Box::new(AsyncFs(SyncBackend::new())));
    settle(&mut app);
    app
}

// ------------------------------------------------------------------------------------ format

#[test]
fn bundles_are_compressed_reproducible_archives() {
    let f = gadget("1.0.0");
    let a = pack(&f);
    assert_eq!(a, pack(&f), "same files, same bytes");
    let ar = GvpkArchive::from_bytes(a.clone()).unwrap();
    assert_eq!(ar.header.version, GVPK_VERSION_2);
    assert!(ar.index.entries["/scripts/main.lua"].deflated(), "repetitive Lua is deflated");
    assert!(!ar.index.entries["/textures/face.png"].deflated(), "PNG stays stored");
    for (p, b) in &f {
        assert_eq!(&*ar.get(p).unwrap(), &b[..], "{p}");
    }
    let v = bundle::verify(a, None, &BundleLimits::default()).unwrap();
    assert_eq!(v.id(), "gadget");
    assert_eq!(v.files.len(), f.len());
}

/// Golden: the export hash of a fixed bundle is the same natively and in wasm (pure Rust
/// deflate, sorted entries). Changes only when the format or the compressor changes.
#[test]
fn golden_bundle_sha256() {
    let sha = bundle::sha256_hex(&pack(&gadget("1.0.0")));
    assert_eq!(sha, GOLDEN_GADGET_SHA256, "bundle bytes changed: format/compressor change? update the golden on purpose");
}
const GOLDEN_GADGET_SHA256: &str = "bdd6fea80bf0cacd3f6c9c12689882e2bc56777c598dee045bdf23f06585f546";

/// A v2 archive (compressed entries) in a package root is a trusted package like any archive:
/// it loads through every IO backend, including async (range reads + inflate).
#[test]
fn compressed_archives_load_from_package_roots() {
    let root = tmp_dir("bundle_v2_in_root");
    let mut w = GvpkWriter::compressed();
    w.add("package.toml", manifest("packed", "1.0.0", "").into_bytes()).unwrap();
    let text = "local x = 1\n".repeat(500);
    w.add("scripts/a.lua", text.clone().into_bytes()).unwrap();
    std::fs::write(root.join("packed.gvpk"), w.finish().unwrap()).unwrap();
    let mut a = app_with(vec![root.clone()]);
    settle(&mut a);
    assert_eq!(&*assets(&a).bytes(id("packed:/scripts/a.lua")).expect("preloaded"), text.as_bytes());
    let size = assets(&a).vfs().mount("packed").unwrap().files["/scripts/a.lua"].size;
    assert_eq!(size, text.len() as u64, "file tables show unpacked sizes");
    let mut b = async_app(&root);
    settle(&mut b);
    assert_eq!(&*assets(&b).bytes(id("packed:/scripts/a.lua")).expect("preloaded (async)"), text.as_bytes());
}

// ------------------------------------------------------------------------------- round trip

#[test]
fn draft_export_import_round_trip() {
    let mut a = app();
    a.call("bundle.new", json!({"id": "gadget", "main": "scripts/main.lua", "dependencies": {"core": ">=0.1"}})).unwrap();
    let f = gadget("1.0.0");
    for (p, b) in &f {
        let path = format!("gadget:{p}");
        let r = match std::str::from_utf8(b) {
            Ok(t) => a.call("bundle.write", json!({"path": path, "text": t})),
            Err(_) => a.call("bundle.write", json!({"path": path, "base64": b64(b)})),
        };
        r.unwrap_or_else(|e| panic!("{p}: {e}"));
    }
    // The draft is mounted: its simulation files are ready at once.
    assert_eq!(assets(&a).state(id("gadget:/colliders/gear.gvcol")), LoadState::Ready);
    let ex = a.call("bundle.export", json!({"id": "gadget", "data": true})).unwrap();
    let bytes = unb64(ex["data"].as_str().unwrap());
    assert_eq!(bytes, pack(&f), "a draft exports exactly the files written (reproducible)");
    assert_eq!(ex["sha256"], json!(bundle::sha256_hex(&bytes)));
    assert_eq!(ex["warnings"], json!([]), "{ex}");

    // Another engine imports it, pinned by its hash.
    let mut b = app();
    let r = import(&mut b, &bytes, json!({"sha256": ex["sha256"]})).unwrap();
    assert_eq!(r["status"], "installed");
    assert_eq!(r["main_script"], "gadget:/scripts/main.lua");
    assert_eq!(r["readme"], "gadget:/README.md");
    let st = assets(&b);
    for p in ["gadget:/scripts/main.lua", "gadget:/prefabs/gear.prefab.json", "gadget:/colliders/gear.gvcol"] {
        assert_eq!(st.state(id(p)), LoadState::Ready, "{p} preloaded at import");
    }
    assert_eq!(st.sim_pending(), 0);
    drop(st);
    let info = b.call("bundle.info", json!({"id": "gadget"})).unwrap();
    assert!(info["readme"].as_str().unwrap().contains("gv.import"), "{info}");
    assert_eq!(info["info"]["state"], "loaded");
    let read = b.call("bundle.read", json!({"path": "gadget:/sounds/tick.wav"})).unwrap();
    assert_eq!(unb64(read["base64"].as_str().unwrap()), wav());
    // Re-export of an imported bundle gives its own bytes back.
    let again = b.call("bundle.export", json!({"id": "gadget", "data": true})).unwrap();
    assert_eq!(again["sha256"], ex["sha256"]);
    // Packages listing marks it.
    let pk = b.call("assets.packages", json!({})).unwrap();
    let row = pk["packages"].as_array().unwrap().iter().find(|s| s["id"] == "gadget").unwrap().clone();
    assert_eq!(row["bundle"], true);
    assert_eq!(row["location"], "bundle://gadget");
}

/// The browser: async IO, no synchronous reads. Imports, drafts and scene saves into drafts
/// mount and preload before the call returns (memory mounts), so the next tick can use them.
#[test]
fn bundles_mount_at_once_on_async_backends() {
    let root = tmp_dir("bundle_async");
    copy_dir(&repo_packages().join("core"), &root.join("core"));
    let mut b = async_app(&root);
    assert!(!assets(&b).has_sync_io());
    let r = import(&mut b, &pack(&gadget("1.0.0")), json!({})).unwrap();
    assert_eq!(r["status"], "installed");
    assert_eq!(assets(&b).state(id("gadget:/colliders/gear.gvcol")), LoadState::Ready);
    assert_eq!(assets(&b).sim_pending(), 0, "nothing to wait for");
    // load_now works for store files on any backend.
    assets(&b).load_now("gadget:/README.md").unwrap();
    // Drafts and writes into them.
    b.call("bundle.new", json!({"id": "sketch"})).unwrap();
    b.call("bundle.write", json!({"path": "sketch:/prefabs/a.prefab.json", "text": "{\"name\": \"a\"}"})).unwrap();
    assert_eq!(assets(&b).state(id("sketch:/prefabs/a.prefab.json")), LoadState::Ready);
    let loc = assets(&b).write_file("sketch:/scenes/s.scene.json", br#"{"entities": []}"#).unwrap();
    assert_eq!(loc, "bundle://sketch/scenes/s.scene.json");
    assert_eq!(assets(&b).state(id("sketch:/scenes/s.scene.json")), LoadState::Ready);
    // Core's files still come from the root, unchanged by the store remounts.
    assert_eq!(assets(&b).state(id("core:/scripts/main.lua")), LoadState::Ready);
    // Overwrite bumps the generation of the cached copy.
    let g = assets(&b).generation(id("sketch:/prefabs/a.prefab.json"));
    b.call("bundle.write", json!({"path": "sketch:/prefabs/a.prefab.json", "text": "{\"name\": \"b\"}"})).unwrap();
    let st = assets(&b);
    assert!(st.generation(id("sketch:/prefabs/a.prefab.json")) > g);
    assert_eq!(&*st.bytes(id("sketch:/prefabs/a.prefab.json")).unwrap(), b"{\"name\": \"b\"}");
}

/// Files written into a folder package after mounting stay visible when the store remounts.
#[test]
fn store_remounts_keep_files_written_since_mount() {
    let root = tmp_dir("bundle_keeps_written");
    package(&root, "game", "1.0.0", "");
    let mut a = app_with(vec![root.clone()]);
    assets(&a).write_file("game:/scenes/new.scene.json", br#"{"entities": []}"#).unwrap();
    assets(&a).load_now("game:/scenes/new.scene.json").unwrap();
    import(&mut a, &pack(&gadget_no_deps()), json!({})).unwrap();
    assert_eq!(assets(&a).state(id("game:/scenes/new.scene.json")), LoadState::Ready);
    assert!(assets(&a).vfs().resolve(&AssetPath::parse("game:/scenes/new.scene.json").unwrap()).is_ok());
}

fn gadget_no_deps() -> BTreeMap<String, Vec<u8>> {
    let mut f = gadget("1.0.0");
    f.insert("/package.toml".into(), manifest("gadget", "1.0.0", "[scripts]\nmain = \"scripts/main.lua\"\n").into_bytes());
    f
}

// ------------------------------------------------------------------------------- the rules

fn refused(app: &mut App, bytes: &[u8]) -> ApiError {
    let e = import(app, bytes, json!({})).expect_err("must be refused");
    assert!(e.hint_text().is_some_and(|h| !h.is_empty()), "every refusal has a hint: {e}");
    assert!(assets(app).bundle_store().bundles.is_empty(), "nothing installed after: {e}");
    e
}

#[test]
fn every_rule_refuses_with_a_check_and_hint() {
    let mut a = app();
    let good = pack(&gadget("1.0.0"));

    // Integrity.
    let e = import(&mut a, &good, json!({"sha256": "0".repeat(64)})).unwrap_err();
    assert_eq!((e.code, check(&e)), (codes::INVALID_PARAMS, "sha256"), "{e}");
    let e = import(&mut a, &good, json!({"sha256": "abc"})).unwrap_err();
    assert_eq!(check(&e), "sha256");
    assert!(assets(&a).bundle_store().bundles.is_empty());

    // Not a bundle / damaged.
    assert_eq!(check(&refused(&mut a, b"hello")), "format");
    let mut bad = good.clone();
    bad[40] ^= 0xff;
    assert_eq!(check(&refused(&mut a, &bad)), "format", "a flipped data byte fails the entry hash");
    let mut trailing = good.clone();
    trailing.extend(b"junk");
    assert_eq!(check(&refused(&mut a, &trailing)), "format");

    // Paths (traversal, hidden, odd characters, case-only duplicates).
    for p in ["scripts/../../evil.lua", "./a.lua", "a//b.lua", "a\\b.lua"] {
        let e = refused(&mut a, &raw_gvpk(&[("package.toml", PKG), (p, b"return 1")]));
        assert!(["format", "path"].contains(&check(&e)), "{p}: {e}");
    }
    for p in [".hidden/a.lua", "a b.lua", "caf\u{e9}.lua", "x:y.lua"] {
        let e = refused(&mut a, &raw_gvpk(&[("package.toml", PKG), (p, b"return 1")]));
        assert_eq!(check(&e), "path", "{p}: {e}");
        assert_eq!(e.data["path"], json!(format!("/{p}")));
    }
    let e = refused(&mut a, &raw_gvpk(&[("A.lua", b"return 1"), ("a.lua", b"return 2"), ("package.toml", PKG)]));
    assert_eq!(check(&e), "path");

    // Kinds and contents.
    for p in ["lib/evil.so", "scripts/x.luau", "run.sh", "evil.exe", "package.json.bak"] {
        let e = refused(&mut a, &raw_gvpk(&[("package.toml", PKG), (p, b"\x7fELF")]));
        assert_eq!(check(&e), "kind", "{p}: {e}");
    }
    let e = refused(&mut a, &raw_gvpk(&[("a.lua", b"\x1bLuaR\0\x01"), ("package.toml", PKG)]));
    assert_eq!(check(&e), "content", "bytecode: {e}");
    let e = refused(&mut a, &raw_gvpk(&[("a.json", b"{nope"), ("package.toml", PKG)]));
    assert_eq!(check(&e), "content");
    let e = refused(&mut a, &raw_gvpk(&[("a.gvcol", b"GVCOL001garbage"), ("package.toml", PKG)]));
    assert_eq!(check(&e), "content");
    let e = refused(&mut a, &raw_gvpk(&[("a.png", b"GIF89a.................."), ("package.toml", PKG)]));
    assert_eq!(check(&e), "content");
    let e = refused(&mut a, &raw_gvpk(&[("a.md", b"\xff\xfe"), ("package.toml", PKG)]));
    assert_eq!(check(&e), "content", "text must be UTF-8");

    // Manifest rules.
    let m = |extra: &str| manifest("evil", "1.0.0", extra);
    let e =
        refused(&mut a, &raw_gvpk(&[("a.json", b"{}"), ("package.toml", m("[overrides]\n\"core:/a.json\" = \"a.json\"\n").as_bytes())]));
    assert_eq!(check(&e), "manifest");
    assert!(e.message.contains("overrides"), "{e}");
    let e = refused(&mut a, &raw_gvpk(&[("package.toml", m("[scenes]\nstart = \"s.scene.json\"\n").as_bytes()), ("s.scene.json", b"{}")]));
    assert!(e.message.contains("start"), "{e}");
    let e = refused(&mut a, &raw_gvpk(&[("package.toml", m("[scripts]\nmain = \"scripts/main.lua\"\n").as_bytes())]));
    assert!(e.message.contains("not in the bundle"), "{e}");
    let e = refused(&mut a, &raw_gvpk(&[("a.lua", b"return 1")]));
    assert_eq!(check(&e), "manifest", "no package.toml: {e}");
    let e = refused(&mut a, &raw_gvpk(&[("package.toml", b"[package]\nid = \"Bad Id\"\nversion = \"1\"\n")]));
    assert_eq!(check(&e), "content");

    // Overlapping entries (one stored stream claimed twice).
    let mut ov = raw_gvpk(&[("a.lua", b"return 1"), ("b.lua", b"return 1"), ("package.toml", PKG)]);
    let ar = GvpkArchive::from_bytes(ov.clone()).unwrap();
    let io = ar.header.index_offset as usize;
    // entry 2 ("b.lua") offset field: count(4) + [2 + 5 + 36] + 2 + 5
    let at = io + 4 + (2 + 5 + 36) + 2 + 5;
    ov[at..at + 8].copy_from_slice(&32u64.to_le_bytes());
    let ih = fnv1a(&ov[io..]);
    ov[24..32].copy_from_slice(&ih.to_le_bytes());
    assert_eq!(check(&refused(&mut a, &ov)), "format");
}

#[test]
fn limits_stop_bombs_and_oversized_bundles() {
    let mut a = app();
    // A decompression bomb: 8 MiB of zeros deflate to a few KiB (ratio > 200).
    let mut w = GvpkWriter::compressed();
    w.add("package.toml", PKG.to_vec()).unwrap();
    w.add("data/zeros.txt", vec![b'0'; 8 << 20]).unwrap();
    let bomb = w.finish().unwrap();
    assert!(bomb.len() < 64 << 10, "{}", bomb.len());
    let e = refused(&mut a, &bomb);
    assert_eq!(check(&e), "ratio", "{e}");
    assert_eq!(e.data["path"], "/data/zeros.txt");

    let good = pack(&gadget("1.0.0"));
    let mut tight = BundleLimits { max_file_bytes: 100, ..BundleLimits::default() };
    *assets(&a).bundle_limits_mut() = tight.clone();
    let e = refused(&mut a, &good);
    assert_eq!((check(&e), e.data["limit"].clone()), ("too_large", json!(100)));
    tight = BundleLimits { max_entries: 3, ..BundleLimits::default() };
    *assets(&a).bundle_limits_mut() = tight;
    assert_eq!(check(&refused(&mut a, &good)), "too_many_entries");
    // Review: the count is checked before the index is parsed (each entry costs an allocation):
    // an index that claims 5000 entries is refused for that, not for its (now wrong) hash.
    *assets(&a).bundle_limits_mut() = BundleLimits::default();
    let mut claims = good.clone();
    let at = u64::from_le_bytes(claims[8..16].try_into().unwrap()) as usize;
    claims[at..at + 4].copy_from_slice(&5000u32.to_le_bytes());
    let e = refused(&mut a, &claims);
    assert_eq!((check(&e), e.data["limit"].clone()), ("too_many_entries", json!(4096)), "{e}");
    *assets(&a).bundle_limits_mut() = BundleLimits { max_entry_bytes: 50, ..BundleLimits::default() };
    assert_eq!(check(&refused(&mut a, &good)), "too_large");
    *assets(&a).bundle_limits_mut() = BundleLimits { max_total_bytes: 200, ..BundleLimits::default() };
    assert_eq!(check(&refused(&mut a, &good)), "too_large");
    *assets(&a).bundle_limits_mut() = BundleLimits { max_image_side: 8, ..BundleLimits::default() };
    assert_eq!(check(&refused(&mut a, &good)), "content", "16x16 PNG over an 8-pixel limit");
    *assets(&a).bundle_limits_mut() = BundleLimits::default();
    import(&mut a, &good, json!({})).unwrap();
    // base64 larger than the file limit is refused before decoding.
    *assets(&a).bundle_limits_mut() = BundleLimits { max_file_bytes: 10, ..BundleLimits::default() };
    let e = a.call("bundle.import", json!({"base64": "A".repeat(1000)})).unwrap_err();
    assert_eq!(check(&e), "too_large");
}

// ------------------------------------------------------------------- conflicts and versions

#[test]
fn conflicts_versions_and_dependencies() {
    let mut a = app();
    // A root package's id is never taken.
    let mut core = gadget("1.0.0");
    core.insert("/package.toml".into(), manifest("core", "9.0.0", "[scripts]\nmain = \"scripts/main.lua\"\n").into_bytes());
    let e = import(&mut a, &pack(&core), json!({})).unwrap_err();
    assert_eq!((e.code, check(&e), e.data["conflict"].clone()), (codes::BAD_STATE, "conflict", json!("package")), "{e}");
    assert_eq!(assets(&a).vfs().mount("core").unwrap().version(), "0.1.0", "core untouched");

    let v1 = pack(&gadget("1.0.0"));
    assert_eq!(import(&mut a, &v1, json!({})).unwrap()["status"], "installed");
    assert_eq!(import(&mut a, &v1, json!({})).unwrap()["status"], "unchanged");
    // Same version, other content.
    let mut other = gadget("1.0.0");
    other.insert("/README.md".into(), b"# changed\n".to_vec());
    let e = import(&mut a, &pack(&other), json!({})).unwrap_err();
    assert_eq!(e.data["conflict"], "same_version", "{e}");
    assert_eq!(import(&mut a, &pack(&other), json!({"replace": true})).unwrap()["status"], "replaced");
    // Upgrade, then a downgrade needs replace.
    let r = import(&mut a, &pack(&gadget("1.1.0")), json!({})).unwrap();
    assert_eq!((r["status"].clone(), r["previous"]["version"].clone()), (json!("upgraded"), json!("1.0.0")));
    let e = import(&mut a, &v1, json!({})).unwrap_err();
    assert_eq!(e.data["conflict"], "downgrade");
    assert_eq!(assets(&a).vfs().mount("gadget").unwrap().version(), "1.1.0");

    // A dependent bundle pins gadget ^1: gadget 2.0.0 is refused unless replace (then it breaks).
    let mut user = BTreeMap::new();
    user.insert("/package.toml".into(), manifest("user", "1.0.0", "[dependencies]\ngadget = \"^1\"\n").into_bytes());
    user.insert("/a.json".into(), b"{}".to_vec());
    import(&mut a, &pack(&user), json!({})).unwrap();
    let e = import(&mut a, &pack(&gadget("2.0.0")), json!({})).unwrap_err();
    assert_eq!(check(&e), "dependency", "{e}");
    assert!(e.data["dependents"][0].as_str().unwrap().starts_with("user"), "{e}");
    let r = import(&mut a, &pack(&gadget("2.0.0")), json!({"replace": true})).unwrap();
    assert_eq!(r["broke"], json!(["user"]));
    assert_eq!(r["mods_unloaded"], json!([]), "no script system here: nothing to unload");

    // A bundle whose dependency is missing changes nothing.
    let mut lonely = BTreeMap::new();
    lonely.insert("/package.toml".into(), manifest("lonely", "1.0.0", "[dependencies]\nghost = \"*\"\n").into_bytes());
    let e = import(&mut a, &pack(&lonely), json!({})).unwrap_err();
    assert_eq!(check(&e), "dependency");
    assert!(e.message.contains("ghost"), "{e}");
    assert!(!assets(&a).bundle_store().bundles.contains_key("lonely"));
    assert!(assets(&a).vfs().statuses.iter().all(|s| s.id != "lonely"), "no trace in the package list");

    // Remove reports what stops loading.
    let r = a.call("bundle.remove", json!({"id": "gadget"})).unwrap();
    assert_eq!(r["removed"], "gadget");
    let e = a.call("bundle.remove", json!({"id": "gadget"})).unwrap_err();
    assert_eq!((e.code, check(&e)), (codes::NOT_FOUND, "not_found"));
    let e = a.call("bundle.remove", json!({"id": "core"})).unwrap_err();
    assert!(e.hint_text().unwrap().contains("is a package"), "{e}");
    // Failures are listed with hints.
    let l = a.call("bundle.list", json!({})).unwrap();
    assert!(l["failures_total"].as_u64().unwrap() >= 5, "{l}");
    assert!(l["failures"].as_array().unwrap().iter().all(|f| f["hint"].is_string()));
}

/// Review: only bundles were asked whether they accept a new version, so an upgrade silently
/// unmounted a root package that depends on the bundle (it mounts once the bundle is there).
#[test]
fn root_packages_that_depend_on_a_bundle_are_asked_too() {
    let root = tmp_dir("bundle_root_dependent");
    package(&root, "fan", "1.0.0", "[dependencies]\ngadget = \"^1\"\n");
    write(&root.join("fan"), "a.json", "{}");
    let mut a = app_with(vec![repo_packages(), root]);
    settle(&mut a);
    assert!(assets(&a).vfs().mount("fan").is_none(), "fan waits for gadget");
    import(&mut a, &pack(&gadget("1.0.0")), json!({})).unwrap();
    assert!(assets(&a).vfs().mount("fan").is_some(), "fan mounts with gadget");
    let e = import(&mut a, &pack(&gadget("2.0.0")), json!({})).unwrap_err();
    assert_eq!(check(&e), "dependency", "{e}");
    assert!(e.data["dependents"][0].as_str().unwrap().starts_with("fan"), "{e}");
    assert!(assets(&a).vfs().mount("fan").is_some(), "the refused upgrade changed nothing");
    let r = import(&mut a, &pack(&gadget("2.0.0")), json!({"replace": true})).unwrap();
    assert_eq!(r["broke"], json!(["fan"]), "{r}");
    import(&mut a, &pack(&gadget("1.0.0")), json!({"replace": true})).unwrap();
    let r = a.call("bundle.remove", json!({"id": "gadget"})).unwrap();
    assert_eq!(r["broke"], json!(["fan"]), "{r}");
}

// ------------------------------------------------------------------------------ namespacing

#[test]
fn bundles_never_serve_stack_paths() {
    let mut a = app();
    // A bundle shipping files at core's stack paths: core keeps serving them.
    let mut f = gadget_no_deps();
    let core_prefab = assets(&a).vfs().list("/prefabs/").first().map(|v| v.path.clone()).expect("core has prefabs");
    f.insert(core_prefab.clone(), br#"{"name": "hijack"}"#.to_vec());
    f.insert("/ui/evil.ui.json".into(), br#"{"id": "evil"}"#.to_vec());
    import(&mut a, &pack(&f), json!({})).unwrap();
    let st = assets(&a);
    let r = st.vfs().resolve(&AssetPath::parse(&core_prefab).unwrap()).unwrap();
    assert_ne!(r.canonical.package, "gadget", "{core_prefab} must not come from the bundle");
    assert!(st.vfs().list("/ui/").iter().all(|v| v.package != "gadget"), "no UI panels from bundles");
    assert!(st.vfs().list("/").iter().all(|v| v.package != "gadget"));
    assert!(st.vfs().providers(&core_prefab).iter().all(|p| p != "gadget"));
    assert_eq!(st.vfs().list("gadget:/ui/").len(), 1, "listed under its own name");
    // A stack path only a bundle has: not found, and the hint names the bundle path.
    let e = st.vfs().resolve(&AssetPath::parse("/sounds/tick.wav").unwrap()).unwrap_err();
    assert!(e.hint.contains("gadget:/sounds/tick.wav"), "{e:?}");
    assert_eq!(e.similar.first().map(String::as_str), Some("gadget:/sounds/tick.wav"));
    drop(st);
    // A draft cannot write overrides or a start scene into its manifest.
    a.call("bundle.new", json!({"id": "draft_x"})).unwrap();
    let e = a
        .call(
            "bundle.write",
            json!({"path": "draft_x:/package.toml", "text": manifest("draft_x", "1.0.0", "[overrides]\n\"core:/a.json\" = \"a.json\"\n")}),
        )
        .unwrap_err();
    assert_eq!(check(&e), "manifest");
    let e = a.call("bundle.write", json!({"path": "draft_x:/package.toml", "text": manifest("other", "1.0.0", "")})).unwrap_err();
    assert!(e.message.contains("draft"), "{e}");
    assert!(a.call("bundle.new", json!({"id": "core"})).unwrap_err().data["conflict"] == "package");
}

// ------------------------------------------------------------------------------------ drafts

#[test]
fn drafts_check_every_write() {
    let mut a = app();
    a.call("bundle.new", json!({"id": "d", "version": "0.2.0"})).unwrap();
    let w = |a: &mut App, p: &str, t: &str| a.call("bundle.write", json!({"path": p, "text": t}));
    assert_eq!(check(&w(&mut a, "d:/a.json", "{nope").unwrap_err()), "content");
    assert_eq!(check(&w(&mut a, "d:/a.exe", "x").unwrap_err()), "kind");
    assert_eq!(check(&w(&mut a, "d:/.git/config.txt", "x").unwrap_err()), "path");
    assert_eq!(check(&w(&mut a, "nope:/a.json", "{}").unwrap_err()), "not_found");
    assert_eq!(check(&w(&mut a, "core:/a.json", "{}").unwrap_err()), "not_found", "root packages are not drafts");
    w(&mut a, "d:/A.json", "{}").unwrap();
    assert_eq!(check(&w(&mut a, "d:/a.json", "{}").unwrap_err()), "path", "case-only duplicate");
    let e = a.call("bundle.write", json!({"path": "d:/A.json", "text": "{}", "delete": true})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    a.call("bundle.write", json!({"path": "d:/A.json", "delete": true})).unwrap();
    assert!(a.call("bundle.write", json!({"path": "d:/package.toml", "delete": true})).is_err());
    // An imported bundle is read-only; a draft blocks an import of its id.
    import(&mut a, &pack(&gadget_no_deps()), json!({})).unwrap();
    assert_eq!(check(&w(&mut a, "gadget:/a.json", "{}").unwrap_err()), "read_only");
    let mut d = BTreeMap::new();
    d.insert("/package.toml".into(), manifest("d", "1.0.0", "").into_bytes());
    let e = import(&mut a, &pack(&d), json!({})).unwrap_err();
    assert_eq!(e.data["conflict"], "draft");
    // Export lints references that break elsewhere.
    w(
        &mut a,
        "d:/scenes/s.scene.json",
        r#"{"entities": [{"prefab": "/prefabs/p.prefab.json"}, {"prefab": "d:/prefabs/missing.prefab.json"}]}"#,
    )
    .unwrap();
    w(&mut a, "d:/prefabs/p.prefab.json", r#"{"name": "p"}"#).unwrap();
    w(&mut a, "d:/scripts/u.lua", "local g = 'gadget:/sounds/tick.wav'").unwrap();
    let ex = a.call("bundle.export", json!({"id": "d"})).unwrap();
    let warn = ex["warnings"].to_string();
    assert!(warn.contains("names a file of this bundle through the override stack"), "{warn}");
    assert!(warn.contains("d:/prefabs/missing.prefab.json"), "{warn}");
    assert!(warn.contains("[dependencies] has no 'gadget'"), "{warn}");
    assert!(ex["note"].is_string() && ex.get("data").is_none());
}

/// Export to a file and import from it (native and node: both have a file system).
#[test]
fn export_to_file_and_import_from_file() {
    let dir = tmp_dir("bundle_files");
    let mut a = app();
    import(&mut a, &pack(&gadget("1.0.0")), json!({})).unwrap();
    let out = dir.join("out/gadget.gvpk").to_string_lossy().to_string();
    let ex = a.call("bundle.export", json!({"id": "gadget", "path": out})).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), pack(&gadget("1.0.0")));
    let e = a.call("bundle.export", json!({"id": "gadget", "path": dir.join("x.txt").to_string_lossy()})).unwrap_err();
    assert!(e.hint_text().unwrap().contains(".gvpk"));
    // Exporting a root package makes it a bundle for other engines.
    let core = a.call("bundle.export", json!({"id": "core", "data": true}));
    assert!(core.is_ok() || check(core.as_ref().unwrap_err()) == "kind", "{core:?}");

    let mut b = app();
    let r = b.call("bundle.import", json!({"path": out, "sha256": ex["sha256"], "load_mod": false})).unwrap();
    assert_eq!(r["status"], "installed");
    let e = b.call("bundle.import", json!({"path": dir.join("nope.gvpk").to_string_lossy()})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    let e = b.call("bundle.import", json!({})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);

    // Engines' --bundle=<file>#sha256=<hex>: a file with a pin is still a file (regression:
    // under wasm the existence check included the fragment, so it was fetched as a URL and the
    // engine exited 4), and the pin is checked.
    let mut c = app();
    let pinned = format!("{out}#sha256={}", ex["sha256"].as_str().unwrap());
    let r = bundle::api::import_at_boot(&mut c, &pinned).unwrap();
    assert_eq!((r["status"].as_str(), r.get("download")), (Some("installed"), None), "{r}");
    let mut d = app();
    let e = bundle::api::import_at_boot(&mut d, &format!("{out}#sha256={}", "0".repeat(64))).unwrap_err();
    assert_eq!(check(&e), "sha256", "{e}");
    // A path that is not a file: natively an error; in wasm a URL relative to the page.
    let r = bundle::api::import_at_boot(&mut d, dir.join("nope.gvpk").to_str().unwrap());
    if cfg!(target_os = "emscripten") {
        assert!(r.unwrap()["download"].is_u64());
    } else {
        assert_eq!(r.unwrap_err().code, codes::NOT_FOUND);
    }
}

/// Preloaded files of an imported bundle are Critical and pinned (never evicted), like
/// package files: the loading gate and cache warmth behave the same as for roots.
#[test]
fn imported_simulation_files_are_critical_and_pinned() {
    let mut a = app();
    import(&mut a, &pack(&gadget("1.0.0")), json!({})).unwrap();
    let st = assets(&a);
    let i = st.info(id("gadget:/scripts/main.lua")).unwrap();
    assert!(i.pinned && i.priority == Priority::Critical, "{i:?}");
    assert!(st.info(id("gadget:/README.md")).is_none(), "docs are not preloaded");
}

/// Regression: the fetch glue used to be referenced unconditionally, so every wasm binary that
/// links gv_assets without `js/gv_bundle.js` (gv_script's tests, ...) failed to link. Now it
/// is opt-in: without `enable_web_downloads` a download fails at once with a hint; with it the
/// download starts (and holds the loading gate).
#[cfg(target_os = "emscripten")]
#[test]
fn wasm_downloads_are_opt_in() {
    use gv_core::Reply;
    let mut app = app_with(vec![]);
    let tok = match app.dispatch("bundle.download", json!({"url": "http://127.0.0.1:9/x.gvpk"}), true) {
        Reply::Deferred(t) => t,
        Reply::Now(r) => panic!("deferred: {r:?}"),
    };
    gv_assets::pump(&mut app);
    let (_, r) = app.api.take_completed().into_iter().find(|(t, _)| *t == tok).expect("answered at once");
    let e = r.unwrap_err();
    assert_eq!((e.code, check(&e)), (codes::UNSUPPORTED, "unsupported"), "{e}");
    assert!(e.hint_text().unwrap_or("").contains("enable_web_downloads"), "{e}");
    assert_eq!(gv_assets::sim_pending(&app), 0);

    bundle::net::enable_web_downloads();
    let r = app.dispatch("bundle.download", json!({"url": "http://127.0.0.1:9/y.gvpk"}), true);
    assert!(matches!(r, Reply::Deferred(_)));
    gv_assets::pump(&mut app);
    assert_eq!(gv_assets::sim_pending(&app), 1, "in flight (fetch answers on the JS event loop)");
}
