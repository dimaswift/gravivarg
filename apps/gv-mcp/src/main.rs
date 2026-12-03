//! gv-mcp: the agent's door into gravivarg. A stdio MCP server plus a loopback WebSocket
//! listener ("bridge") that engines dial into: native, headless and browser builds alike.
//!
//! ```text
//! agent ──MCP/stdio──▶ gv-mcp ◀──WebSocket (JSON-RPC 2.0)── engine (gv_control::Hub)
//! ```
//!
//! stdout is the MCP channel: this program never prints anything else there. Diagnostics go to
//! stderr. Usage: `gv-mcp [--port N] [--root DIR]` (env: GV_BRIDGE_PORT, GV_ROOT).
mod bridge;
mod launch;
mod shots;
mod tools;
mod util;

use rmcp::{ServiceExt, transport::stdio};
use std::{path::PathBuf, process::ExitCode};

const DEFAULT_PORT: u16 = 47800;

const HELP: &str = "\
gv-mcp - MCP server (stdio) + engine bridge for gravivarg

USAGE: gv-mcp [--port N] [--root DIR] [--state DIR]

  --port N    bridge port on 127.0.0.1 (default $GV_BRIDGE_PORT or 47800; 0 = any free port;
              falls back to a free port when taken). Engines find it in <root>/.gravivarg/bridge.json.
  --root DIR  project root (default $GV_ROOT, else the nearest workspace Cargo.toml above cwd).
  --state DIR bridge.json, logs/, shots/ (default $GV_STATE_DIR, else <root>/.gravivarg).

Environment: GV_ENGINE_BIN (prebuilt engine for engine_launch), GV_CHROME (browser for web mode),
GV_WEB_XTASK_ARGS (extra `cargo xtask web` args).
Run by an MCP client (see .mcp.json); it speaks JSON-RPC on stdin/stdout.";

struct Args {
    port: u16,
    root: Option<PathBuf>,
    state: Option<PathBuf>,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut port = std::env::var("GV_BRIDGE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
    let mut root = None;
    let mut state = std::env::var_os("GV_STATE_DIR").map(PathBuf::from);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let (key, inline) = match a.split_once('=') {
            Some((k, v)) => (k.to_string(), Some(v.to_string())),
            None => (a.clone(), None),
        };
        let mut value = |name: &str| inline.clone().or_else(|| it.next()).ok_or(format!("{name} needs a value"));
        match key.as_str() {
            "-h" | "--help" => return Ok(None),
            "-V" | "--version" => {
                eprintln!("gv-mcp {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--port" => port = value("--port")?.parse().map_err(|e| format!("--port: {e}"))?,
            "--root" => root = Some(PathBuf::from(value("--root")?)),
            "--state" => state = Some(PathBuf::from(value("--state")?)),
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(Some(Args { port, root, state }))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => {
            eprintln!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("gv-mcp: {e}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("gv-mcp: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gv-mcp: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let root = util::find_root(args.root);
    let root = root.canonicalize().unwrap_or(root);
    let state = args.state.map(|s| root.join(s)).unwrap_or_else(|| root.join(".gravivarg"));
    let bridge = bridge::Bridge::start(root.clone(), state, args.port).await?;
    eprintln!(
        "gv-mcp {}: bridge {} (root {}, discovery {})",
        env!("CARGO_PKG_VERSION"),
        bridge.engine_url(),
        root.display(),
        bridge.bridge_file.display()
    );

    let running = tools::GvMcp::new(bridge.clone()).serve(stdio()).await?;
    let ct = running.cancellation_token();
    tokio::spawn(async move {
        shutdown_signal().await;
        ct.cancel();
    });
    let _ = running.waiting().await;
    bridge.shutdown().await;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int), Ok(mut hup)) =
            (signal(SignalKind::terminate()), signal(SignalKind::interrupt()), signal(SignalKind::hangup()))
        else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
            _ = hup.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
