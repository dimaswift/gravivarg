# ADR 0001: Rust host with vendored sokol-rust

Status: accepted (2026-12-03)

Rust gives one language for engine, tools and tests, strong wasm support via emscripten, and
safe concurrency for IO/audio threads. sokol provides a thin, proven Metal/WebGL2 layer. We
vendor sokol-rust at a pinned rev (third_party/sokol-rust, VENDORED.md) because upstream build.rs
uses relative link-search hacks and the shader compiler must match the bindings exactly
(sokol-tools-bin pinned; older shdc builds are incompatible). WGPU backend on emscripten was
broken in the spike; revisit later via the `wgsl` output we already generate.
