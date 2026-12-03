//! Platform-neutral input events and the pure mapping from sokol_app events.
//!
//! Everything here is plain data so the engine (and tests) can use it without a window:
//! - [`Key`]: every key sokol_app reports, with a **stable lowercase name** (`"a"`, `"space"`,
//!   `"left"`, `"f1"`, `"left_shift"`, `"kp_add"` ...). Names are what agents, scripts, recorded
//!   input and saves use; never persist the numeric code.
//! - [`MouseButton`]: `"left" | "right" | "middle"`.
//! - [`InputEvent`]: what [`crate::FrameHandler::event`] receives.
//! - [`RawEvent`] + [`map_event`]: the sokol → [`InputEvent`] mapping, testable natively.
//!
//! Coordinates: `pos` is in framebuffer pixels (high-DPI aware), origin top-left, +y down.
//! `norm` is `pos / framebuffer_size` (0..1 inside the window; may leave that range while a
//! button is held and the pointer is dragged outside).
use serde::{Deserialize, Deserializer, Serialize, Serializer};

macro_rules! keys {
    ($( $variant:ident = $code:literal => $name:literal ),* $(,)?) => {
        /// A keyboard key with a stable name (see the module docs).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Key { $( $variant ),* }

        impl Key {
            /// Every key, in sokol keycode order.
            pub const ALL: &'static [Key] = &[ $( Key::$variant ),* ];

            /// Stable lowercase name (`"space"`, `"a"`, `"left_shift"`).
            pub fn name(self) -> &'static str {
                match self { $( Key::$variant => $name ),* }
            }
            /// sokol_app keycode (GLFW-compatible numbering).
            pub fn sokol_code(self) -> u32 {
                match self { $( Key::$variant => $code ),* }
            }
            /// Key for a sokol_app keycode; `None` for `SAPP_KEYCODE_INVALID` / unknown codes.
            pub fn from_sokol(code: u32) -> Option<Key> {
                match code { $( $code => Some(Key::$variant), )* _ => None }
            }
        }
    };
}

keys! {
    Space = 32 => "space", Apostrophe = 39 => "apostrophe", Comma = 44 => "comma", Minus = 45 => "minus",
    Period = 46 => "period", Slash = 47 => "slash",
    Num0 = 48 => "0", Num1 = 49 => "1", Num2 = 50 => "2", Num3 = 51 => "3", Num4 = 52 => "4",
    Num5 = 53 => "5", Num6 = 54 => "6", Num7 = 55 => "7", Num8 = 56 => "8", Num9 = 57 => "9",
    Semicolon = 59 => "semicolon", Equal = 61 => "equal",
    A = 65 => "a", B = 66 => "b", C = 67 => "c", D = 68 => "d", E = 69 => "e", F = 70 => "f", G = 71 => "g",
    H = 72 => "h", I = 73 => "i", J = 74 => "j", K = 75 => "k", L = 76 => "l", M = 77 => "m", N = 78 => "n",
    O = 79 => "o", P = 80 => "p", Q = 81 => "q", R = 82 => "r", S = 83 => "s", T = 84 => "t", U = 85 => "u",
    V = 86 => "v", W = 87 => "w", X = 88 => "x", Y = 89 => "y", Z = 90 => "z",
    LeftBracket = 91 => "left_bracket", Backslash = 92 => "backslash", RightBracket = 93 => "right_bracket",
    GraveAccent = 96 => "grave_accent", World1 = 161 => "world_1", World2 = 162 => "world_2",
    Escape = 256 => "escape", Enter = 257 => "enter", Tab = 258 => "tab", Backspace = 259 => "backspace",
    Insert = 260 => "insert", Delete = 261 => "delete", Right = 262 => "right", Left = 263 => "left",
    Down = 264 => "down", Up = 265 => "up", PageUp = 266 => "page_up", PageDown = 267 => "page_down",
    Home = 268 => "home", End = 269 => "end", CapsLock = 280 => "caps_lock", ScrollLock = 281 => "scroll_lock",
    NumLock = 282 => "num_lock", PrintScreen = 283 => "print_screen", Pause = 284 => "pause",
    F1 = 290 => "f1", F2 = 291 => "f2", F3 = 292 => "f3", F4 = 293 => "f4", F5 = 294 => "f5", F6 = 295 => "f6",
    F7 = 296 => "f7", F8 = 297 => "f8", F9 = 298 => "f9", F10 = 299 => "f10", F11 = 300 => "f11",
    F12 = 301 => "f12", F13 = 302 => "f13", F14 = 303 => "f14", F15 = 304 => "f15", F16 = 305 => "f16",
    F17 = 306 => "f17", F18 = 307 => "f18", F19 = 308 => "f19", F20 = 309 => "f20", F21 = 310 => "f21",
    F22 = 311 => "f22", F23 = 312 => "f23", F24 = 313 => "f24", F25 = 314 => "f25",
    Kp0 = 320 => "kp_0", Kp1 = 321 => "kp_1", Kp2 = 322 => "kp_2", Kp3 = 323 => "kp_3", Kp4 = 324 => "kp_4",
    Kp5 = 325 => "kp_5", Kp6 = 326 => "kp_6", Kp7 = 327 => "kp_7", Kp8 = 328 => "kp_8", Kp9 = 329 => "kp_9",
    KpDecimal = 330 => "kp_decimal", KpDivide = 331 => "kp_divide", KpMultiply = 332 => "kp_multiply",
    KpSubtract = 333 => "kp_subtract", KpAdd = 334 => "kp_add", KpEnter = 335 => "kp_enter",
    KpEqual = 336 => "kp_equal",
    LeftShift = 340 => "left_shift", LeftControl = 341 => "left_control", LeftAlt = 342 => "left_alt",
    LeftSuper = 343 => "left_super", RightShift = 344 => "right_shift", RightControl = 345 => "right_control",
    RightAlt = 346 => "right_alt", RightSuper = 347 => "right_super", Menu = 348 => "menu",
}

/// Accepted alternative spellings (agents type these; the canonical name is what gets stored).
const KEY_ALIASES: &[(&str, Key)] = &[
    ("esc", Key::Escape),
    ("return", Key::Enter),
    ("arrow_left", Key::Left),
    ("arrow_right", Key::Right),
    ("arrow_up", Key::Up),
    ("arrow_down", Key::Down),
    ("arrowleft", Key::Left),
    ("arrowright", Key::Right),
    ("arrowup", Key::Up),
    ("arrowdown", Key::Down),
    ("shift", Key::LeftShift),
    ("ctrl", Key::LeftControl),
    ("control", Key::LeftControl),
    ("alt", Key::LeftAlt),
    ("option", Key::LeftAlt),
    ("super", Key::LeftSuper),
    ("cmd", Key::LeftSuper),
    ("command", Key::LeftSuper),
    ("meta", Key::LeftSuper),
    ("del", Key::Delete),
    ("pgup", Key::PageUp),
    ("pgdn", Key::PageDown),
    ("spacebar", Key::Space),
];

impl Key {
    /// Parse a key name: canonical names, common aliases (`esc`, `return`, `arrow_left`, `ctrl`,
    /// `cmd`...), web `KeyboardEvent.code` style (`KeyA`, `Digit1`, `ArrowLeft`) and single
    /// characters (`"A"` → `a`). Case-insensitive.
    pub fn from_name(s: &str) -> Option<Key> {
        if s == " " {
            return Some(Key::Space);
        }
        let lower = s.trim().to_ascii_lowercase();
        if let Some(k) = Key::ALL.iter().find(|k| k.name() == lower) {
            return Some(*k);
        }
        if let Some((_, k)) = KEY_ALIASES.iter().find(|(a, _)| *a == lower) {
            return Some(*k);
        }
        // KeyboardEvent.code style: KeyA, Digit1, Numpad1, ShiftLeft, ...
        let web = [("key", ""), ("digit", ""), ("numpad", "kp_")];
        for (prefix, repl) in web {
            if let Some(rest) = lower.strip_prefix(prefix)
                && !rest.is_empty()
                && let Some(k) = Key::ALL.iter().find(|k| k.name() == format!("{repl}{rest}"))
            {
                return Some(*k);
            }
        }
        for side in ["left", "right"] {
            if let Some(base) = lower.strip_suffix(side)
                && !base.is_empty()
            {
                let canon = format!("{side}_{}", if base == "meta" { "super" } else { base });
                if let Some(k) = Key::ALL.iter().find(|k| k.name() == canon) {
                    return Some(*k);
                }
            }
        }
        None
    }

    /// All canonical key names (for error messages / discovery).
    pub fn names() -> impl Iterator<Item = &'static str> {
        Key::ALL.iter().map(|k| k.name())
    }

    /// Up to 5 canonical names close to `s` ("did you mean").
    pub fn similar(s: &str) -> Vec<String> {
        let s = s.trim().to_ascii_lowercase();
        // One-character names ("a", "1") are substrings of almost everything; only offer them
        // for very short inputs.
        let long = s.chars().count() > 2;
        gv_core::registry::similar(&s, Key::names().filter(|n| !long || n.len() > 1))
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}
impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Key::from_name(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown key '{s}'; similar: {:?}", Key::similar(&s))))
    }
}

/// Mouse button with a stable name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}
impl MouseButton {
    pub const ALL: [MouseButton; 3] = [MouseButton::Left, MouseButton::Right, MouseButton::Middle];
    pub fn name(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
        }
    }
    pub fn from_name(s: &str) -> Option<MouseButton> {
        match s.trim().to_ascii_lowercase().as_str() {
            "left" | "lmb" | "mouse_left" | "0" => Some(MouseButton::Left),
            "right" | "rmb" | "mouse_right" | "2" => Some(MouseButton::Right),
            "middle" | "mmb" | "mouse_middle" | "1" => Some(MouseButton::Middle),
            _ => None,
        }
    }
    /// sokol_app `sapp_mousebutton` value → button (`None` for `SAPP_MOUSEBUTTON_INVALID`).
    pub fn from_sokol(code: u32) -> Option<MouseButton> {
        match code {
            0 => Some(MouseButton::Left),
            1 => Some(MouseButton::Right),
            2 => Some(MouseButton::Middle),
            _ => None,
        }
    }
}

/// Modifier keys held when the event happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// Cmd on macOS, Windows key elsewhere.
    #[serde(rename = "super")]
    pub super_key: bool,
}
impl Modifiers {
    pub fn from_sokol(bits: u32) -> Self {
        Modifiers { shift: bits & 1 != 0, ctrl: bits & 2 != 0, alt: bits & 4 != 0, super_key: bits & 8 != 0 }
    }
    pub fn any(self) -> bool {
        self.shift || self.ctrl || self.alt || self.super_key
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Began,
    Moved,
    Ended,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TouchPoint {
    /// Stable for the lifetime of the touch.
    pub id: u64,
    /// Framebuffer pixels, top-left origin.
    pub pos: [f32; 2],
    /// `pos / framebuffer size`.
    pub norm: [f32; 2],
    /// This touch changed in this event (began/moved/ended).
    pub changed: bool,
}

/// What the platform reports to the [`crate::FrameHandler`]. Serializable for logs/debugging.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    KeyDown {
        key: Key,
        repeat: bool,
        mods: Modifiers,
    },
    KeyUp {
        key: Key,
        mods: Modifiers,
    },
    /// Text input (unicode character, after keyboard layout / IME).
    Char {
        ch: char,
    },
    MouseDown {
        button: MouseButton,
        pos: [f32; 2],
        norm: [f32; 2],
        mods: Modifiers,
    },
    MouseUp {
        button: MouseButton,
        pos: [f32; 2],
        norm: [f32; 2],
        mods: Modifiers,
    },
    MouseMove {
        pos: [f32; 2],
        norm: [f32; 2],
        delta: [f32; 2],
    },
    /// Wheel / trackpad scroll; +y = scroll up (away from the user).
    MouseWheel {
        delta: [f32; 2],
        pos: [f32; 2],
        norm: [f32; 2],
    },
    MouseEnter,
    MouseLeave,
    Touch {
        phase: TouchPhase,
        touches: Vec<TouchPoint>,
    },
    /// Window or framebuffer size changed (also sent once before the first frame).
    Resized {
        window: [i32; 2],
        framebuffer: [i32; 2],
        dpi_scale: f32,
    },
    Focused,
    Unfocused,
    Iconified,
    Restored,
    Suspended,
    Resumed,
    /// Web: the page became hidden/visible (tab switch). Native: never sent.
    VisibilityChanged {
        visible: bool,
    },
    /// The user closed the window. Call [`crate::cancel_quit`] inside the handler to veto.
    QuitRequested,
    ClipboardPasted {
        text: String,
    },
    /// Native: absolute paths. Web: file names only (bytes via sokol's html5 fetch).
    FilesDropped {
        paths: Vec<String>,
    },
}

impl InputEvent {
    /// Short kind name (`"key_down"`, `"mouse_move"` ...), same as the serialized `type`.
    pub fn kind(&self) -> &'static str {
        match self {
            InputEvent::KeyDown { .. } => "key_down",
            InputEvent::KeyUp { .. } => "key_up",
            InputEvent::Char { .. } => "char",
            InputEvent::MouseDown { .. } => "mouse_down",
            InputEvent::MouseUp { .. } => "mouse_up",
            InputEvent::MouseMove { .. } => "mouse_move",
            InputEvent::MouseWheel { .. } => "mouse_wheel",
            InputEvent::MouseEnter => "mouse_enter",
            InputEvent::MouseLeave => "mouse_leave",
            InputEvent::Touch { .. } => "touch",
            InputEvent::Resized { .. } => "resized",
            InputEvent::Focused => "focused",
            InputEvent::Unfocused => "unfocused",
            InputEvent::Iconified => "iconified",
            InputEvent::Restored => "restored",
            InputEvent::Suspended => "suspended",
            InputEvent::Resumed => "resumed",
            InputEvent::VisibilityChanged { .. } => "visibility_changed",
            InputEvent::QuitRequested => "quit_requested",
            InputEvent::ClipboardPasted { .. } => "clipboard_pasted",
            InputEvent::FilesDropped { .. } => "files_dropped",
        }
    }
}

// ------------------------------------------------------------------------------------------ raw

/// sokol_app event type numbers (`sapp_event_type`), stable C ABI values.
pub mod kind {
    pub const KEY_DOWN: u32 = 1;
    pub const KEY_UP: u32 = 2;
    pub const CHAR: u32 = 3;
    pub const MOUSE_DOWN: u32 = 4;
    pub const MOUSE_UP: u32 = 5;
    pub const MOUSE_SCROLL: u32 = 6;
    pub const MOUSE_MOVE: u32 = 7;
    pub const MOUSE_ENTER: u32 = 8;
    pub const MOUSE_LEAVE: u32 = 9;
    pub const TOUCHES_BEGAN: u32 = 10;
    pub const TOUCHES_MOVED: u32 = 11;
    pub const TOUCHES_ENDED: u32 = 12;
    pub const TOUCHES_CANCELLED: u32 = 13;
    pub const RESIZED: u32 = 14;
    pub const ICONIFIED: u32 = 15;
    pub const RESTORED: u32 = 16;
    pub const FOCUSED: u32 = 17;
    pub const UNFOCUSED: u32 = 18;
    pub const SUSPENDED: u32 = 19;
    pub const RESUMED: u32 = 20;
    pub const QUIT_REQUESTED: u32 = 21;
    pub const CLIPBOARD_PASTED: u32 = 22;
    pub const FILES_DROPPED: u32 = 23;
}

/// One touch as reported by sokol (identifier is an opaque pointer-sized id).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RawTouch {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub changed: bool,
}

/// A sokol_app event copied field-by-field as raw integers (enum fields are read as `u32`, so
/// an unexpected value from C can never be undefined behaviour in Rust).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawEvent {
    pub kind: u32,
    pub key_code: u32,
    pub char_code: u32,
    pub key_repeat: bool,
    pub modifiers: u32,
    pub mouse_button: u32,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub mouse_dx: f32,
    pub mouse_dy: f32,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub touches: Vec<RawTouch>,
    pub window_width: i32,
    pub window_height: i32,
    pub framebuffer_width: i32,
    pub framebuffer_height: i32,
    /// Filled by the caller for `CLIPBOARD_PASTED` (sokol keeps the text in its own buffer).
    pub clipboard: String,
    /// Filled by the caller for `FILES_DROPPED`.
    pub dropped: Vec<String>,
}

impl RawEvent {
    /// Copy a sokol event without materializing its Rust enums.
    ///
    /// # Safety
    /// `ev` must point to a valid `sapp_event` (as passed to the sokol event callback).
    pub unsafe fn from_sokol(ev: *const sokol::app::Event) -> RawEvent {
        use std::ptr::addr_of;
        // SAFETY (whole block): caller guarantees `ev` is valid; enum-typed fields are read
        // through `*const u32` (they are `#[repr(u32)]`), so no invalid enum value is created.
        unsafe {
            let rd_u32 = |p: *const u32| p.read();
            let n = (*ev).num_touches.clamp(0, sokol::app::MAX_TOUCHPOINTS as i32) as usize;
            let mut touches = Vec::with_capacity(n);
            for i in 0..n {
                let t = addr_of!((*ev).touches[i]);
                touches.push(RawTouch {
                    id: (*t).identifier as u64,
                    x: (*t).pos_x,
                    y: (*t).pos_y,
                    changed: (addr_of!((*t).changed) as *const u8).read() != 0,
                });
            }
            RawEvent {
                kind: rd_u32(addr_of!((*ev)._type) as *const u32),
                key_code: rd_u32(addr_of!((*ev).key_code) as *const u32),
                char_code: (*ev).char_code,
                key_repeat: (addr_of!((*ev).key_repeat) as *const u8).read() != 0,
                modifiers: (*ev).modifiers,
                mouse_button: rd_u32(addr_of!((*ev).mouse_button) as *const u32),
                mouse_x: (*ev).mouse_x,
                mouse_y: (*ev).mouse_y,
                mouse_dx: (*ev).mouse_dx,
                mouse_dy: (*ev).mouse_dy,
                scroll_x: (*ev).scroll_x,
                scroll_y: (*ev).scroll_y,
                touches,
                window_width: (*ev).window_width,
                window_height: (*ev).window_height,
                framebuffer_width: (*ev).framebuffer_width,
                framebuffer_height: (*ev).framebuffer_height,
                clipboard: String::new(),
                dropped: Vec::new(),
            }
        }
    }

    fn norm(&self, x: f32, y: f32) -> [f32; 2] {
        let w = self.framebuffer_width.max(1) as f32;
        let h = self.framebuffer_height.max(1) as f32;
        [x / w, y / h]
    }
}

/// Map one raw sokol event to zero or one [`InputEvent`]. Unknown keys/buttons/kinds and
/// characters that are not valid unicode scalar values are dropped (never panics).
pub fn map_event(raw: &RawEvent, dpi_scale: f32) -> Option<InputEvent> {
    let pos = [raw.mouse_x, raw.mouse_y];
    let norm = raw.norm(raw.mouse_x, raw.mouse_y);
    let mods = Modifiers::from_sokol(raw.modifiers);
    let touches =
        || raw.touches.iter().map(|t| TouchPoint { id: t.id, pos: [t.x, t.y], norm: raw.norm(t.x, t.y), changed: t.changed }).collect();
    Some(match raw.kind {
        kind::KEY_DOWN => InputEvent::KeyDown { key: Key::from_sokol(raw.key_code)?, repeat: raw.key_repeat, mods },
        kind::KEY_UP => InputEvent::KeyUp { key: Key::from_sokol(raw.key_code)?, mods },
        kind::CHAR => {
            let ch = char::from_u32(raw.char_code)?;
            if ch.is_control() {
                return None;
            }
            InputEvent::Char { ch }
        }
        kind::MOUSE_DOWN => InputEvent::MouseDown { button: MouseButton::from_sokol(raw.mouse_button)?, pos, norm, mods },
        kind::MOUSE_UP => InputEvent::MouseUp { button: MouseButton::from_sokol(raw.mouse_button)?, pos, norm, mods },
        kind::MOUSE_SCROLL => InputEvent::MouseWheel { delta: [raw.scroll_x, raw.scroll_y], pos, norm },
        kind::MOUSE_MOVE => InputEvent::MouseMove { pos, norm, delta: [raw.mouse_dx, raw.mouse_dy] },
        kind::MOUSE_ENTER => InputEvent::MouseEnter,
        kind::MOUSE_LEAVE => InputEvent::MouseLeave,
        kind::TOUCHES_BEGAN => InputEvent::Touch { phase: TouchPhase::Began, touches: touches() },
        kind::TOUCHES_MOVED => InputEvent::Touch { phase: TouchPhase::Moved, touches: touches() },
        kind::TOUCHES_ENDED => InputEvent::Touch { phase: TouchPhase::Ended, touches: touches() },
        kind::TOUCHES_CANCELLED => InputEvent::Touch { phase: TouchPhase::Cancelled, touches: touches() },
        kind::RESIZED => InputEvent::Resized {
            window: [raw.window_width, raw.window_height],
            framebuffer: [raw.framebuffer_width, raw.framebuffer_height],
            dpi_scale,
        },
        kind::ICONIFIED => InputEvent::Iconified,
        kind::RESTORED => InputEvent::Restored,
        kind::FOCUSED => InputEvent::Focused,
        kind::UNFOCUSED => InputEvent::Unfocused,
        kind::SUSPENDED => InputEvent::Suspended,
        kind::RESUMED => InputEvent::Resumed,
        kind::QUIT_REQUESTED => InputEvent::QuitRequested,
        kind::CLIPBOARD_PASTED => InputEvent::ClipboardPasted { text: raw.clipboard.clone() },
        kind::FILES_DROPPED => InputEvent::FilesDropped { paths: raw.dropped.clone() },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(kind: u32) -> RawEvent {
        RawEvent { kind, framebuffer_width: 200, framebuffer_height: 100, window_width: 100, window_height: 50, ..Default::default() }
    }

    #[test]
    fn key_names_roundtrip_and_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for k in Key::ALL {
            assert!(seen.insert(k.name()), "duplicate name {}", k.name());
            assert_eq!(Key::from_name(k.name()), Some(*k));
            assert_eq!(Key::from_sokol(k.sokol_code()), Some(*k));
            assert_eq!(k.name(), k.name().to_ascii_lowercase());
        }
        assert_eq!(Key::ALL.len(), 120);
    }

    #[test]
    fn key_name_aliases() {
        assert_eq!(Key::from_name("Esc"), Some(Key::Escape));
        assert_eq!(Key::from_name("ArrowLeft"), Some(Key::Left));
        assert_eq!(Key::from_name("KeyW"), Some(Key::W));
        assert_eq!(Key::from_name("Digit3"), Some(Key::Num3));
        assert_eq!(Key::from_name("Numpad7"), Some(Key::Kp7));
        assert_eq!(Key::from_name("ShiftLeft"), Some(Key::LeftShift));
        assert_eq!(Key::from_name("MetaRight"), Some(Key::RightSuper));
        assert_eq!(Key::from_name("A"), Some(Key::A));
        assert_eq!(Key::from_name("space"), Some(Key::Space));
        assert_eq!(Key::from_name("nope"), None);
        assert!(Key::similar("spcae").contains(&"space".to_string()), "{:?}", Key::similar("spcae"));
        assert_eq!(Key::from_sokol(0), None);
        assert_eq!(Key::from_sokol(9999), None);
    }

    #[test]
    fn key_serde_uses_names() {
        assert_eq!(serde_json::to_string(&Key::LeftShift).unwrap(), "\"left_shift\"");
        let k: Key = serde_json::from_str("\"ArrowUp\"").unwrap();
        assert_eq!(k, Key::Up);
        assert!(serde_json::from_str::<Key>("\"warp\"").is_err());
    }

    #[test]
    fn maps_keys_mouse_and_wheel() {
        let mut r = raw(kind::KEY_DOWN);
        r.key_code = 65;
        r.modifiers = 1 | 8;
        r.key_repeat = true;
        assert_eq!(
            map_event(&r, 2.0),
            Some(InputEvent::KeyDown { key: Key::A, repeat: true, mods: Modifiers { shift: true, super_key: true, ..Default::default() } })
        );
        r.key_code = 0;
        assert_eq!(map_event(&r, 2.0), None, "invalid keycode dropped");

        let mut m = raw(kind::MOUSE_DOWN);
        m.mouse_button = 1;
        m.mouse_x = 50.0;
        m.mouse_y = 25.0;
        assert_eq!(
            map_event(&m, 2.0),
            Some(InputEvent::MouseDown { button: MouseButton::Right, pos: [50.0, 25.0], norm: [0.25, 0.25], mods: Modifiers::default() })
        );
        m.mouse_button = 256;
        assert_eq!(map_event(&m, 2.0), None, "SAPP_MOUSEBUTTON_INVALID dropped");

        let mut w = raw(kind::MOUSE_SCROLL);
        w.scroll_y = -3.0;
        w.mouse_x = 200.0;
        assert!(matches!(map_event(&w, 1.0), Some(InputEvent::MouseWheel { delta: [0.0, -3.0], norm: [1.0, 0.0], .. })));

        let mut mv = raw(kind::MOUSE_MOVE);
        mv.mouse_dx = 4.0;
        assert!(matches!(map_event(&mv, 1.0), Some(InputEvent::MouseMove { delta: [4.0, 0.0], .. })));
    }

    #[test]
    fn maps_chars_touch_resize_and_lifecycle() {
        let mut c = raw(kind::CHAR);
        c.char_code = 'ж' as u32;
        assert_eq!(map_event(&c, 1.0), Some(InputEvent::Char { ch: 'ж' }));
        c.char_code = 0xD800; // lone surrogate: not a char
        assert_eq!(map_event(&c, 1.0), None);
        c.char_code = 8; // backspace control char: not text
        assert_eq!(map_event(&c, 1.0), None);

        let mut t = raw(kind::TOUCHES_BEGAN);
        t.touches = vec![RawTouch { id: 7, x: 100.0, y: 50.0, changed: true }];
        assert_eq!(
            map_event(&t, 1.0),
            Some(InputEvent::Touch {
                phase: TouchPhase::Began,
                touches: vec![TouchPoint { id: 7, pos: [100.0, 50.0], norm: [0.5, 0.5], changed: true }]
            })
        );

        assert_eq!(
            map_event(&raw(kind::RESIZED), 2.0),
            Some(InputEvent::Resized { window: [100, 50], framebuffer: [200, 100], dpi_scale: 2.0 })
        );
        assert_eq!(map_event(&raw(kind::UNFOCUSED), 1.0), Some(InputEvent::Unfocused));
        assert_eq!(map_event(&raw(kind::QUIT_REQUESTED), 1.0), Some(InputEvent::QuitRequested));
        assert_eq!(map_event(&raw(0), 1.0), None);
        assert_eq!(map_event(&raw(999), 1.0), None);

        let mut p = raw(kind::CLIPBOARD_PASTED);
        p.clipboard = "hi".into();
        assert_eq!(map_event(&p, 1.0), Some(InputEvent::ClipboardPasted { text: "hi".into() }));
    }

    #[test]
    fn zero_sized_framebuffer_never_divides_by_zero() {
        let mut m = RawEvent { kind: kind::MOUSE_MOVE, mouse_x: 3.0, ..Default::default() };
        m.framebuffer_width = 0;
        let Some(InputEvent::MouseMove { norm, .. }) = map_event(&m, 1.0) else { panic!() };
        assert!(norm[0].is_finite() && norm[1].is_finite());
    }

    #[test]
    fn events_serialize_with_type_tag() {
        let e = InputEvent::KeyUp { key: Key::Space, mods: Modifiers::default() };
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(j["type"], "key_up");
        assert_eq!(j["key"], "space");
        assert_eq!(e.kind(), "key_up");
    }
}
