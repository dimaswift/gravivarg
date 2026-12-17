//! `cargo xtask <command>`: the project's task runner (std only, no dependencies).
//! `cargo xtask help` lists the commands; docs/systems/tooling.md explains them.
mod bootstrap;
mod packages;
mod serve;
mod sha256;
mod tasks;
mod util;
mod web;

use std::process::ExitCode;
use util::Fail;

const HELP: &str = "\
cargo xtask <command> [options]

  help                         this text
  bootstrap [--check]          install pinned tools/bin/sokol-shdc (sha256-verified) and check the
                               toolchain (rustup targets, emcc, node, Chrome, solidcraft-cli);
                               prints the exact fix command for anything missing
  check                        the CI gate: fmt --check (workspace members only) + clippy -D warnings
                               + native tests + wasm tests (under node)
  fmt [--check]                rustfmt every workspace member (never third_party/)
  test [native|wasm|e2e|mcp|all]
                               native: cargo test --workspace
                               wasm:   cargo wtest for the cross-platform crates ($GV_WASM_CRATES)
                               e2e:    gv-mcp bridge e2e + echo engine native == wasm + gravivarg
                                       nogpu hash: native twice == wasm under node
                               mcp:    scripted MCP agent sessions: echo engine (tools/agent/mcp_e2e.py)
                                       + real engine nogpu/headless/node (tools/agent/engine_e2e.py)
                                       + asset bundles across engines (tools/agent/bundle_e2e.py)
                                       + the five workshop use cases, nogpu/node/headless with the
                                       same hashes and a picture each (tools/agent/workshop_e2e.py)
  web [--profile web-dev|web-size] [--release] [--serve] [--open] [--port N] [--smoke]
      [--package P (--bin B | --example E)] [--no-build] [--smoke-args \"k=v ...\"] [--expect TEXT] [--allow-errors]
      [--timeout S] [--dist DIR]
                               build wasm32-unknown-emscripten, assemble dist/web (web/index.html or a
                               generated shell + .js/.wasm + packages/ with the index.json the browser
                               mounts; packages' src/ CAD sources are left out), optionally serve it
                               (std HTTP server: MIME types, Range, no-store) or smoke-test it in
                               headless Chrome. Screenshots / cooked-parts check on the assembled
                               dist: node web/smoke.mjs [--scene=web/smoke/parts.scene.json]
                               [--regress: DPR-only change, save after a reload, no 404s]
  serve [--dir D] [--port N]   serve a directory (default dist/web) like `web --serve --no-build`
  cook [args...]               cargo run -p gv_cook -- args...
  golden [--update]            run golden tests (native + wasm); --update rewrites expected values
                               (GV_UPDATE_GOLDEN=1)
  mcp [--install]              build gv-mcp; --install copies a release build to tools/bin/gv-mcp
                               (used by .mcp.json when present)
  ci                           check + test e2e + test mcp + web --smoke (nogpu hash in Chrome ==
                               native, windowed start scene) + node web/smoke.mjs --regress

Environment: GV_CHROME (Chrome binary), GV_WASM_CRATES (comma list for wasm tests),
GV_SOKOL_SHDC (a local sokol-shdc to install instead of downloading).";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest) = match args.split_first() {
        Some((c, r)) => (c.as_str(), r.to_vec()),
        None => ("help", Vec::new()),
    };
    let r: Result<(), Fail> = match cmd {
        "help" | "-h" | "--help" => {
            println!("{HELP}");
            Ok(())
        }
        "bootstrap" => bootstrap::run(&rest),
        "check" => tasks::check(&rest),
        "fmt" => tasks::fmt(&rest),
        "test" => tasks::test(&rest),
        "web" => web::run(&rest),
        "serve" => web::serve_cmd(&rest),
        "cook" => tasks::cook(&rest),
        "golden" => tasks::golden(&rest),
        "mcp" => tasks::mcp(&rest),
        "ci" => tasks::ci(&rest),
        other => Err(Fail::usage(format!("unknown command '{other}'"))),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => {
            eprintln!("xtask: {}", f.msg);
            if f.usage {
                eprintln!("run `cargo xtask help` for usage");
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
