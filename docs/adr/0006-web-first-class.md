# ADR 0006: Web (wasm32-unknown-emscripten) is first-class

Status: accepted (2026-12-03)

Every simulation crate must build and pass tests under `cargo wtest` (node). Emscripten over
wasm32-unknown-unknown because Luau (C++) and sokol (C) need a libc/C++ runtime and emscripten
provides fetch/IDBFS/websocket/audio glue. Single-threaded for now. Dev happens natively; the web
smoke test and golden hashes catch divergence.
