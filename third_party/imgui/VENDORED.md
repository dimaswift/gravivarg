# Vendored: ocornut/imgui (Dear ImGui)

- Upstream: https://github.com/ocornut/imgui
- Release: `v1.93.1` (`IMGUI_VERSION_NUM 19310`, master branch: no docking, no multi-viewport)
- Archive: `https://github.com/ocornut/imgui/archive/refs/tags/v1.93.1.tar.gz`,
  sha256 `ab054563b427b32d3096a1bd975813d355aaabecfeb537f13cfda9d1dedfe2af`
- License: MIT (`LICENSE.txt`)

## What is here
Only the core library, unmodified: `imgui.cpp`, `imgui_draw.cpp`, `imgui_tables.cpp`,
`imgui_widgets.cpp`, `imgui.h`, `imgui_internal.h`, `imconfig.h`, `imstb_rectpack.h`,
`imstb_textedit.h`, `imstb_truetype.h`. Not vendored: `imgui_demo.cpp`, `backends/`, `misc/`,
`examples/`, `docs/`.

## How it is used
`crates/gv_ui` is the only user. Its `build.rs` compiles these files and its own shim
(`crates/gv_ui/cpp/gv_imgui.cpp`, a flat C API) with the `cc` crate, natively and for
`wasm32-unknown-emscripten`. Configuration is in `crates/gv_ui/cpp/gv_imconfig.h`
(`IMGUI_USER_CONFIG`), so nothing in this folder is edited: no demo, no debug tools, no file or
shell functions, no obsolete API, a thread-local context pointer, and `IM_ASSERT` routed to the
engine log instead of `abort()`.

No binding crate and no cimgui: the binding crates on crates.io either refuse the emscripten
target (`dear-imgui-sys` 0.23) or wrap a Dear ImGui that is years old (`imgui` 0.12), and the web
build is first-class here. The renderer is not an ImGui backend either: gv_ui turns the draw
data into a neutral draw list that gv_gfx draws with sokol (docs/systems/ui.md).

## Local patches
None.

## Updating
1. Download the new release archive, check its sha256, unpack it outside the repository.
2. Copy the files listed above over the ones here; update the release, URL and sha256 above.
3. Read the release notes for "Breaking changes": the shim uses the texture protocol
   (`ImTextureData`, `ImGuiBackendFlags_RendererHasTextures`), `ImDrawCmd::GetTexID()`,
   `style.FontSizeBase` / `FontScaleMain`, the `io.Add*Event` functions and widget signatures.
4. `cargo test -p gv_ui`, `cargo wtest -p gv_ui`, then `cargo xtask check` (the gv_gfx golden
   images include a UI frame: a changed glyph or metric shows there).
