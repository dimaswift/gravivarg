# Vendored: floooh/sokol-rust

- Upstream: https://github.com/floooh/sokol-rust
- Revision: `34d95fae9d56768e5f7c8c4b28d45de29eb80378` (2026-12-02), generated from floooh/sokol `c483ef73`
- Matching shader compiler: sokol-tools-bin `4f5b2796806875dcf0a5a5dfa9f9dab462726a5e`
  (`bin/osx_arm64/sokol-shdc`, sha256 `54b98765886f4abd3bb86ffcf8c75c5073073a7fb009e7f693fb2f4d9ce3baa6`).
  `cargo xtask bootstrap` installs it to `tools/bin/sokol-shdc`. **Never use an older sokol-shdc**:
  output from a 2024 build does not compile against these bindings (pre-`sg_view` API).

## Local patches
1. `Cargo.toml`: removed `[[example]]` entries (examples are not vendored).
2. `build.rs`: removed `cargo:rustc-link-search=src/sokol/c/` and `=target/debug/` (relative-path hacks
   that are meaningless when sokol is a dependency).
3. Removed `Cargo.lock`, `fmt.sh`, `compile-shaders.sh`, `test.html`.

## Known upstream quirks (handled elsewhere, do not "fix" here without updating the docs)
- `build.rs` emits `cargo:rustc-link-arg=-sUSE_WEBGL2`, which does NOT propagate to dependent crates.
  `apps/gravivarg/build.rs` passes the WebGL2 link flags itself.
- `sokol_app.h` declares `EM_JS_DEPS` that wasm-ld does not see inside an rlib; the app passes
  `-sDEFAULT_LIBRARY_FUNCS_TO_INCLUDE=$withStackSave,$stringToUTF8OnStack,$findCanvasEventTarget`.
- The WGPU backend for emscripten is broken in `build.rs` (uses obsolete `-sUSE_WEBGPU`).
- sokol_gfx has no GPU->CPU readback; `gv_gfx::capture` implements Metal/WebGL2 readback.
- The API changes often (2025: `sg_view`, `write_transient`, no `sg_update_buffer`). Code samples
  found online are usually stale. Read `src/gfx.rs` and `src/sokol/c/sokol_gfx.h` in this folder.

## Updating
1. Copy the new upstream `src/`, `build.rs`, `Cargo.toml` here, re-apply the patches above.
2. Install the sokol-tools-bin build that matches, update the pin in `tools/xtask` and this file.
3. `cargo xtask shaders` (regenerate), `cargo clean` (stale C objects cause struct-layout corruption),
   then `cargo xtask check`.

## Patch: clippy allow (2026-12-03)

`src/lib.rs` and `build.rs` have `#![allow(clippy::all)]`: the vendored crate sits inside the
workspace directory, so cargo makes it a workspace member and `cargo clippy --workspace -- -D
warnings` lints it. lib.rs stops at a deny-level lint (`not_unsafe_ptr_arg_deref`, src/log.rs) in
the generated bindings; build.rs at `useless_borrows_in_formatting` (new in clippy 1.97).
Re-apply after updating the vendored copy.
