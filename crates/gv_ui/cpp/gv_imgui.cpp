// gv_ui's shim over Dear ImGui: a flat C API (`gvui_*`) for src/imgui/ffi.rs.
//
// Rules:
// - Rust never sees an ImGui type or enum value. Flags are this file's own bits (GV_*), mapped
//   here; style colours and variables go by NAME. An ImGui update is then a change to this
//   file only.
// - Every function except gvui_create / gvui_destroy / gvui_make_current works on the current
//   context of the calling thread (the Rust side makes its context current before a frame).
// - No C++ exceptions, RTTI or standard containers: the file builds with -fno-exceptions
//   -fno-rtti natively and for wasm32-unknown-emscripten.
#include "imgui.h"
#include "imgui_internal.h"

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

thread_local ImGuiContext* GvImGuiContext = nullptr;

// ------------------------------------------------------------------------------------ asserts

static thread_local int g_assert_count = 0;
static thread_local char g_assert_msg[512] = {0};

extern "C" void gvui_assert_failed(const char* expr, const char* file, int line) {
    if (g_assert_count == 0) {
        const char* base = file ? strrchr(file, '/') : nullptr;
        snprintf(g_assert_msg, sizeof(g_assert_msg), "%s (%s:%d)", expr ? expr : "?", base ? base + 1 : (file ? file : "?"), line);
    }
    g_assert_count++;
}

extern "C" {

/// Number of failed asserts on this thread since the last call; the first one's text goes
/// into `buf` (NUL-terminated, truncated to `cap`).
int gvui_take_asserts(char* buf, int cap) {
    int n = g_assert_count;
    if (buf && cap > 0) {
        snprintf(buf, (size_t)cap, "%s", n > 0 ? g_assert_msg : "");
    }
    g_assert_count = 0;
    g_assert_msg[0] = 0;
    return n;
}

// ------------------------------------------------------------------------------------ context

struct GvUi {
    ImGuiContext* ctx;
    uint64_t next_tex;
    char* clipboard; // last text handed to ImGui by gvui_set_clipboard (owned)
    int clipboard_changed; // ImGui wrote the clipboard since gvui_take_clipboard
    char* clipboard_out; // what ImGui wrote (owned)
};

static const char* gv_get_clipboard(ImGuiContext* ctx) {
    GvUi* u = (GvUi*)ctx->PlatformIO.Platform_ClipboardUserData;
    return (u && u->clipboard) ? u->clipboard : "";
}
static void gv_set_clipboard(ImGuiContext* ctx, const char* text) {
    GvUi* u = (GvUi*)ctx->PlatformIO.Platform_ClipboardUserData;
    if (!u) return;
    free(u->clipboard_out);
    size_t n = text ? strlen(text) : 0;
    u->clipboard_out = (char*)malloc(n + 1);
    if (u->clipboard_out) {
        memcpy(u->clipboard_out, text ? text : "", n);
        u->clipboard_out[n] = 0;
        u->clipboard_changed = 1;
    }
    // ImGui reads back what it wrote (copy then paste inside the UI)
    free(u->clipboard);
    u->clipboard = (char*)malloc(n + 1);
    if (u->clipboard) {
        memcpy(u->clipboard, text ? text : "", n);
        u->clipboard[n] = 0;
    }
}

// ImGui reports a recovered usage error (a missing End, a mismatched Pop) here instead of
// asserting; it is a gv_ui bug all the same, so it is counted with the asserts.
static void gv_error(ImGuiContext*, void*, const char* msg) { gvui_assert_failed(msg ? msg : "?", "error recovery", 0); }

/// Not thread-safe: ImGui decompresses the embedded font through process-wide statics, so
/// the Rust side creates contexts under a lock.
GvUi* gvui_create(void) {
    GvUi* u = (GvUi*)calloc(1, sizeof(GvUi));
    if (!u) return nullptr;
    ImGuiContext* prev = GvImGuiContext;
    u->ctx = ImGui::CreateContext();
    u->next_tex = 1;
    ImGui::SetCurrentContext(u->ctx);
    ImGuiIO& io = ImGui::GetIO();
    io.IniFilename = nullptr;
    io.LogFilename = nullptr;
    io.BackendPlatformName = "gv_ui";
    io.BackendRendererName = "gv_gfx";
    io.BackendFlags |= ImGuiBackendFlags_RendererHasTextures | ImGuiBackendFlags_RendererHasVtxOffset;
    io.ConfigErrorRecovery = true;
    io.ConfigErrorRecoveryEnableAssert = false;
    io.ConfigErrorRecoveryEnableDebugLog = false;
    io.ConfigErrorRecoveryEnableTooltip = false;
    u->ctx->ErrorCallback = gv_error;
    u->ctx->ErrorCallbackUserData = u;
    io.ConfigWindowsMoveFromTitleBarOnly = true;
    io.DisplaySize = ImVec2(1280.0f, 720.0f);
    ImGuiPlatformIO& pio = ImGui::GetPlatformIO();
    pio.Platform_GetClipboardTextFn = gv_get_clipboard;
    pio.Platform_SetClipboardTextFn = gv_set_clipboard;
    pio.Platform_ClipboardUserData = u;
    // WebGL2 guarantees 2048; every target the engine runs on has 4096.
    pio.Renderer_TextureMaxWidth = 4096;
    pio.Renderer_TextureMaxHeight = 4096;
    io.Fonts->AddFontDefaultVector();
    ImGui::StyleColorsDark();
    ImGui::SetCurrentContext(prev);
    return u;
}

void gvui_destroy(GvUi* u) {
    if (!u) return;
    ImGuiContext* prev = GvImGuiContext;
    ImGui::SetCurrentContext(u->ctx);
    // The renderer side (gv_gfx) drops its textures by itself when they leave the draw list;
    // tell ImGui they are gone so DestroyContext does not complain about live textures.
    for (ImTextureData* tex : ImGui::GetPlatformIO().Textures) {
        if (tex->RefCount == 1) {
            tex->SetTexID(ImTextureID_Invalid);
            tex->SetStatus(ImTextureStatus_Destroyed);
        }
    }
    ImGui::DestroyContext(u->ctx);
    ImGui::SetCurrentContext(prev == u->ctx ? nullptr : prev);
    free(u->clipboard);
    free(u->clipboard_out);
    free(u);
}

void gvui_make_current(GvUi* u) { ImGui::SetCurrentContext(u ? u->ctx : nullptr); }

const char* gvui_version(void) { return IMGUI_VERSION; }
/// sizeof(ImDrawVert) and sizeof(ImDrawIdx): the Rust side reads the buffers as 20-byte
/// vertices and u16 indices and checks these once.
int gvui_vertex_size(void) { return (int)sizeof(ImDrawVert); }
int gvui_index_size(void) { return (int)sizeof(ImDrawIdx); }

/// 1 when the UI font of `u` has a glyph for code point `c` (else ImGui draws its fallback,
/// '?'). Works on `u`'s context whatever context is current.
int gvui_has_glyph(GvUi* u, unsigned int c) {
    if (!u || c > 0xFFFF) return 0;
    ImGuiContext* prev = GvImGuiContext;
    ImGui::SetCurrentContext(u->ctx);
    ImFontAtlas* atlas = ImGui::GetIO().Fonts;
    int found = atlas->Fonts.Size > 0 && atlas->Fonts[0]->IsGlyphInFont((ImWchar)c) ? 1 : 0;
    ImGui::SetCurrentContext(prev);
    return found;
}

// ------------------------------------------------------------------------------------- input

void gvui_mouse_pos(float x, float y) { ImGui::GetIO().AddMousePosEvent(x, y); }
void gvui_mouse_leave(void) { ImGui::GetIO().AddMousePosEvent(-FLT_MAX, -FLT_MAX); }
void gvui_mouse_button(int button, int down) {
    if (button >= 0 && button < 3) ImGui::GetIO().AddMouseButtonEvent(button, down != 0);
}
void gvui_mouse_wheel(float x, float y) { ImGui::GetIO().AddMouseWheelEvent(x, y); }
void gvui_focus(int focused) { ImGui::GetIO().AddFocusEvent(focused != 0); }
void gvui_char(unsigned int c) {
    if (c >= 32 && c != 127 && c <= 0x10FFFF) ImGui::GetIO().AddInputCharacter(c);
}

struct KeyName {
    const char* name;
    ImGuiKey key;
};
// The engine's key names (gv_platform::Key::name) -> ImGui keys.
static const KeyName KEYS[] = {
    {"space", ImGuiKey_Space}, {"apostrophe", ImGuiKey_Apostrophe}, {"comma", ImGuiKey_Comma}, {"minus", ImGuiKey_Minus},
    {"period", ImGuiKey_Period}, {"slash", ImGuiKey_Slash},
    {"0", ImGuiKey_0}, {"1", ImGuiKey_1}, {"2", ImGuiKey_2}, {"3", ImGuiKey_3}, {"4", ImGuiKey_4},
    {"5", ImGuiKey_5}, {"6", ImGuiKey_6}, {"7", ImGuiKey_7}, {"8", ImGuiKey_8}, {"9", ImGuiKey_9},
    {"semicolon", ImGuiKey_Semicolon}, {"equal", ImGuiKey_Equal},
    {"a", ImGuiKey_A}, {"b", ImGuiKey_B}, {"c", ImGuiKey_C}, {"d", ImGuiKey_D}, {"e", ImGuiKey_E}, {"f", ImGuiKey_F},
    {"g", ImGuiKey_G}, {"h", ImGuiKey_H}, {"i", ImGuiKey_I}, {"j", ImGuiKey_J}, {"k", ImGuiKey_K}, {"l", ImGuiKey_L},
    {"m", ImGuiKey_M}, {"n", ImGuiKey_N}, {"o", ImGuiKey_O}, {"p", ImGuiKey_P}, {"q", ImGuiKey_Q}, {"r", ImGuiKey_R},
    {"s", ImGuiKey_S}, {"t", ImGuiKey_T}, {"u", ImGuiKey_U}, {"v", ImGuiKey_V}, {"w", ImGuiKey_W}, {"x", ImGuiKey_X},
    {"y", ImGuiKey_Y}, {"z", ImGuiKey_Z},
    {"left_bracket", ImGuiKey_LeftBracket}, {"backslash", ImGuiKey_Backslash}, {"right_bracket", ImGuiKey_RightBracket},
    {"grave_accent", ImGuiKey_GraveAccent}, {"world_1", ImGuiKey_Oem102}, {"world_2", ImGuiKey_Oem102},
    {"escape", ImGuiKey_Escape}, {"enter", ImGuiKey_Enter}, {"tab", ImGuiKey_Tab}, {"backspace", ImGuiKey_Backspace},
    {"insert", ImGuiKey_Insert}, {"delete", ImGuiKey_Delete}, {"right", ImGuiKey_RightArrow}, {"left", ImGuiKey_LeftArrow},
    {"down", ImGuiKey_DownArrow}, {"up", ImGuiKey_UpArrow}, {"page_up", ImGuiKey_PageUp}, {"page_down", ImGuiKey_PageDown},
    {"home", ImGuiKey_Home}, {"end", ImGuiKey_End}, {"caps_lock", ImGuiKey_CapsLock}, {"scroll_lock", ImGuiKey_ScrollLock},
    {"num_lock", ImGuiKey_NumLock}, {"print_screen", ImGuiKey_PrintScreen}, {"pause", ImGuiKey_Pause},
    {"f1", ImGuiKey_F1}, {"f2", ImGuiKey_F2}, {"f3", ImGuiKey_F3}, {"f4", ImGuiKey_F4}, {"f5", ImGuiKey_F5}, {"f6", ImGuiKey_F6},
    {"f7", ImGuiKey_F7}, {"f8", ImGuiKey_F8}, {"f9", ImGuiKey_F9}, {"f10", ImGuiKey_F10}, {"f11", ImGuiKey_F11},
    {"f12", ImGuiKey_F12}, {"f13", ImGuiKey_F13}, {"f14", ImGuiKey_F14}, {"f15", ImGuiKey_F15}, {"f16", ImGuiKey_F16},
    {"f17", ImGuiKey_F17}, {"f18", ImGuiKey_F18}, {"f19", ImGuiKey_F19}, {"f20", ImGuiKey_F20}, {"f21", ImGuiKey_F21},
    {"f22", ImGuiKey_F22}, {"f23", ImGuiKey_F23}, {"f24", ImGuiKey_F24},
    {"kp_0", ImGuiKey_Keypad0}, {"kp_1", ImGuiKey_Keypad1}, {"kp_2", ImGuiKey_Keypad2}, {"kp_3", ImGuiKey_Keypad3},
    {"kp_4", ImGuiKey_Keypad4}, {"kp_5", ImGuiKey_Keypad5}, {"kp_6", ImGuiKey_Keypad6}, {"kp_7", ImGuiKey_Keypad7},
    {"kp_8", ImGuiKey_Keypad8}, {"kp_9", ImGuiKey_Keypad9}, {"kp_decimal", ImGuiKey_KeypadDecimal},
    {"kp_divide", ImGuiKey_KeypadDivide}, {"kp_multiply", ImGuiKey_KeypadMultiply}, {"kp_subtract", ImGuiKey_KeypadSubtract},
    {"kp_add", ImGuiKey_KeypadAdd}, {"kp_enter", ImGuiKey_KeypadEnter}, {"kp_equal", ImGuiKey_KeypadEqual},
    {"left_shift", ImGuiKey_LeftShift}, {"left_control", ImGuiKey_LeftCtrl}, {"left_alt", ImGuiKey_LeftAlt},
    {"left_super", ImGuiKey_LeftSuper}, {"right_shift", ImGuiKey_RightShift}, {"right_control", ImGuiKey_RightCtrl},
    {"right_alt", ImGuiKey_RightAlt}, {"right_super", ImGuiKey_RightSuper}, {"menu", ImGuiKey_Menu},
};

/// 1 when `name` is a key ImGui knows (the event is queued), else 0.
int gvui_key(const char* name, int down) {
    if (!name) return 0;
    for (size_t i = 0; i < sizeof(KEYS) / sizeof(KEYS[0]); i++) {
        if (strcmp(KEYS[i].name, name) == 0) {
            ImGuiIO& io = ImGui::GetIO();
            ImGuiKey k = KEYS[i].key;
            // modifier state goes with the modifier keys themselves
            if (k == ImGuiKey_LeftCtrl || k == ImGuiKey_RightCtrl) io.AddKeyEvent(ImGuiMod_Ctrl, down != 0);
            if (k == ImGuiKey_LeftShift || k == ImGuiKey_RightShift) io.AddKeyEvent(ImGuiMod_Shift, down != 0);
            if (k == ImGuiKey_LeftAlt || k == ImGuiKey_RightAlt) io.AddKeyEvent(ImGuiMod_Alt, down != 0);
            if (k == ImGuiKey_LeftSuper || k == ImGuiKey_RightSuper) io.AddKeyEvent(ImGuiMod_Super, down != 0);
            io.AddKeyEvent(k, down != 0);
            return 1;
        }
    }
    return 0;
}

/// Bit 0: ImGui wants the mouse, 1: the keyboard, 2: text input, 3: any item is active.
unsigned gvui_want(void) {
    ImGuiIO& io = ImGui::GetIO();
    return (io.WantCaptureMouse ? 1u : 0u) | (io.WantCaptureKeyboard ? 2u : 0u) | (io.WantTextInput ? 4u : 0u) |
           (ImGui::IsAnyItemActive() ? 8u : 0u);
}

/// Text the system clipboard holds (ImGui pastes it on Ctrl/Cmd+V).
void gvui_set_clipboard(GvUi* u, const char* text) {
    if (!u) return;
    free(u->clipboard);
    size_t n = text ? strlen(text) : 0;
    u->clipboard = (char*)malloc(n + 1);
    if (u->clipboard) {
        memcpy(u->clipboard, text ? text : "", n);
        u->clipboard[n] = 0;
    }
}
/// Text ImGui copied since the last call (NULL when none); valid until the next call.
const char* gvui_take_clipboard(GvUi* u) {
    if (!u || !u->clipboard_changed) return nullptr;
    u->clipboard_changed = 0;
    return u->clipboard_out;
}

// ------------------------------------------------------------------------------------- frame

void gvui_new_frame(float w, float h, float scale, float dt) {
    ImGuiIO& io = ImGui::GetIO();
    io.DisplaySize = ImVec2(w >= 1.0f ? w : 1.0f, h >= 1.0f ? h : 1.0f);
    float s = (scale > 0.05f && scale < 16.0f) ? scale : 1.0f;
    io.DisplayFramebufferScale = ImVec2(s, s);
    io.DeltaTime = (dt > 1e-5f && dt < 10.0f) ? dt : (1.0f / 60.0f);
    ImGui::NewFrame();
}

struct GvDrawInfo {
    float pos[2];
    float size[2];
    float scale[2];
    int lists;
    int total_vtx;
    int total_idx;
};
struct GvListInfo {
    const void* vtx; // ImDrawVert: pos[2] f32, uv[2] f32, col u32 (20 bytes)
    const void* idx; // u16
    int vtx_count;
    int idx_count;
    int cmd_count;
};
struct GvCmdInfo {
    float clip[4];
    uint64_t tex;
    unsigned vtx_offset;
    unsigned idx_offset;
    unsigned elem_count;
    int callback;
};

void gvui_render(GvDrawInfo* out) {
    ImGui::Render();
    ImDrawData* dd = ImGui::GetDrawData();
    if (!out) return;
    memset(out, 0, sizeof(*out));
    if (!dd || !dd->Valid) return;
    out->pos[0] = dd->DisplayPos.x;
    out->pos[1] = dd->DisplayPos.y;
    out->size[0] = dd->DisplaySize.x;
    out->size[1] = dd->DisplaySize.y;
    out->scale[0] = dd->FramebufferScale.x;
    out->scale[1] = dd->FramebufferScale.y;
    out->lists = dd->CmdLists.Size;
    out->total_vtx = dd->TotalVtxCount;
    out->total_idx = dd->TotalIdxCount;
}

/// End a frame without producing draw data (a frame that is not shown).
void gvui_end_frame(void) { ImGui::EndFrame(); }

int gvui_draw_list(int i, GvListInfo* out) {
    ImDrawData* dd = ImGui::GetDrawData();
    if (!out || !dd || !dd->Valid || i < 0 || i >= dd->CmdLists.Size) return 0;
    const ImDrawList* l = dd->CmdLists.Data[i];
    out->vtx = l->VtxBuffer.Data;
    out->idx = l->IdxBuffer.Data;
    out->vtx_count = l->VtxBuffer.Size;
    out->idx_count = l->IdxBuffer.Size;
    out->cmd_count = l->CmdBuffer.Size;
    return 1;
}

int gvui_draw_cmd(int list, int cmd, GvCmdInfo* out) {
    ImDrawData* dd = ImGui::GetDrawData();
    if (!out || !dd || !dd->Valid || list < 0 || list >= dd->CmdLists.Size) return 0;
    const ImDrawList* l = dd->CmdLists.Data[list];
    if (cmd < 0 || cmd >= l->CmdBuffer.Size) return 0;
    const ImDrawCmd& c = l->CmdBuffer.Data[cmd];
    out->clip[0] = c.ClipRect.x;
    out->clip[1] = c.ClipRect.y;
    out->clip[2] = c.ClipRect.z;
    out->clip[3] = c.ClipRect.w;
    out->callback = c.UserCallback != nullptr;
    // GetTexID asserts on a texture that was never created; report 0 instead
    out->tex = 0;
    if (!out->callback) {
        if (c.TexRef._TexData)
            out->tex = (uint64_t)c.TexRef._TexData->TexID;
        else
            out->tex = (uint64_t)c.TexRef._TexID;
    }
    out->vtx_offset = c.VtxOffset;
    out->idx_offset = c.IdxOffset;
    out->elem_count = c.ElemCount;
    return 1;
}

// ---------------------------------------------------------------------------------- textures

struct GvTexInfo {
    uint64_t id; // 0 = not created yet
    const void* pixels; // width * height * bpp bytes, or NULL
    int status; // 0 ok, 1 destroyed, 2 want create, 3 want updates, 4 want destroy
    int width;
    int height;
    int bpp;
    int unused_frames;
};

int gvui_tex_count(void) { return ImGui::GetPlatformIO().Textures.Size; }

int gvui_tex_info(int i, GvTexInfo* out) {
    ImVector<ImTextureData*>& t = ImGui::GetPlatformIO().Textures;
    if (!out || i < 0 || i >= t.Size) return 0;
    ImTextureData* tex = t.Data[i];
    out->id = (uint64_t)tex->TexID;
    out->pixels = tex->Pixels;
    out->status = (int)tex->Status;
    out->width = tex->Width;
    out->height = tex->Height;
    out->bpp = tex->BytesPerPixel;
    out->unused_frames = tex->UnusedFrames;
    return 1;
}

/// The renderer side has taken the pixels: a wanted create gets a new id (returned), a wanted
/// update keeps its id, a wanted destroy is acknowledged (returns 0).
uint64_t gvui_tex_done(GvUi* u, int i) {
    ImVector<ImTextureData*>& t = ImGui::GetPlatformIO().Textures;
    if (!u || i < 0 || i >= t.Size) return 0;
    ImTextureData* tex = t.Data[i];
    switch (tex->Status) {
    case ImTextureStatus_WantCreate: {
        uint64_t id = u->next_tex++;
        tex->SetTexID((ImTextureID)id);
        tex->SetStatus(ImTextureStatus_OK);
        return id;
    }
    case ImTextureStatus_WantUpdates:
        tex->SetStatus(ImTextureStatus_OK);
        return (uint64_t)tex->TexID;
    case ImTextureStatus_WantDestroy:
        tex->SetTexID(ImTextureID_Invalid);
        tex->SetStatus(ImTextureStatus_Destroyed);
        return 0;
    default:
        return (uint64_t)tex->TexID;
    }
}

// ------------------------------------------------------------------------------------- style

/// 0 dark, 1 light, 2 classic: every colour and size back to ImGui's defaults.
void gvui_style_reset(int base) {
    ImGuiStyle& s = ImGui::GetStyle();
    float font = s.FontSizeBase;
    s = ImGuiStyle();
    s.FontSizeBase = font;
    if (base == 1)
        ImGui::StyleColorsLight(&s);
    else if (base == 2)
        ImGui::StyleColorsClassic(&s);
    else
        ImGui::StyleColorsDark(&s);
}

int gvui_color_count(void) { return ImGuiCol_COUNT; }
const char* gvui_color_name(int i) { return (i >= 0 && i < ImGuiCol_COUNT) ? ImGui::GetStyleColorName(i) : ""; }
void gvui_color_get(int i, float* rgba) {
    if (i < 0 || i >= ImGuiCol_COUNT || !rgba) return;
    const ImVec4& c = ImGui::GetStyle().Colors[i];
    rgba[0] = c.x;
    rgba[1] = c.y;
    rgba[2] = c.z;
    rgba[3] = c.w;
}
void gvui_color_set(int i, const float* rgba) {
    if (i < 0 || i >= ImGuiCol_COUNT || !rgba) return;
    ImGui::GetStyle().Colors[i] = ImVec4(rgba[0], rgba[1], rgba[2], rgba[3]);
}

struct StyleVar {
    const char* name;
    size_t offset;
    int count; // floats: 1 or 2
    float min, max;
};
#define SV1(n, lo, hi) {#n, offsetof(ImGuiStyle, n), 1, lo, hi}
#define SV2(n, lo, hi) {#n, offsetof(ImGuiStyle, n), 2, lo, hi}
static const StyleVar STYLE_VARS[] = {
    SV1(Alpha, 0.05f, 1.0f), SV1(DisabledAlpha, 0.0f, 1.0f), SV2(WindowPadding, 0.0f, 64.0f), SV1(WindowRounding, 0.0f, 32.0f),
    SV1(WindowBorderSize, 0.0f, 8.0f), SV2(WindowMinSize, 1.0f, 4096.0f), SV2(WindowTitleAlign, 0.0f, 1.0f),
    SV1(ChildRounding, 0.0f, 32.0f), SV1(ChildBorderSize, 0.0f, 8.0f), SV1(PopupRounding, 0.0f, 32.0f),
    SV1(PopupBorderSize, 0.0f, 8.0f), SV2(FramePadding, 0.0f, 64.0f), SV1(FrameRounding, 0.0f, 32.0f),
    SV1(FrameBorderSize, 0.0f, 8.0f), SV2(ItemSpacing, 0.0f, 64.0f), SV2(ItemInnerSpacing, 0.0f, 64.0f),
    SV2(CellPadding, 0.0f, 64.0f), SV1(IndentSpacing, 0.0f, 128.0f), SV1(ScrollbarSize, 1.0f, 64.0f),
    SV1(ScrollbarRounding, 0.0f, 32.0f), SV1(GrabMinSize, 1.0f, 64.0f), SV1(GrabRounding, 0.0f, 32.0f),
    SV1(TabRounding, 0.0f, 32.0f), SV1(TabBorderSize, 0.0f, 8.0f), SV1(TabBarBorderSize, 0.0f, 8.0f),
    SV1(TabBarOverlineSize, 0.0f, 8.0f), SV2(ButtonTextAlign, 0.0f, 1.0f), SV2(SelectableTextAlign, 0.0f, 1.0f),
    SV1(SeparatorSize, 1.0f, 16.0f), SV1(SeparatorTextBorderSize, 0.0f, 16.0f), SV2(SeparatorTextAlign, 0.0f, 1.0f),
    SV2(SeparatorTextPadding, 0.0f, 64.0f), SV2(DisplaySafeAreaPadding, 0.0f, 128.0f), SV1(MenuItemRounding, 0.0f, 32.0f),
    SV1(SelectableRounding, 0.0f, 32.0f), SV1(InputTextCursorSize, 1.0f, 8.0f),
};
#undef SV1
#undef SV2
static const int STYLE_VAR_COUNT = (int)(sizeof(STYLE_VARS) / sizeof(STYLE_VARS[0]));

int gvui_style_var_count(void) { return STYLE_VAR_COUNT; }
const char* gvui_style_var_name(int i) { return (i >= 0 && i < STYLE_VAR_COUNT) ? STYLE_VARS[i].name : ""; }
/// Number of floats of variable `i` (1 or 2; 0 = no such variable). Needs no context.
int gvui_style_var_size(int i) { return (i >= 0 && i < STYLE_VAR_COUNT) ? STYLE_VARS[i].count : 0; }
/// Number of floats of variable `i` (1 or 2); its values go to `out[0..2]`.
int gvui_style_var_get(int i, float* out) {
    if (i < 0 || i >= STYLE_VAR_COUNT || !out) return 0;
    const float* p = (const float*)((const char*)&ImGui::GetStyle() + STYLE_VARS[i].offset);
    out[0] = p[0];
    out[1] = STYLE_VARS[i].count > 1 ? p[1] : 0.0f;
    return STYLE_VARS[i].count;
}
static float clampf(float v, float lo, float hi) { return !(v >= lo) ? lo : (v > hi ? hi : v); }
void gvui_style_var_set(int i, float x, float y) {
    if (i < 0 || i >= STYLE_VAR_COUNT) return;
    const StyleVar& v = STYLE_VARS[i];
    float* p = (float*)((char*)&ImGui::GetStyle() + v.offset);
    p[0] = clampf(x, v.min, v.max);
    if (v.count > 1) p[1] = clampf(y, v.min, v.max);
}
/// Scale every size of the style (not the font) by `scale`. Call once after the variables.
void gvui_style_scale(float scale) { ImGui::GetStyle().ScaleAllSizes(clampf(scale, 0.25f, 8.0f)); }
/// Base font size in points and a global font scale.
void gvui_style_font(float size, float scale) {
    ImGuiStyle& s = ImGui::GetStyle();
    s.FontSizeBase = clampf(size, 6.0f, 96.0f);
    s.FontScaleMain = clampf(scale, 0.25f, 8.0f);
}

// ----------------------------------------------------------------------------------- windows

enum {
    GV_WIN_NO_TITLE = 1 << 0,
    GV_WIN_NO_RESIZE = 1 << 1,
    GV_WIN_NO_MOVE = 1 << 2,
    GV_WIN_NO_SCROLLBAR = 1 << 3,
    GV_WIN_NO_COLLAPSE = 1 << 4,
    GV_WIN_AUTO_RESIZE = 1 << 5,
    GV_WIN_NO_BACKGROUND = 1 << 6,
    GV_WIN_NO_INPUTS = 1 << 7,
    GV_WIN_MENU_BAR = 1 << 8,
    GV_WIN_NO_FOCUS_ON_APPEARING = 1 << 9,
    GV_WIN_NO_BRING_TO_FRONT = 1 << 10,
    GV_WIN_NO_NAV = 1 << 11,
    GV_WIN_HORIZONTAL_SCROLL = 1 << 12,
};
static ImGuiWindowFlags win_flags(unsigned f) {
    ImGuiWindowFlags o = ImGuiWindowFlags_NoSavedSettings;
    if (f & GV_WIN_NO_TITLE) o |= ImGuiWindowFlags_NoTitleBar;
    if (f & GV_WIN_NO_RESIZE) o |= ImGuiWindowFlags_NoResize;
    if (f & GV_WIN_NO_MOVE) o |= ImGuiWindowFlags_NoMove;
    if (f & GV_WIN_NO_SCROLLBAR) o |= ImGuiWindowFlags_NoScrollbar;
    if (f & GV_WIN_NO_COLLAPSE) o |= ImGuiWindowFlags_NoCollapse;
    if (f & GV_WIN_AUTO_RESIZE) o |= ImGuiWindowFlags_AlwaysAutoResize;
    if (f & GV_WIN_NO_BACKGROUND) o |= ImGuiWindowFlags_NoBackground;
    if (f & GV_WIN_NO_INPUTS) o |= ImGuiWindowFlags_NoInputs;
    if (f & GV_WIN_MENU_BAR) o |= ImGuiWindowFlags_MenuBar;
    if (f & GV_WIN_NO_FOCUS_ON_APPEARING) o |= ImGuiWindowFlags_NoFocusOnAppearing;
    if (f & GV_WIN_NO_BRING_TO_FRONT) o |= ImGuiWindowFlags_NoBringToFrontOnFocus;
    if (f & GV_WIN_NO_NAV) o |= ImGuiWindowFlags_NoNav;
    if (f & GV_WIN_HORIZONTAL_SCROLL) o |= ImGuiWindowFlags_HorizontalScrollbar;
    return o;
}

/// `cond`: 0 always, 1 when the window first appears.
void gvui_next_window_pos(float x, float y, int cond, float pivot_x, float pivot_y) {
    ImGui::SetNextWindowPos(ImVec2(x, y), cond == 1 ? ImGuiCond_Appearing : ImGuiCond_Always, ImVec2(pivot_x, pivot_y));
}
void gvui_next_window_size(float w, float h, int cond) {
    ImGui::SetNextWindowSize(ImVec2(w, h), cond == 1 ? ImGuiCond_Appearing : ImGuiCond_Always);
}
void gvui_next_window_size_limits(float min_w, float min_h, float max_w, float max_h) {
    ImGui::SetNextWindowSizeConstraints(ImVec2(min_w, min_h), ImVec2(max_w > 0 ? max_w : FLT_MAX, max_h > 0 ? max_h : FLT_MAX));
}
void gvui_next_window_bg_alpha(float a) { ImGui::SetNextWindowBgAlpha(clampf(a, 0.0f, 1.0f)); }
void gvui_next_window_focus(void) { ImGui::SetNextWindowFocus(); }

/// Returns bit 0: the window is open (draw its content); bit 1: the close button was pressed
/// (only with `closable`). Always pair with gvui_end.
int gvui_begin(const char* name, unsigned flags, int closable) {
    bool open = true;
    bool shown = ImGui::Begin(name, closable ? &open : nullptr, win_flags(flags));
    return (shown ? 1 : 0) | (open ? 0 : 2);
}
void gvui_end(void) { ImGui::End(); }

/// `border`: 0 none, 1 border, 2 frame style. Sizes: 0 = rest of the space, < 0 = rest minus.
/// Always pair with gvui_end_child.
int gvui_begin_child(const char* id, float w, float h, int border, int auto_y, unsigned flags) {
    ImGuiChildFlags cf = 0;
    if (border == 1) cf |= ImGuiChildFlags_Borders;
    if (border == 2) cf |= ImGuiChildFlags_FrameStyle;
    if (auto_y) cf |= ImGuiChildFlags_AutoResizeY;
    return ImGui::BeginChild(id, ImVec2(w, h), cf, win_flags(flags) & ~ImGuiWindowFlags_NoSavedSettings) ? 1 : 0;
}
void gvui_end_child(void) { ImGui::EndChild(); }

/// The part of the viewport windows may use: the display minus the main menu bar (as of the
/// last frame).
void gvui_work_rect(float* out) {
    const ImGuiViewport* vp = ImGui::GetMainViewport();
    out[0] = vp->WorkPos.x;
    out[1] = vp->WorkPos.y;
    out[2] = vp->WorkPos.x + vp->WorkSize.x;
    out[3] = vp->WorkPos.y + vp->WorkSize.y;
}

void gvui_window_rect(float* out) {
    ImVec2 p = ImGui::GetWindowPos(), s = ImGui::GetWindowSize();
    out[0] = p.x;
    out[1] = p.y;
    out[2] = p.x + s.x;
    out[3] = p.y + s.y;
}

// ------------------------------------------------------------------------------------ layout

void gvui_separator(void) { ImGui::Separator(); }
void gvui_same_line(float offset, float spacing) { ImGui::SameLine(offset, spacing); }
void gvui_spacing(void) { ImGui::Spacing(); }
void gvui_dummy(float w, float h) { ImGui::Dummy(ImVec2(w, h)); }
void gvui_indent(float w) { ImGui::Indent(w); }
void gvui_unindent(float w) { ImGui::Unindent(w); }
void gvui_begin_group(void) { ImGui::BeginGroup(); }
void gvui_end_group(void) { ImGui::EndGroup(); }
void gvui_next_item_width(float w) { ImGui::SetNextItemWidth(w); }
void gvui_align_text_to_frame(void) { ImGui::AlignTextToFramePadding(); }
void gvui_content_avail(float* out) {
    ImVec2 a = ImGui::GetContentRegionAvail();
    out[0] = a.x;
    out[1] = a.y;
}
void gvui_text_size(const char* text, int len, float* out) {
    ImVec2 s = ImGui::CalcTextSize(text, text + (len > 0 ? len : 0));
    out[0] = s.x;
    out[1] = s.y;
}
float gvui_frame_height(void) { return ImGui::GetFrameHeight(); }
void gvui_style_metrics(float* out) {
    const ImGuiStyle& s = ImGui::GetStyle();
    out[0] = s.ItemSpacing.x;
    out[1] = s.ItemSpacing.y;
    out[2] = s.FramePadding.x;
    out[3] = s.FramePadding.y;
    out[4] = s.WindowPadding.x;
    out[5] = s.WindowPadding.y;
}

void gvui_push_id(const char* id, int len) { ImGui::PushID(id, id + (len > 0 ? len : 0)); }
void gvui_pop_id(void) { ImGui::PopID(); }
void gvui_begin_disabled(int disabled) { ImGui::BeginDisabled(disabled != 0); }
void gvui_end_disabled(void) { ImGui::EndDisabled(); }
void gvui_push_color(int idx, const float* rgba) {
    if (idx >= 0 && idx < ImGuiCol_COUNT) ImGui::PushStyleColor(idx, ImVec4(rgba[0], rgba[1], rgba[2], rgba[3]));
}
void gvui_pop_color(int n) {
    if (n > 0) ImGui::PopStyleColor(n);
}
void gvui_push_font_size(float size) { ImGui::PushFont(nullptr, clampf(size, 6.0f, 96.0f)); }
void gvui_pop_font(void) { ImGui::PopFont(); }
void gvui_push_wrap(float x) { ImGui::PushTextWrapPos(x); }
void gvui_pop_wrap(void) { ImGui::PopTextWrapPos(); }

// -------------------------------------------------------------------------------------- text

void gvui_text(const char* text, int len) { ImGui::TextUnformatted(text, text + (len > 0 ? len : 0)); }
void gvui_text_wrapped(const char* text, int len) {
    ImGui::PushTextWrapPos(0.0f);
    ImGui::TextUnformatted(text, text + (len > 0 ? len : 0));
    ImGui::PopTextWrapPos();
}
void gvui_text_disabled(const char* text, int len) {
    ImGui::PushStyleColor(ImGuiCol_Text, ImGui::GetStyle().Colors[ImGuiCol_TextDisabled]);
    ImGui::TextUnformatted(text, text + (len > 0 ? len : 0));
    ImGui::PopStyleColor();
}
void gvui_separator_text(const char* label) { ImGui::SeparatorText(label); }
void gvui_bullet(void) { ImGui::Bullet(); }

// ----------------------------------------------------------------------------------- widgets

int gvui_button(const char* label, float w, float h) { return ImGui::Button(label, ImVec2(w, h)) ? 1 : 0; }
int gvui_small_button(const char* label) { return ImGui::SmallButton(label) ? 1 : 0; }
int gvui_checkbox(const char* label, int* value) {
    bool v = *value != 0;
    bool changed = ImGui::Checkbox(label, &v);
    *value = v ? 1 : 0;
    return changed ? 1 : 0;
}
int gvui_radio(const char* label, int active) { return ImGui::RadioButton(label, active != 0) ? 1 : 0; }

/// `flags`: bit 0 span all table columns, 1 keep a popup open, 2 report double clicks.
/// Returns bit 0 clicked, bit 1 double-clicked.
int gvui_selectable(const char* label, int selected, unsigned flags, float w, float h) {
    ImGuiSelectableFlags f = 0;
    if (flags & 1) f |= ImGuiSelectableFlags_SpanAllColumns;
    if (flags & 2) f |= ImGuiSelectableFlags_NoAutoClosePopups;
    if (flags & 4) f |= ImGuiSelectableFlags_AllowDoubleClick;
    bool hit = ImGui::Selectable(label, selected != 0, f, ImVec2(w, h));
    bool dbl = hit && (flags & 4) && ImGui::IsMouseDoubleClicked(ImGuiMouseButton_Left);
    return (hit ? 1 : 0) | (dbl ? 2 : 0);
}

static void safe_format(char* out, size_t cap, const char* fmt, const char* fallback) {
    // Only "%[flags][width][.prec]<conv>" with one conversion of the right kind is passed on:
    // the format comes from panel data.
    const char* allowed = fallback[strlen(fallback) - 1] == 'd' ? "d" : "fgeFGE";
    int convs = 0;
    bool ok = fmt && strlen(fmt) < cap;
    for (const char* p = fmt; ok && p && *p; p++) {
        if (*p != '%') continue;
        if (p[1] == '%') {
            p++;
            continue;
        }
        p++;
        while (*p && strchr("+- #0", *p)) p++;
        while (*p >= '0' && *p <= '9') p++;
        if (*p == '.') {
            p++;
            while (*p >= '0' && *p <= '9') p++;
        }
        if (!*p || !strchr(allowed, *p)) ok = false;
        convs++;
        if (!*p) break;
    }
    snprintf(out, cap, "%s", (ok && convs == 1) ? fmt : fallback);
}

/// `flags`: bit 0 clamp typed values, bit 1 logarithmic.
int gvui_slider(const char* label, double* value, double min, double max, const char* fmt, unsigned flags) {
    char f[48];
    safe_format(f, sizeof(f), fmt, "%.3f");
    ImGuiSliderFlags sf = 0;
    if (flags & 1) sf |= ImGuiSliderFlags_AlwaysClamp;
    if (flags & 2) sf |= ImGuiSliderFlags_Logarithmic;
    return ImGui::SliderScalar(label, ImGuiDataType_Double, value, &min, &max, f, sf) ? 1 : 0;
}
int gvui_slider_int(const char* label, int* value, int min, int max, const char* fmt, unsigned flags) {
    char f[48];
    safe_format(f, sizeof(f), fmt, "%d");
    return ImGui::SliderInt(label, value, min, max, f, (flags & 1) ? ImGuiSliderFlags_AlwaysClamp : 0) ? 1 : 0;
}
int gvui_drag(const char* label, double* value, float speed, double min, double max, const char* fmt) {
    char f[48];
    safe_format(f, sizeof(f), fmt, "%.3f");
    return ImGui::DragScalar(label, ImGuiDataType_Double, value, speed, &min, &max, f, ImGuiSliderFlags_AlwaysClamp) ? 1 : 0;
}
int gvui_input_number(const char* label, double* value, double step, const char* fmt) {
    char f[48];
    safe_format(f, sizeof(f), fmt, "%.3f");
    return ImGui::InputDouble(label, value, step, step * 10.0, f) ? 1 : 0;
}
int gvui_input_int(const char* label, int* value, int step) { return ImGui::InputInt(label, value, step, step * 10) ? 1 : 0; }

/// `buf` holds a NUL-terminated string of capacity `cap`. `flags`: bit 0 report on Enter
/// only, 1 read-only, 2 password, 3 select all on focus. `hint` may be NULL; `lines` > 1
/// makes a multi-line box of that many lines. Returns bit 0 changed (or Enter with bit 0 of
/// flags), bit 1 the edit ended (focus left after a change).
int gvui_input_text(const char* label, const char* hint, char* buf, int cap, unsigned flags, int lines) {
    ImGuiInputTextFlags f = 0;
    if (flags & 1) f |= ImGuiInputTextFlags_EnterReturnsTrue;
    if (flags & 2) f |= ImGuiInputTextFlags_ReadOnly;
    if (flags & 4) f |= ImGuiInputTextFlags_Password;
    if (flags & 8) f |= ImGuiInputTextFlags_AutoSelectAll;
    bool r;
    if (lines > 1)
        r = ImGui::InputTextMultiline(label, buf, (size_t)cap, ImVec2(0.0f, ImGui::GetTextLineHeight() * (float)lines + 8.0f), f);
    else if (hint && hint[0])
        r = ImGui::InputTextWithHint(label, hint, buf, (size_t)cap, f);
    else
        r = ImGui::InputText(label, buf, (size_t)cap, f);
    return (r ? 1 : 0) | (ImGui::IsItemDeactivatedAfterEdit() ? 2 : 0);
}

int gvui_begin_combo(const char* label, const char* preview) { return ImGui::BeginCombo(label, preview, ImGuiComboFlags_HeightLarge) ? 1 : 0; }
void gvui_end_combo(void) { ImGui::EndCombo(); }

/// `open`: -1 keep, 0 closed, 1 open (applied when the header first appears).
int gvui_collapsing(const char* label, int open) {
    return ImGui::CollapsingHeader(label, open == 1 ? ImGuiTreeNodeFlags_DefaultOpen : 0) ? 1 : 0;
}
int gvui_tree_node(const char* label, int open) {
    return ImGui::TreeNodeEx(label, (open == 1 ? ImGuiTreeNodeFlags_DefaultOpen : 0) | ImGuiTreeNodeFlags_SpanAvailWidth) ? 1 : 0;
}
void gvui_tree_pop(void) { ImGui::TreePop(); }

int gvui_begin_tab_bar(const char* id) { return ImGui::BeginTabBar(id, 0) ? 1 : 0; }
void gvui_end_tab_bar(void) { ImGui::EndTabBar(); }
int gvui_begin_tab(const char* label, int select) {
    return ImGui::BeginTabItem(label, nullptr, select ? ImGuiTabItemFlags_SetSelected : 0) ? 1 : 0;
}
void gvui_end_tab(void) { ImGui::EndTabItem(); }

int gvui_begin_main_menu_bar(void) { return ImGui::BeginMainMenuBar() ? 1 : 0; }
void gvui_end_main_menu_bar(void) { ImGui::EndMainMenuBar(); }
int gvui_begin_menu_bar(void) { return ImGui::BeginMenuBar() ? 1 : 0; }
void gvui_end_menu_bar(void) { ImGui::EndMenuBar(); }
int gvui_begin_menu(const char* label, int enabled) { return ImGui::BeginMenu(label, enabled != 0) ? 1 : 0; }
void gvui_end_menu(void) { ImGui::EndMenu(); }
int gvui_menu_item(const char* label, const char* shortcut, int selected, int enabled) {
    return ImGui::MenuItem(label, (shortcut && shortcut[0]) ? shortcut : nullptr, selected != 0, enabled != 0) ? 1 : 0;
}

void gvui_open_popup(const char* id) { ImGui::OpenPopup(id); }
int gvui_is_popup_open(const char* id) { return ImGui::IsPopupOpen(id) ? 1 : 0; }
int gvui_begin_popup(const char* id) { return ImGui::BeginPopup(id, ImGuiWindowFlags_NoSavedSettings) ? 1 : 0; }
/// Returns bit 0: open (draw the content, then gvui_end_popup); bit 1: closed by its button.
int gvui_begin_modal(const char* name, int closable, unsigned flags) {
    bool open = true;
    bool shown = ImGui::BeginPopupModal(name, closable ? &open : nullptr, win_flags(flags));
    return (shown ? 1 : 0) | (open ? 0 : 2);
}
void gvui_end_popup(void) { ImGui::EndPopup(); }
void gvui_close_popup(void) { ImGui::CloseCurrentPopup(); }

void gvui_item_tooltip(const char* text) {
    if (text && text[0]) ImGui::SetItemTooltip("%s", text);
}

/// `flags`: bit 0 borders, 1 row background, 2 resizable, 3 scroll y, 4 fixed-fit sizing.
int gvui_begin_table(const char* id, int columns, unsigned flags, float w, float h) {
    ImGuiTableFlags f = ImGuiTableFlags_NoSavedSettings;
    if (flags & 1) f |= ImGuiTableFlags_Borders;
    if (flags & 2) f |= ImGuiTableFlags_RowBg;
    if (flags & 4) f |= ImGuiTableFlags_Resizable;
    if (flags & 8) f |= ImGuiTableFlags_ScrollY;
    if (flags & 16) f |= ImGuiTableFlags_SizingFixedFit;
    if (columns < 1) columns = 1;
    if (columns > 64) columns = 64;
    return ImGui::BeginTable(id, columns, f, ImVec2(w, h)) ? 1 : 0;
}
void gvui_end_table(void) { ImGui::EndTable(); }
/// `width` > 0: fixed pixels; < 0: stretch with weight -width; 0: the table's default.
void gvui_table_column(const char* label, float width) {
    if (width > 0.0f)
        ImGui::TableSetupColumn(label, ImGuiTableColumnFlags_WidthFixed, width);
    else if (width < 0.0f)
        ImGui::TableSetupColumn(label, ImGuiTableColumnFlags_WidthStretch, -width);
    else
        ImGui::TableSetupColumn(label);
}
void gvui_table_headers(void) { ImGui::TableHeadersRow(); }
void gvui_table_next_row(void) { ImGui::TableNextRow(); }
int gvui_table_next_column(void) { return ImGui::TableNextColumn() ? 1 : 0; }

void gvui_progress(float fraction, float w, float h, const char* overlay) {
    ImGui::ProgressBar(clampf(fraction, 0.0f, 1.0f), ImVec2(w, h), (overlay && overlay[0]) ? overlay : nullptr);
}
int gvui_color_button(const char* id, const float* rgba, float w, float h) {
    return ImGui::ColorButton(id, ImVec4(rgba[0], rgba[1], rgba[2], rgba[3]), ImGuiColorEditFlags_NoTooltip, ImVec2(w, h)) ? 1 : 0;
}
int gvui_color_edit(const char* label, float* rgba) { return ImGui::ColorEdit4(label, rgba, ImGuiColorEditFlags_AlphaBar) ? 1 : 0; }

// --------------------------------------------------------------------------------- last item

/// Bit 0 hovered, 1 active, 2 clicked (left), 3 edit ended, 4 right-clicked, 5 hovered even
/// when disabled.
unsigned gvui_item_state(void) {
    return (ImGui::IsItemHovered() ? 1u : 0u) | (ImGui::IsItemActive() ? 2u : 0u) | (ImGui::IsItemClicked(0) ? 4u : 0u) |
           (ImGui::IsItemDeactivatedAfterEdit() ? 8u : 0u) | (ImGui::IsItemClicked(1) ? 16u : 0u) |
           (ImGui::IsItemHovered(ImGuiHoveredFlags_AllowWhenDisabled) ? 32u : 0u);
}
void gvui_item_rect(float* out) {
    ImVec2 a = ImGui::GetItemRectMin(), b = ImGui::GetItemRectMax();
    out[0] = a.x;
    out[1] = a.y;
    out[2] = b.x;
    out[3] = b.y;
}
void gvui_focus_next(void) { ImGui::SetKeyboardFocusHere(0); }
void gvui_default_focus(void) { ImGui::SetItemDefaultFocus(); }
int gvui_window_appearing(void) { return ImGui::IsWindowAppearing() ? 1 : 0; }

// ------------------------------------------------------------------------------------ shapes

static ImDrawList* layer(int l) { return l == 0 ? ImGui::GetBackgroundDrawList() : (l == 2 ? ImGui::GetWindowDrawList() : ImGui::GetForegroundDrawList()); }
static ImU32 col32(const float* c) { return ImGui::ColorConvertFloat4ToU32(ImVec4(c[0], c[1], c[2], c[3])); }

/// `layer`: 0 behind every window, 1 over every window, 2 the current window.
void gvui_draw_rect(int l, float x0, float y0, float x1, float y1, const float* rgba, float rounding, float thickness) {
    if (thickness <= 0.0f)
        layer(l)->AddRectFilled(ImVec2(x0, y0), ImVec2(x1, y1), col32(rgba), rounding);
    else
        layer(l)->AddRect(ImVec2(x0, y0), ImVec2(x1, y1), col32(rgba), rounding, thickness);
}
void gvui_draw_line(int l, float x0, float y0, float x1, float y1, const float* rgba, float thickness) {
    layer(l)->AddLine(ImVec2(x0, y0), ImVec2(x1, y1), col32(rgba), thickness > 0.0f ? thickness : 1.0f);
}
void gvui_draw_circle(int l, float x, float y, float r, const float* rgba, float thickness) {
    if (thickness <= 0.0f)
        layer(l)->AddCircleFilled(ImVec2(x, y), r, col32(rgba));
    else
        layer(l)->AddCircle(ImVec2(x, y), r, col32(rgba), 0, thickness);
}
void gvui_draw_text(int l, float x, float y, const float* rgba, const char* text, int len) {
    layer(l)->AddText(ImVec2(x, y), col32(rgba), text, text + (len > 0 ? len : 0));
}

} // extern "C"
