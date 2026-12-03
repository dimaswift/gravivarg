//! End-to-end tests on the real `packages/core` parts.
//! - `committed_assets_are_up_to_date` needs no SolidCraft (hash/sha checks only).
//! - `cook_real_part_with_solidcraft` runs solidcraft-cli on a copy of the crank arm; it is
//!   skipped (with a message) when the CLI is not installed.
use gv_assets::PartDef;
use gv_cook::cad::SolidCraft;
use gv_cook::collider::collider_contains;
use gv_cook::cook::{self, Options};
use std::f64::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

#[test]
fn committed_assets_are_up_to_date() {
    let opts = Options { root: Some(repo()), ..Default::default() };
    let rep = cook::check(&opts).unwrap();
    let bad: Vec<_> = rep.items.iter().filter(|i| i.status != "ok").collect();
    assert!(bad.is_empty(), "cooked assets are stale; run `cargo run -p gv_cook -- cook`: {bad:#?}");
    assert!(rep.items.len() >= 3, "{:?}", rep.items);
    for name in ["spur_gear", "perforated_beam", "crank_arm"] {
        assert!(rep.items.iter().any(|i| i.name == name), "missing part {name}");
        let p: PartDef =
            serde_json::from_str(&fs::read_to_string(repo().join(format!("packages/core/parts/{name}.part.json"))).unwrap()).unwrap();
        assert!(p.mass.unwrap() > 0.0 && p.inertia.unwrap() > 0.0, "{name}");
        assert!(!p.anchors.is_empty(), "{name} has no anchors");
    }
}

#[test]
fn cook_real_part_with_solidcraft() {
    let sc = match SolidCraft::locate(None) {
        Ok(sc) => sc,
        Err(e) => {
            eprintln!("SKIPPED cook_real_part_with_solidcraft: {}", e.to_string().replace('\n', " "));
            return;
        }
    };
    let repo = repo();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("gv_cook_real_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let pkg = tmp.join("packages/core");
    fs::create_dir_all(pkg.join("src/parts")).unwrap();
    fs::copy(repo.join("packages/core/package.toml"), pkg.join("package.toml")).unwrap();
    for f in ["crank_arm.sc", "crank_arm.cook.toml"] {
        fs::copy(repo.join("packages/core/src/parts").join(f), pkg.join("src/parts").join(f)).unwrap();
    }
    let opts = Options { root: Some(tmp.clone()), ..Default::default() };

    let out = cook::cook(&opts).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].status, "cooked", "{:?}", out[0].error);
    assert_eq!(out[0].cli, "ran");
    let rep = out[0].report.as_ref().unwrap();
    // CAD truth: 2643.44 mm³ of steel (7.85 g/cm³) = 20.751 g, exact B-rep mass properties
    assert_eq!(rep.mass.source, "cad_exact");
    assert!((rep.mass.mass - 0.020751).abs() < 2e-6, "{}", rep.mass.mass);
    assert!((rep.mass.mesh_volume.unwrap() - 2.6434e-6).abs() / 2.6434e-6 < 0.01);
    let col_rep = rep.collider.as_ref().unwrap();
    assert_eq!(col_rep.holes, 3, "pivot, crank pin and the lightening slot");

    let part: PartDef = serde_json::from_str(&fs::read_to_string(pkg.join("parts/crank_arm.part.json")).unwrap()).unwrap();
    assert_eq!(part.anchors["pivot"], [0.0, 0.0]);
    assert_eq!(part.anchors["crank_pin"], [0.04, 0.0]);
    assert_eq!(part.anchors["tip"], [0.046, 0.0]);
    let col = gv_assets::decode_collider(&fs::read(pkg.join("colliders/crank_arm.gvcol")).unwrap()).unwrap();
    // pins of the nominal hole diameters fit: the hole interiors are free of collider
    for (c, r) in [([0.0, 0.0], 3.1e-3), ([0.04, 0.0], 2.1e-3)] {
        for k in 0..360 {
            let a = TAU * k as f64 / 360.0;
            assert!(!collider_contains(&col, [c[0] + (r - 1e-6) * a.cos(), c[1] + (r - 1e-6) * a.sin()], 0.0), "hole at {c:?}, {k}°");
        }
    }

    // byte-identical to the committed assets when cooked with the same SolidCraft version
    let committed: PartDef =
        serde_json::from_str(&fs::read_to_string(repo.join("packages/core/parts/crank_arm.part.json")).unwrap()).unwrap();
    if committed.source["solidcraft"].as_str() == Some(sc.version.as_str()) {
        for f in ["parts/crank_arm.part.json", "meshes/crank_arm.gvmesh", "colliders/crank_arm.gvcol"] {
            assert!(
                fs::read(pkg.join(f)).unwrap() == fs::read(repo.join("packages/core").join(f)).unwrap(),
                "{f} differs from the committed file"
            );
        }
    } else {
        eprintln!(
            "note: committed assets were cooked with SolidCraft {}, installed {}: byte comparison skipped",
            committed.source["solidcraft"], sc.version
        );
    }

    // up to date: check passes, cook skips
    assert!(cook::check(&opts).unwrap().ok());
    let out = cook::cook(&opts).unwrap();
    assert_eq!(out[0].status, "up_to_date");

    // a settings change makes it stale; re-cooking reuses the SolidCraft run from the cache
    let toml = pkg.join("src/parts/crank_arm.cook.toml");
    let mut text = fs::read_to_string(&toml).unwrap();
    text.push_str("\n[collider]\nsagitta_mm = 0.1\n");
    fs::write(&toml, text).unwrap();
    let rep = cook::check(&opts).unwrap();
    assert_eq!(rep.items[0].status, "stale", "{:?}", rep.items);
    assert!(rep.items[0].reason.as_deref().unwrap().contains("settings"), "{:?}", rep.items[0]);
    let out = cook::cook(&opts).unwrap();
    assert_eq!((out[0].status, out[0].cli), ("cooked", "cached"));
    assert!(cook::check(&opts).unwrap().ok());

    // a corrupted output is reported
    fs::write(pkg.join("meshes/crank_arm.gvmesh"), b"junk").unwrap();
    let rep = cook::check(&opts).unwrap();
    assert_eq!(rep.items[0].status, "invalid", "{:?}", rep.items);

    // no `bodies` in the cook.toml: the design's bodies are listed by SolidCraft
    fs::write(pkg.join("src/parts/crank_default.cook.toml"), "design = \"crank_arm.sc\"\n").unwrap();
    let only = Options { only: Some("crank_default".into()), ..opts.clone() };
    let out = cook::cook(&only).unwrap();
    assert_eq!(out[0].status, "cooked", "{:?}", out[0].error);
    let part: PartDef = serde_json::from_str(&fs::read_to_string(pkg.join("parts/crank_default.part.json")).unwrap()).unwrap();
    assert_eq!(part.source["bodies"], serde_json::json!(["Crank"]));
    assert_eq!(part.anchors["pivot"], [0.0, 0.0]);
    assert!(cook::check(&only).unwrap().ok());
    let _ = fs::remove_dir_all(&tmp);
}
