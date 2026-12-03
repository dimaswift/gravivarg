//! gravivarg — **stub** entry point. Real modes (windowed/headless/nogpu, web) come with gv_engine.
fn main() {
    let app = gv_engine::build_app(&gv_engine::EngineConfig::default());
    println!("gravivarg {} — {} API methods, plugins: {:?}", gv_core::ENGINE_VERSION, app.api.len(), app.plugins());
}
