//! gravivarg — the game executable. Native: `cargo run -p gravivarg -- [--mode=windowed|headless|nogpu]
//! [--ticks=N] [--print-hash] ...` (`--help` lists everything). Web: the same binary built for
//! wasm32-unknown-emscripten, served with web/index.html; URL params become arguments.
//! It boots the workshop (`gravivarg::START_SCENE`) unless `--scene=` says otherwise.
fn main() {
    // Node (wasm): GV_* from process.env (GV_CONTROL_TOKEN, GV_DATA_DIR, GV_SEED…), as natively.
    gv_platform::web::import_node_env();
    let cfg = match gv_engine::EngineConfig::from_env() {
        Ok(c) => c,
        Err(e) if e.help => {
            println!("{e}");
            return;
        }
        Err(e) => {
            eprintln!("gravivarg: {e}");
            gv_platform_report(&e.message);
            std::process::exit(gv_engine::exit::CONFIG);
        }
    };
    let mut cfg = cfg;
    gravivarg::configure(&mut cfg);
    let (mode, scene) = (cfg.mode.name(), cfg.scene.clone());
    let code = gv_engine::run(cfg, move |app| {
        gravivarg::add_plugins_for(app, mode, scene.as_deref());
    });
    if code != 0 {
        std::process::exit(code);
    }
}

/// Web: show configuration errors in the page's error overlay.
fn gv_platform_report(msg: &str) {
    gv_platform::web::report_error(&format!("gravivarg: {msg}"));
}
