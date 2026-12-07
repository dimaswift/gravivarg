// Dear ImGui configuration for gv_ui (IMGUI_USER_CONFIG). The vendored files in
// third_party/imgui stay unmodified; everything the engine needs differently is here.
#pragma once

// Nothing that is not needed in a shipped game, and nothing that touches files or the shell
// (the web build has neither; saves and settings go through gv_persist).
#define IMGUI_DISABLE_DEMO_WINDOWS
#define IMGUI_DISABLE_DEBUG_TOOLS
#define IMGUI_DISABLE_OBSOLETE_FUNCTIONS
#define IMGUI_DISABLE_FILE_FUNCTIONS
#define IMGUI_DISABLE_DEFAULT_SHELL_FUNCTIONS
#define IMGUI_DISABLE_WIN32_FUNCTIONS

// A failed assert is recorded for the engine log instead of aborting the process: the UI is
// built from data that agents and mods write. gv_ui clamps what it passes in, so a recorded
// assert is a bug to fix there (its tests require that none fires).
#ifdef __cplusplus
extern "C" {
#endif
void gvui_assert_failed(const char* expr, const char* file, int line);
#ifdef __cplusplus
}
#endif
#define IM_ASSERT(_EXPR) ((void)((_EXPR) || (gvui_assert_failed(#_EXPR, __FILE__, __LINE__), 0)))

// One current context per thread: tests run engines on several threads at once.
#ifdef __cplusplus
struct ImGuiContext;
extern thread_local ImGuiContext* GvImGuiContext;
#define GImGui GvImGuiContext
#endif
