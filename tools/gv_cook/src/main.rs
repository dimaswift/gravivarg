//! gv_cook — SolidCraft designs → cooked engine assets. See docs/systems/cooking.md.
use gv_cook::cook::{self, Options};
use gv_cook::{CookError, inspect};
use std::path::PathBuf;
use std::process::ExitCode;

/// stdout printing that ignores a closed pipe (`gv_cook inspect … | head`) instead of panicking.
macro_rules! out {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = write!(std::io::stdout(), $($t)*);
    }};
}
macro_rules! outln {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($t)*);
    }};
}

const USAGE: &str = "\
gv_cook — cook SolidCraft designs into engine assets (docs/systems/cooking.md)

USAGE:
  gv_cook [cook]  [--package <id>] [--only <name>] [--force] [--no-cache] [--json] [--root <dir>] [--solidcraft <cli>]
  gv_cook check   [--package <id>] [--only <name>] [--json] [--root <dir>]
  gv_cook inspect <file.gvmesh|file.gvcol|file.part.json|file.glb> [--json] [--png <out.png>] [--lod <n>] [--size <px>]
  gv_cook help

cook     (default) cooks packages/<pkg>/src/parts/<name>.cook.toml (+ variants) into meshes/,
         colliders/, parts/ and prefabs/parts/ of the package; skips parts that are up to date
         unless --force (re-convert from the cached SolidCraft run in .gravivarg/cook-cache) or
         --no-cache (re-run solidcraft-cli too).
check    exits 1 if any cooked asset is missing, stale or corrupt (no SolidCraft needed).
inspect  prints stats (triangles per LOD, aabb, convex parts, area, holes, mass, anchors);
         --png renders it (part: shaded front view + collider outline | convex parts + anchors).

Exit codes: 0 ok, 1 cook/check failure, 2 usage error.
SolidCraft CLI: --solidcraft, $GV_SOLIDCRAFT_CLI, `solidcraft-cli` on PATH, or the macOS app bundle.";

struct Args {
    cmd: String,
    positional: Vec<String>,
    opts: Options,
    json: bool,
    png: Option<PathBuf>,
    lod: usize,
    size: u32,
}

fn parse(argv: &[String]) -> Result<Args, String> {
    let mut a = Args { cmd: String::new(), positional: vec![], opts: Options::default(), json: false, png: None, lod: 0, size: 512 };
    let mut it = argv.iter().peekable();
    // No command (or options first): `cook`, so `cargo xtask cook` cooks everything.
    a.cmd = match it.peek() {
        None => "cook".into(),
        Some(s) if s.starts_with('-') && !matches!(s.as_str(), "-h" | "--help") => "cook".into(),
        Some(_) => it.next().cloned().unwrap_or_default(),
    };
    while let Some(arg) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--package" | "-p" => a.opts.package = Some(val(arg)?),
            "--only" => a.opts.only = Some(val(arg)?),
            "--force" | "-f" => a.opts.force = true,
            "--no-cache" => a.opts.no_cache = true,
            "--root" => a.opts.root = Some(PathBuf::from(val(arg)?)),
            "--solidcraft" => a.opts.solidcraft = Some(PathBuf::from(val(arg)?)),
            "--json" => a.json = true,
            "--png" => a.png = Some(PathBuf::from(val(arg)?)),
            "--lod" => a.lod = val(arg)?.parse().map_err(|_| "--lod takes a number".to_string())?,
            "--size" => {
                a.size = val(arg)?.parse().map_err(|_| "--size takes a number of pixels".to_string())?;
                if !(16..=8192).contains(&a.size) {
                    return Err("--size must be 16..=8192".into());
                }
            }
            "-h" | "--help" => a.cmd = "help".into(),
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            s => a.positional.push(s.to_string()),
        }
    }
    Ok(a)
}

fn fail(e: &CookError) -> ExitCode {
    eprintln!("error: {e}");
    ExitCode::from(1)
}

fn run_cook(a: &Args) -> ExitCode {
    let outcomes = match cook::cook(&a.opts) {
        Ok(o) => o,
        Err(e) => return fail(&e),
    };
    let failed = outcomes.iter().filter(|o| o.status == "failed").count();
    if a.json {
        outln!("{}", serde_json::to_string_pretty(&outcomes).unwrap_or_default());
    } else {
        for o in &outcomes {
            match o.status {
                "failed" => eprintln!("FAILED  {}\n  error: {}", o.name, o.error.as_deref().unwrap_or("?")),
                "up_to_date" => {
                    outln!("ok      {} (up to date)", o.name);
                    for f in &o.files_written {
                        outln!("  wrote {f}");
                    }
                }
                _ => {
                    let r = o.report.as_ref();
                    let tris: Vec<String> = r.map(|r| r.mesh.lods.iter().map(|l| l.triangles.to_string()).collect()).unwrap_or_default();
                    let col = r
                        .and_then(|r| r.collider.as_ref())
                        .map(|c| format!("{} convex parts, {} holes", c.convex_parts, c.holes))
                        .unwrap_or("no collider".into());
                    let mass = r.map(|r| format!("{:.5} kg [{}]", r.mass.mass, r.mass.source)).unwrap_or_default();
                    outln!(
                        "cooked  {}: tris [{}], {}, {}, cli {:.2}s ({}), convert {:.3}s",
                        o.name,
                        tris.join("/"),
                        col,
                        mass,
                        o.cli_seconds,
                        o.cli,
                        o.convert_seconds
                    );
                    for f in &o.files_written {
                        outln!("  wrote {f}");
                    }
                }
            }
            for w in &o.warnings {
                eprintln!("  warning: {w}");
            }
        }
        let cooked = outcomes.iter().filter(|o| o.status == "cooked").count();
        outln!("{} part(s): {cooked} cooked, {} up to date, {failed} failed", outcomes.len(), outcomes.len() - cooked - failed);
    }
    if failed > 0 { ExitCode::from(1) } else { ExitCode::SUCCESS }
}

fn run_check(a: &Args) -> ExitCode {
    let rep = match cook::check(&a.opts) {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    if a.json {
        outln!("{}", serde_json::to_string_pretty(&rep).unwrap_or_default());
    } else {
        for i in &rep.items {
            match &i.reason {
                Some(r) => outln!("{:<8}{}: {r}", i.status, i.name),
                None => outln!("{:<8}{}", i.status, i.name),
            }
        }
        for w in &rep.warnings {
            eprintln!("warning: {w}");
        }
        let bad = rep.items.iter().filter(|i| i.status != "ok").count();
        outln!("{} part(s) checked, {bad} need cooking", rep.items.len());
    }
    if rep.ok() { ExitCode::SUCCESS } else { ExitCode::from(1) }
}

fn run_inspect(a: &Args) -> ExitCode {
    let [file] = a.positional.as_slice() else {
        eprintln!("error: inspect takes exactly one file\n\n{USAGE}");
        return ExitCode::from(2);
    };
    let asset = match inspect::load(std::path::Path::new(file)) {
        Ok(x) => x,
        Err(e) => return fail(&e),
    };
    let stats = inspect::stats(&asset);
    if a.json {
        outln!("{}", serde_json::to_string_pretty(&stats).unwrap_or_default());
    } else {
        out!("{}", inspect::text(&stats));
    }
    if let Some(png) = &a.png {
        match inspect::render(&asset, a.lod, a.size) {
            Ok(bytes) => {
                if let Err(e) = std::fs::write(png, bytes) {
                    return fail(&CookError::new(format!("write {}: {e}", png.display())));
                }
                if !a.json {
                    outln!("wrote {}", png.display());
                }
            }
            Err(e) => return fail(&e),
        }
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match a.cmd.as_str() {
        "cook" | "check" if !a.positional.is_empty() => {
            eprintln!("error: unexpected argument {:?} (use --only <name>)\n\n{USAGE}", a.positional[0]);
            ExitCode::from(2)
        }
        "cook" => run_cook(&a),
        "check" => run_check(&a),
        "inspect" => run_inspect(&a),
        "help" | "-h" | "--help" => {
            outln!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("error: unknown command '{other}'\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
