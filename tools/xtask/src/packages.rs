//! Package roots for the web build: copy `packages/` into `dist/web/packages/` and write the
//! `index.json` the browser needs to mount it (a browser cannot list directories).
//!
//! The listing rules mirror `gv_assets::io::fs_list_root` / `build_root_index` (xtask stays
//! std-only, so they are re-implemented here):
//! - root entries and package files are sorted by name (bytes); names starting with '.' are
//!   skipped;
//! - a root folder with a `package.toml` file is a package; its files are listed recursively
//!   with package-relative '/' paths and byte sizes (symlinks inside a package are skipped);
//! - root files named `*.gvpk` are archives; anything else at the root is not part of it.
//!
//! Format (keys in this order):
//! `{"format": 1, "packages": [{"dir": "core", "files": [{"path": "scenes/a.scene.json",
//! "size": 123}]}], "archives": ["x.gvpk"]}`
use crate::util::Fail;
use std::{
    ffi::OsString,
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// Top-level package folders that are never copied to the web build: `src/` holds the
/// SolidCraft sources of cooked parts (`.sc`, `.cook.toml`, `.build.json`), which only
/// `gv_cook` reads; the engine loads the cooked `meshes/`, `colliders/` and `parts/`.
pub const SOURCE_ONLY_DIRS: &[&str] = &["src"];

/// What [`copy_packages`] put into the destination.
#[derive(Debug, Default, PartialEq)]
pub struct Copied {
    pub packages: usize,
    pub archives: usize,
    pub files: usize,
    pub bytes: u64,
    /// Source-only folders left out (`core/src`, …).
    pub skipped: Vec<String>,
}

fn utf8_name(name: &OsString, at: &Path) -> Result<String, Fail> {
    name.to_str().map(str::to_string).ok_or_else(|| {
        Fail::new(format!("{}: file name is not valid UTF-8; asset paths must be UTF-8 (rename it)", at.join(name).display()))
    })
}

/// Non-hidden entries of `dir`, sorted by name.
fn sorted_entries(dir: &Path) -> Result<Vec<(String, PathBuf, std::fs::Metadata)>, Fail> {
    let rd = std::fs::read_dir(dir).map_err(|e| Fail::new(format!("cannot read {}: {e}", dir.display())))?;
    let mut items: Vec<std::fs::DirEntry> = rd.collect::<Result<_, _>>().map_err(|e| Fail::new(format!("{}: {e}", dir.display())))?;
    items.sort_by_key(|e| e.file_name());
    let mut out = Vec::new();
    for e in items {
        let name = utf8_name(&e.file_name(), dir)?;
        if name.starts_with('.') {
            continue;
        }
        // DirEntry::metadata does not follow symlinks (same as gv_assets::io::walk_files)
        let meta = e.metadata().map_err(|err| Fail::new(format!("{}: {err}", e.path().display())))?;
        out.push((name, e.path(), meta));
    }
    Ok(out)
}

/// Package-relative files under `dir` (sorted, '/' separators) with their sizes.
fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, u64)>) -> Result<(), Fail> {
    for (name, path, meta) in sorted_entries(dir)? {
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        if meta.is_dir() {
            walk(&path, &rel, out)?;
        } else if meta.is_file() {
            out.push((rel, meta.len()));
        }
    }
    Ok(())
}

/// Packages (folder name + files) and archives of a package root.
type Listing = (Vec<(String, Vec<(String, u64)>)>, Vec<String>);

fn list_root(root: &Path) -> Result<Listing, Fail> {
    let mut packages = Vec::new();
    let mut archives = Vec::new();
    for (name, path, _) in sorted_entries(root)? {
        // like fs_list_root: Path::is_dir / is_file follow symlinks at the root level
        if path.is_dir() && path.join("package.toml").is_file() {
            let mut files = Vec::new();
            walk(&path, "", &mut files)?;
            packages.push((name, files));
        } else if path.is_file() && name.ends_with(".gvpk") {
            archives.push(name);
        }
    }
    Ok((packages, archives))
}

/// `s` as a JSON string literal (quotes included).
pub fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{8}' => o.push_str("\\b"),
            '\u{c}' => o.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The `index.json` of a package root, in the format `gv_assets::io::RootListing::
/// from_index_json` reads (one file entry per line).
pub fn root_index_json(root: &Path) -> Result<String, Fail> {
    let (packages, archives) = list_root(root)?;
    let mut s = String::from("{\"format\": 1, \"packages\": [");
    for (i, (dir, files)) in packages.iter().enumerate() {
        s.push_str(if i == 0 { "\n" } else { ",\n" });
        let _ = write!(s, "  {{\"dir\": {}, \"files\": [", json_str(dir));
        for (j, (path, size)) in files.iter().enumerate() {
            s.push_str(if j == 0 { "\n" } else { ",\n" });
            let _ = write!(s, "    {{\"path\": {}, \"size\": {size}}}", json_str(path));
        }
        s.push_str(if files.is_empty() { "]}" } else { "\n  ]}" });
    }
    s.push_str(if packages.is_empty() { "], \"archives\": [" } else { "\n], \"archives\": [" });
    let a: Vec<String> = archives.iter().map(|a| json_str(a)).collect();
    s.push_str(&a.join(", "));
    s.push_str("]}\n");
    Ok(s)
}

fn copy_tree(src: &Path, dst: &Path, c: &mut Copied) -> Result<(), Fail> {
    std::fs::create_dir_all(dst)?;
    for (name, path, meta) in sorted_entries(src)? {
        if meta.is_dir() {
            copy_tree(&path, &dst.join(&name), c)?;
        } else if meta.is_file() {
            c.bytes += std::fs::copy(&path, dst.join(&name)).map_err(|e| Fail::new(format!("copy {}: {e}", path.display())))?;
            c.files += 1;
        }
    }
    Ok(())
}

/// Copy the packages and archives of package root `src` into `dst` (created), leaving out
/// hidden files, [`SOURCE_ONLY_DIRS`] and anything at the root that is neither a package nor
/// an archive, then write `dst/index.json` (listing exactly what was copied).
pub fn copy_packages(src: &Path, dst: &Path) -> Result<Copied, Fail> {
    let mut c = Copied::default();
    std::fs::create_dir_all(dst)?;
    let (packages, archives) = list_root(src)?;
    for (dir, _) in &packages {
        let from = src.join(dir);
        let to = dst.join(dir);
        std::fs::create_dir_all(&to)?;
        for (name, path, meta) in sorted_entries(&from)? {
            if meta.is_dir() && SOURCE_ONLY_DIRS.contains(&name.as_str()) {
                c.skipped.push(format!("{dir}/{name}"));
            } else if meta.is_dir() {
                copy_tree(&path, &to.join(&name), &mut c)?;
            } else if meta.is_file() {
                c.bytes += std::fs::copy(&path, to.join(&name))?;
                c.files += 1;
            }
        }
        c.packages += 1;
    }
    for a in &archives {
        c.bytes += std::fs::copy(src.join(a), dst.join(a))?;
        c.files += 1;
        c.archives += 1;
    }
    std::fs::write(dst.join("index.json"), root_index_json(dst)?)?;
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(json_str("a/b.json"), "\"a/b.json\"");
        assert_eq!(json_str("q\"b\\n\nt\tc\u{1}é"), "\"q\\\"b\\\\n\\nt\\tc\\u0001é\"");
        assert_eq!(json_str("\u{8}\u{c}\r\u{1f}\u{7f}"), "\"\\b\\f\\r\\u001f\u{7f}\"");
    }

    #[test]
    fn copies_packages_and_writes_the_index() {
        let tmp = std::env::temp_dir().join(format!("xtask-packages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (src, dst) = (tmp.join("packages"), tmp.join("dist/packages"));
        put(&src, "core/package.toml", "[package]\nid = \"core\"\n");
        put(&src, "core/scenes/b.scene.json", "{}");
        put(&src, "core/scenes/a \"q\".scene.json", "abc");
        put(&src, "core/meshes/gear.gvmesh", "12345");
        put(&src, "core/.DS_Store", "x");
        put(&src, "core/src/parts/gear.sc", "design");
        put(&src, "core/scripts/src/kept.lua", "-- only the top-level src/ is source-only");
        put(&src, "a_mod/package.toml", "");
        put(&src, "notes/readme.txt", "not a package");
        put(&src, "big.gvpk", "GVPK");
        put(&src, ".hidden.gvpk", "GVPK");
        put(&src, "README.md", "root file");

        let c = copy_packages(&src, &dst).unwrap();
        assert_eq!((c.packages, c.archives, c.files), (2, 1, 7), "{c:?}");
        assert_eq!(c.skipped, vec!["core/src".to_string()]);
        assert!(!dst.join("core/src").exists() && !dst.join("notes").exists() && !dst.join("README.md").exists());
        assert!(dst.join("core/scripts/src/kept.lua").is_file() && dst.join("big.gvpk").is_file());

        let index = std::fs::read_to_string(dst.join("index.json")).unwrap();
        let expected = r#"{"format": 1, "packages": [
  {"dir": "a_mod", "files": [
    {"path": "package.toml", "size": 0}
  ]},
  {"dir": "core", "files": [
    {"path": "meshes/gear.gvmesh", "size": 5},
    {"path": "package.toml", "size": 22},
    {"path": "scenes/a \"q\".scene.json", "size": 3},
    {"path": "scenes/b.scene.json", "size": 2},
    {"path": "scripts/src/kept.lua", "size": 41}
  ]}
], "archives": ["big.gvpk"]}
"#;
        assert_eq!(index, expected);
        // the source tree lists src/ (it is a plain listing); only the copy leaves it out
        assert!(root_index_json(&src).unwrap().contains("\"src/parts/gear.sc\""));

        let empty = tmp.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(root_index_json(&empty).unwrap(), "{\"format\": 1, \"packages\": [], \"archives\": []}\n");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
