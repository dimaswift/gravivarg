//! Deterministic input.
//!
//! Platform events and `input.*` API calls go into a pending runtime buffer ([`InputQueue`]).
//! At the start of every tick (`PreTick`, order -1000) the `input.apply` system folds them, in
//! arrival order, into the serialized [`InputState`] resource (`input.State`). Simulation code
//! reads only `input.State`, so input is part of snapshots and state hashes, and a recording of
//! the per-tick states replays bit-exactly.
//!
//! - Keys use the stable names of [`gv_platform::Key`] (`"a"`, `"space"`, `"left_shift"`);
//!   mouse buttons are `"left" | "right" | "middle"` (as keys: `"mouse_left"`...).
//! - A press and release before the same tick is kept as a tap: the key appears in `pressed`
//!   and `released` but not in `keys`.
//! - Mouse world position = the point of the z = 0 plane under the cursor, recomputed every
//!   tick from simulation state only: the active `render.Camera` (projection, follow, zoom; see
//!   [`crate::view`]), the normalized screen position and the viewport size, which is folded
//!   into `input.State` at the same tick boundary. Without an active camera: a fixed
//!   orthographic view, 10 m tall, centred on the origin ([`OrthoView`]). [`set_view_map`]
//!   installs a custom mapping.
use crate::view;
use gv_core::{ApiError, App, Deserialize, JsonSchema, Plugin, Resource, Serialize, Stage, World, json, spec};
use gv_platform::{InputEvent, Key, MouseButton, TouchPhase};
use serde_json::Value;
use std::collections::BTreeMap;

/// Pending events kept at most (a paused sim with a moving mouse coalesces moves anyway).
const MAX_PENDING: usize = 4096;
/// Text characters per tick at most.
const MAX_TEXT: usize = 256;
/// Recorded ticks at most (≈ 9 min at 60 Hz).
const MAX_RECORDING_TICKS: u64 = 32_768;

/// Mouse part of [`InputState`].
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct MouseState {
    /// World position (m) under the cursor.
    pub pos: [f32; 2],
    /// Normalized window position: 0..1, origin top-left.
    pub screen: [f32; 2],
    /// Buttons held, sorted: "left" | "middle" | "right".
    pub buttons: Vec<String>,
    /// Buttons that went down this tick.
    pub pressed: Vec<String>,
    /// Buttons that went up this tick.
    pub released: Vec<String>,
    /// Wheel movement this tick [x, y] (notches; +y = away from the user).
    pub wheel: [f32; 2],
    /// Cursor inside the window.
    pub inside: bool,
}

/// One active touch.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TouchState {
    /// Stable for the lifetime of the touch.
    pub id: u64,
    /// World position (m).
    pub pos: [f32; 2],
    /// Normalized window position (0..1, origin top-left).
    pub screen: [f32; 2],
}

/// Input as the simulation sees it this tick. Written only by the `input.apply` system.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct InputState {
    /// Keys held, sorted by name ("a", "left_shift", "space").
    pub keys: Vec<String>,
    /// Keys that went down this tick (sorted).
    pub pressed: Vec<String>,
    /// Keys that went up this tick (sorted).
    pub released: Vec<String>,
    pub mouse: MouseState,
    /// Text typed since the previous tick.
    pub text: String,
    /// Active touches (by id).
    pub touches: Vec<TouchState>,
    /// Timed holds from `input.press {ticks}`: key → tick at which it is released.
    pub hold: BTreeMap<String, u64>,
    /// Viewport size in pixels [width, height] (window framebuffer, offscreen or
    /// --width/--height size) when this tick's world positions were computed; its aspect ratio
    /// is part of the screen → world mapping.
    #[serde(default)]
    pub viewport: [f32; 2],
}

impl Resource for InputState {
    const NAME: &'static str = "input.State";
}

impl InputState {
    /// Is `key` held this tick?
    pub fn held(&self, key: &str) -> bool {
        self.keys.binary_search_by(|k| k.as_str().cmp(key)).is_ok()
    }
    /// Did `key` go down this tick?
    pub fn just_pressed(&self, key: &str) -> bool {
        self.pressed.iter().any(|k| k == key)
    }
    /// -1 / 0 / +1 from a pair of keys (e.g. `axis("left", "right")`).
    pub fn axis(&self, neg: &str, pos: &str) -> f32 {
        (self.held(pos) as i32 - self.held(neg) as i32) as f32
    }
}

/// One queued input change.
#[derive(Clone, Debug, PartialEq)]
pub enum PendingInput {
    KeyDown(String),
    KeyUp(String),
    /// Key down now, released automatically after `ticks` ticks.
    HoldFor(String, u64),
    MouseDown(MouseButton),
    MouseUp(MouseButton),
    /// Normalized screen position.
    MouseMove([f32; 2]),
    Wheel([f32; 2]),
    Inside(bool),
    Text(String),
    /// Touch changes: (id, normalized position, ended).
    Touches(Vec<(u64, [f32; 2], bool)>),
    /// Release every key, button and touch (focus lost, `input.release {all}`).
    ReleaseAll,
}

/// Runtime queue of input waiting for the next tick.
#[derive(Default)]
pub struct InputQueue {
    pub events: Vec<PendingInput>,
    pub dropped: u64,
}

impl InputQueue {
    pub fn push(&mut self, ev: PendingInput) {
        if let (PendingInput::MouseMove(_), Some(PendingInput::MouseMove(last))) = (&ev, self.events.last_mut()) {
            if let PendingInput::MouseMove(p) = ev {
                *last = p;
            }
            return;
        }
        if self.events.len() >= MAX_PENDING {
            self.dropped += 1;
            return;
        }
        self.events.push(ev);
    }
}

/// Screen ↔ world mapping for the mouse. `to_world` runs inside `input.apply` and its result
/// is simulation state: it must be a deterministic function of `world` (no interpolated or
/// frame-time values, `libm` for transcendental functions) and its arguments.
pub trait ViewMap {
    /// Normalized screen position (0..1, top-left origin) → world (m).
    fn to_world(&self, world: &World, screen: [f32; 2], viewport: [f32; 2]) -> [f32; 2];
    /// World (m) → normalized screen position; None if the point cannot be seen (behind a
    /// perspective camera).
    fn to_screen(&self, world: &World, pos: [f32; 2], viewport: [f32; 2]) -> Option<[f32; 2]>;
}

/// Width / height of a viewport in pixels.
fn aspect(vp: [f32; 2]) -> f32 {
    vp[0].max(1.0) / vp[1].max(1.0)
}

/// Orthographic view: `height` metres tall, centred on `center`, aspect from the viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrthoView {
    pub center: [f32; 2],
    pub height: f32,
}

impl Default for OrthoView {
    fn default() -> Self {
        OrthoView { center: [0.0, 0.0], height: 10.0 }
    }
}

impl ViewMap for OrthoView {
    fn to_world(&self, _: &World, s: [f32; 2], vp: [f32; 2]) -> [f32; 2] {
        let aspect = aspect(vp);
        [self.center[0] + (s[0] - 0.5) * self.height * aspect, self.center[1] + (0.5 - s[1]) * self.height]
    }
    fn to_screen(&self, _: &World, p: [f32; 2], vp: [f32; 2]) -> Option<[f32; 2]> {
        let aspect = aspect(vp);
        let h = self.height.max(1e-6);
        Some([(p[0] - self.center[0]) / (h * aspect) + 0.5, 0.5 - (p[1] - self.center[1]) / h])
    }
}

/// The default mapping: through the active `render.Camera` exactly as it is rendered
/// (perspective or ortho, `follow`, `zoom`, viewport aspect) onto the z = 0 plane; `fallback`
/// when no camera is active. The renderer's automatic framing (no camera) depends on which
/// meshes have loaded, so it is never used for input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraView {
    pub fallback: OrthoView,
}

impl ViewMap for CameraView {
    fn to_world(&self, world: &World, s: [f32; 2], vp: [f32; 2]) -> [f32; 2] {
        match view::active_camera_view(world) {
            Some((_, v)) => v.screen_to_plane(s, aspect(vp)),
            None => self.fallback.to_world(world, s, vp),
        }
    }
    fn to_screen(&self, world: &World, p: [f32; 2], vp: [f32; 2]) -> Option<[f32; 2]> {
        match view::active_camera_view(world) {
            Some((_, v)) => v.plane_to_screen(p, aspect(vp)),
            None => self.fallback.to_screen(world, p, vp),
        }
    }
}

/// Runtime: the view mapping and the current viewport size (pixels). `input.apply` copies the
/// viewport into `input.State.viewport` at each tick and maps positions with it.
pub struct InputView {
    pub map: Box<dyn ViewMap>,
    pub viewport: [f32; 2],
}

impl Default for InputView {
    fn default() -> Self {
        InputView { map: Box::new(CameraView::default()), viewport: [1280.0, 720.0] }
    }
}

/// A recorded input sequence: the `input.State` of every tick where it changed.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    /// Tick at which recording started (informational; replay is relative).
    pub start_tick: u64,
    /// Ticks covered.
    pub ticks: u64,
    /// (tick offset, state) for every tick whose state differs from the previous one.
    pub frames: Vec<(u64, InputState)>,
}

#[derive(Default)]
struct Recorder {
    recording: Option<(String, Recording, Option<InputState>)>,
    replay: Option<(String, Recording, u64, usize)>,
    saved: BTreeMap<String, Recording>,
}

/// Install a custom screen ↔ world mapping (the default is [`CameraView`]).
pub fn set_view_map(app: &mut App, map: Box<dyn ViewMap>) {
    app.world.runtime_or_default::<InputView>().map = map;
}

/// Set the viewport size in pixels (window framebuffer or offscreen size).
pub fn set_viewport(app: &mut App, width: f32, height: f32) {
    app.world.runtime_or_default::<InputView>().viewport = [width.max(1.0), height.max(1.0)];
}

/// Queue one input change for the next tick.
pub fn queue(app: &mut App, ev: PendingInput) {
    app.world.runtime_or_default::<InputQueue>().push(ev);
}

/// Feed a platform event (windowed mode). Window-level events update the viewport directly.
pub fn queue_platform_event(app: &mut App, ev: &InputEvent) {
    let mut q = Vec::new();
    match ev {
        InputEvent::KeyDown { key, repeat: false, .. } => q.push(PendingInput::KeyDown(key.name().to_string())),
        InputEvent::KeyUp { key, .. } => q.push(PendingInput::KeyUp(key.name().to_string())),
        InputEvent::Char { ch } => q.push(PendingInput::Text(ch.to_string())),
        InputEvent::MouseDown { button, norm, .. } => {
            q.push(PendingInput::MouseMove(*norm));
            q.push(PendingInput::MouseDown(*button));
        }
        InputEvent::MouseUp { button, norm, .. } => {
            q.push(PendingInput::MouseMove(*norm));
            q.push(PendingInput::MouseUp(*button));
        }
        InputEvent::MouseMove { norm, .. } => q.push(PendingInput::MouseMove(*norm)),
        InputEvent::MouseWheel { delta, .. } => q.push(PendingInput::Wheel(*delta)),
        InputEvent::MouseEnter => q.push(PendingInput::Inside(true)),
        InputEvent::MouseLeave => q.push(PendingInput::Inside(false)),
        InputEvent::Touch { phase, touches } => {
            let ended = matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled);
            q.push(PendingInput::Touches(touches.iter().filter(|t| t.changed).map(|t| (t.id, t.norm, ended)).collect()));
        }
        InputEvent::Resized { framebuffer, .. } => set_viewport(app, framebuffer[0] as f32, framebuffer[1] as f32),
        InputEvent::Unfocused | InputEvent::Iconified | InputEvent::Suspended => q.push(PendingInput::ReleaseAll),
        _ => {}
    }
    for e in q {
        queue(app, e);
    }
}

fn insert_sorted(v: &mut Vec<String>, k: &str) -> bool {
    match v.binary_search_by(|x| x.as_str().cmp(k)) {
        Ok(_) => false,
        Err(i) => {
            v.insert(i, k.to_string());
            true
        }
    }
}
fn remove_sorted(v: &mut Vec<String>, k: &str) -> bool {
    match v.binary_search_by(|x| x.as_str().cmp(k)) {
        Ok(i) => {
            v.remove(i);
            true
        }
        Err(_) => false,
    }
}

fn button_of_key(k: &str) -> Option<MouseButton> {
    k.strip_prefix("mouse_").and_then(MouseButton::from_name)
}

fn press(st: &mut InputState, k: &str) {
    if let Some(b) = button_of_key(k) {
        if insert_sorted(&mut st.mouse.buttons, b.name()) {
            insert_sorted(&mut st.mouse.pressed, b.name());
        }
    } else if insert_sorted(&mut st.keys, k) {
        insert_sorted(&mut st.pressed, k);
    }
}

/// Fold `events` into `st` for tick `tick`.
pub fn apply_events(st: &mut InputState, events: Vec<PendingInput>, tick: u64) {
    st.pressed.clear();
    st.released.clear();
    st.mouse.pressed.clear();
    st.mouse.released.clear();
    st.mouse.wheel = [0.0, 0.0];
    st.text.clear();
    // timed holds that expire now
    let expired: Vec<String> = st.hold.iter().filter(|&(_, &t)| t <= tick).map(|(k, _)| k.clone()).collect();
    let mut events_all: Vec<PendingInput> = expired.into_iter().map(PendingInput::KeyUp).collect();
    events_all.extend(events);
    for ev in events_all {
        match ev {
            PendingInput::KeyDown(k) => {
                st.hold.remove(&k);
                press(st, &k);
            }
            PendingInput::HoldFor(k, ticks) => {
                press(st, &k);
                st.hold.insert(k, tick + ticks.max(1));
            }
            PendingInput::KeyUp(k) => {
                st.hold.remove(&k);
                if let Some(b) = button_of_key(&k) {
                    if remove_sorted(&mut st.mouse.buttons, b.name()) {
                        insert_sorted(&mut st.mouse.released, b.name());
                    }
                } else if remove_sorted(&mut st.keys, &k) {
                    insert_sorted(&mut st.released, &k);
                }
            }
            PendingInput::MouseDown(b) => {
                if insert_sorted(&mut st.mouse.buttons, b.name()) {
                    insert_sorted(&mut st.mouse.pressed, b.name());
                }
            }
            PendingInput::MouseUp(b) => {
                if remove_sorted(&mut st.mouse.buttons, b.name()) {
                    insert_sorted(&mut st.mouse.released, b.name());
                }
            }
            PendingInput::MouseMove(p) => {
                st.mouse.screen = [p[0].clamp(-1.0, 2.0), p[1].clamp(-1.0, 2.0)];
                st.mouse.inside = true;
            }
            PendingInput::Wheel(d) => {
                st.mouse.wheel[0] += d[0];
                st.mouse.wheel[1] += d[1];
            }
            PendingInput::Inside(b) => st.mouse.inside = b,
            PendingInput::Text(t) => {
                for c in t.chars() {
                    if st.text.chars().count() < MAX_TEXT {
                        st.text.push(c);
                    }
                }
            }
            PendingInput::Touches(list) => {
                for (id, p, ended) in list {
                    match st.touches.iter().position(|t| t.id == id) {
                        Some(i) if ended => {
                            st.touches.remove(i);
                        }
                        Some(i) => st.touches[i].screen = p,
                        None if !ended => st.touches.push(TouchState { id, pos: [0.0, 0.0], screen: p }),
                        None => {}
                    }
                }
                st.touches.sort_by_key(|t| t.id);
            }
            PendingInput::ReleaseAll => {
                for k in std::mem::take(&mut st.keys) {
                    insert_sorted(&mut st.released, &k);
                }
                for b in std::mem::take(&mut st.mouse.buttons) {
                    insert_sorted(&mut st.mouse.released, &b);
                }
                st.touches.clear();
                st.hold.clear();
            }
        }
    }
}

/// PreTick -1000: pending input (or the replay) → `input.State`; feed the recorder.
fn apply_system(app: &mut App) {
    let tick = app.world.tick;
    let events = std::mem::take(&mut app.world.runtime_or_default::<InputQueue>().events);
    let mut rec = app.world.take_runtime::<Recorder>().unwrap_or_default();
    let mut st = app.world.resource::<InputState>().clone();
    let replaying = if let Some((_, r, start, next)) = rec.replay.as_mut() {
        let off = tick.saturating_sub(*start);
        if off >= r.ticks {
            let (name, ..) = rec.replay.take().expect("some");
            log::info!(target: "input", "replay '{name}' finished at tick {tick}");
            false
        } else {
            while *next < r.frames.len() && r.frames[*next].0 <= off {
                if r.frames[*next].0 == off {
                    st = r.frames[*next].1.clone();
                }
                *next += 1;
            }
            if off > 0 && !r.frames.iter().any(|f| f.0 == off) {
                // unchanged tick in the recording: edges of the previous tick are over
                st.pressed.clear();
                st.released.clear();
                st.mouse.pressed.clear();
                st.mouse.released.clear();
                st.mouse.wheel = [0.0, 0.0];
                st.text.clear();
            }
            true
        }
    } else {
        false
    };
    // the replay's last tick is applied now: live input resumes with the next tick
    if replaying
        && let Some((name, r, start, _)) = &rec.replay
        && tick + 1 - *start >= r.ticks
    {
        log::info!(target: "input", "replay '{name}' finished at tick {}", tick + 1);
        rec.replay = None;
    }
    if !replaying {
        apply_events(&mut st, events, tick);
        // world positions from the view mapping (the camera may have moved): simulation state
        // only — camera components and transforms as the previous tick left them
        if let Some(view) = app.world.runtime::<InputView>() {
            st.viewport = view.viewport;
            st.mouse.pos = view.map.to_world(&app.world, st.mouse.screen, st.viewport);
            for t in st.touches.iter_mut() {
                t.pos = view.map.to_world(&app.world, t.screen, st.viewport);
            }
        }
    }
    if let Some((_, r, last)) = rec.recording.as_mut() {
        let off = tick.saturating_sub(r.start_tick);
        if off < MAX_RECORDING_TICKS {
            if last.as_ref() != Some(&st) {
                r.frames.push((off, st.clone()));
                *last = Some(st.clone());
            }
            r.ticks = off + 1;
        }
    }
    *app.world.resource_mut::<InputState>() = st;
    app.world.insert_runtime(rec);
}

// ------------------------------------------------------------------------------------------ API

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PressParams {
    /// Key name ("space", "a", "left", "left_shift"; web codes like "KeyA" work too) or mouse
    /// button "mouse_left" | "mouse_right" | "mouse_middle".
    pub key: String,
    /// Hold for this many ticks, then release automatically (1..100000). Omit to hold until
    /// input.release.
    #[serde(default)]
    pub ticks: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseParams {
    /// Key or mouse button to release (see input.press).
    #[serde(default)]
    pub key: Option<String>,
    /// Release every key, button and touch.
    #[serde(default)]
    pub all: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetMouseParams {
    /// Normalized window position [x, y] (0..1, origin top-left).
    #[serde(default)]
    pub screen: Option<[f32; 2]>,
    /// World position [x, y] in metres on the z = 0 plane. Converted now to the screen
    /// position where the active camera shows it; the cursor then stays at that screen spot.
    /// Errors if the point is behind the camera or far outside the view.
    #[serde(default)]
    pub world: Option<[f32; 2]>,
    /// Buttons to hold from now on ("left" | "right" | "middle"); others are released.
    #[serde(default)]
    pub buttons: Option<Vec<String>>,
    /// Wheel movement [x, y] for the next tick.
    #[serde(default)]
    pub wheel: Option<[f32; 2]>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordParams {
    /// "start" or "stop".
    pub action: String,
    /// Recording name (default "last").
    #[serde(default)]
    pub name: Option<String>,
    /// stop: include the recording in the reply (to save it or replay it elsewhere).
    #[serde(default)]
    pub include: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplayParams {
    /// Saved recording name (default "last").
    #[serde(default)]
    pub name: Option<String>,
    /// A recording object (from input.record {action:"stop", include:true}) instead of a name.
    #[serde(default)]
    pub recording: Option<Recording>,
    /// Stop the replay in progress.
    #[serde(default)]
    pub stop: bool,
}

fn key_name(s: &str) -> Result<String, ApiError> {
    if let Some(b) = s.trim().strip_prefix("mouse_").and_then(MouseButton::from_name) {
        return Ok(format!("mouse_{}", b.name()));
    }
    Key::from_name(s).map(|k| k.name().to_string()).ok_or_else(|| {
        ApiError::invalid(format!("unknown key '{s}'"))
            .with("similar", json!(Key::similar(s)))
            .hint("key names: a..z, 0..9, space, enter, escape, left/right/up/down, left_shift, f1..f12, kp_0..; mouse_left|mouse_right|mouse_middle")
    })
}

fn not_while_replaying(app: &App) -> Result<(), ApiError> {
    if app.world.runtime::<Recorder>().is_some_and(|r| r.replay.is_some()) {
        return Err(ApiError::bad_state("an input replay is running; live input is ignored").hint("input.replay {\"stop\": true} first"));
    }
    Ok(())
}

fn register_api(app: &mut App) {
    app.api.add(
        "input.state",
        spec("input", "Current input.State (keys, mouse, touches) plus recording/replay status"),
        |app, _: NoParams| {
            let st = app.world.resource::<InputState>().clone();
            let rec = app.world.runtime::<Recorder>();
            let pending = app.world.runtime::<InputQueue>().map_or(0, |q| q.events.len());
            let camera = view::active_camera_view(&app.world).map(|(e, _)| e);
            Ok(json!({
                "state": st,
                "pending": pending,
                "camera": camera,
                "recording": rec.as_ref().and_then(|r| r.recording.as_ref().map(|(n, r, _)| json!({"name": n, "ticks": r.ticks}))),
                "replaying": rec.as_ref().and_then(|r| r.replay.as_ref().map(|(n, r, start, _)| json!({"name": n, "start_tick": start, "ticks": r.ticks}))),
                "saved": rec.as_ref().map(|r| r.saved.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
            }))
        },
    );
    app.api.add(
        "input.press",
        spec("input", "Press a key or mouse button at the next tick (optionally for N ticks)")
            .mutates()
            .example(json!({"key": "space", "ticks": 10})),
        |app, p: PressParams| {
            not_while_replaying(app)?;
            let k = key_name(&p.key)?;
            let tick = app.world.tick;
            match p.ticks {
                Some(t) if !(1..=100_000).contains(&t) => {
                    Err(ApiError::invalid(format!("ticks = {t} is out of range 1..100000")).hint("omit ticks to hold until input.release"))
                }
                Some(t) => {
                    queue(app, PendingInput::HoldFor(k.clone(), t));
                    Ok(json!({"key": k, "from_tick": tick, "release_tick": tick + t}))
                }
                None => {
                    queue(app, PendingInput::KeyDown(k.clone()));
                    Ok(json!({"key": k, "from_tick": tick}))
                }
            }
        },
    );
    app.api.add(
        "input.release",
        spec("input", "Release a key / mouse button (or all) at the next tick").mutates().example(json!({"key": "space"})),
        |app, p: ReleaseParams| {
            not_while_replaying(app)?;
            match (p.key, p.all) {
                (Some(_), true) | (None, false) => {
                    Err(ApiError::invalid("give either key or all:true").hint("e.g. {\"key\": \"space\"} or {\"all\": true}"))
                }
                (None, true) => {
                    queue(app, PendingInput::ReleaseAll);
                    Ok(json!({"released": "all"}))
                }
                (Some(k), false) => {
                    let k = key_name(&k)?;
                    queue(app, PendingInput::KeyUp(k.clone()));
                    Ok(json!({"released": k}))
                }
            }
        },
    );
    app.api.add(
        "input.set_mouse",
        spec("input", "Move the mouse (screen 0..1 or world metres), set held buttons, scroll")
            .mutates()
            .example(json!({"world": [1.5, 2.0], "buttons": ["left"]})),
        |app, p: SetMouseParams| {
            not_while_replaying(app)?;
            if p.screen.is_none() && p.world.is_none() && p.buttons.is_none() && p.wheel.is_none() {
                return Err(ApiError::invalid("nothing to set").hint("pass screen, world, buttons and/or wheel"));
            }
            if p.screen.is_some() && p.world.is_some() {
                return Err(ApiError::invalid("give screen or world, not both").hint("screen is normalized 0..1; world is metres"));
            }
            let finite = |v: [f32; 2]| v.iter().all(|x| x.is_finite());
            let mut screen = p.screen;
            if let Some(s) = screen
                && (!finite(s) || s.iter().any(|x| !(-1.0..=2.0).contains(x)))
            {
                return Err(ApiError::invalid(format!("screen {s:?} must be finite, within -1..2")).hint("0..1 is inside the window"));
            }
            if let Some(w) = p.world {
                if !finite(w) {
                    return Err(ApiError::invalid("world position must be finite").hint("metres, e.g. [1.5, 2.0]"));
                }
                let view = app
                    .world
                    .runtime::<InputView>()
                    .ok_or_else(|| ApiError::internal("InputView missing").hint("add gv_engine::InputPlugin"))?;
                let s = view.map.to_screen(&app.world, w, view.viewport).ok_or_else(|| {
                    ApiError::invalid(format!("world point {w:?} is behind the active camera"))
                        .hint("pick a point in front of the camera (input.state shows the camera; render.camera its pose)")
                })?;
                if s.iter().any(|x| !(-1.0..=2.0).contains(x)) {
                    return Err(ApiError::invalid(format!("world point {w:?} is far outside the view (screen {s:?})"))
                        .hint("screen positions must stay within -1..2; move the camera or pick a closer point"));
                }
                screen = Some(s);
            }
            let mut buttons = Vec::new();
            if let Some(bs) = &p.buttons {
                for b in bs {
                    let mb = MouseButton::from_name(b)
                        .ok_or_else(|| ApiError::invalid(format!("unknown mouse button '{b}'")).hint("buttons: left, right, middle"))?;
                    buttons.push(mb);
                }
            }
            if let Some(w) = p.wheel
                && !finite(w)
            {
                return Err(ApiError::invalid("wheel must be finite").hint("notches, e.g. [0, 1]"));
            }
            if let Some(s) = screen {
                queue(app, PendingInput::MouseMove(s));
            }
            if p.buttons.is_some() {
                let held: Vec<String> = app.world.resource::<InputState>().mouse.buttons.clone();
                for b in MouseButton::ALL {
                    let want = buttons.contains(&b);
                    let has = held.iter().any(|h| h == b.name());
                    if want && !has {
                        queue(app, PendingInput::MouseDown(b));
                    } else if !want && has {
                        queue(app, PendingInput::MouseUp(b));
                    }
                }
            }
            if let Some(w) = p.wheel {
                queue(app, PendingInput::Wheel(w));
            }
            Ok(json!({"screen": screen, "buttons": buttons.iter().map(|b| b.name()).collect::<Vec<_>>()}))
        },
    );
    app.api.add(
        "input.record",
        spec("input", "Start/stop recording per-tick input states (replay with input.replay)")
            .example(json!({"action": "start", "name": "jump"})),
        |app, p: RecordParams| {
            let name = p.name.unwrap_or_else(|| "last".into());
            let tick = app.world.tick;
            let mut rec = app.world.runtime_or_default::<Recorder>();
            match p.action.as_str() {
                "start" => {
                    if let Some((n, ..)) = &rec.recording {
                        return Err(
                            ApiError::bad_state(format!("already recording '{n}'")).hint("input.record {\"action\": \"stop\"} first")
                        );
                    }
                    rec.recording = Some((name.clone(), Recording { start_tick: tick, ticks: 0, frames: Vec::new() }, None));
                    Ok(json!({"recording": name, "start_tick": tick}))
                }
                "stop" => {
                    let Some((n, r, _)) = rec.recording.take() else {
                        return Err(ApiError::bad_state("not recording").hint("input.record {\"action\": \"start\"} first"));
                    };
                    let summary = json!({"name": n, "start_tick": r.start_tick, "ticks": r.ticks, "frames": r.frames.len()});
                    let include = p.include.then(|| serde_json::to_value(&r).unwrap_or(Value::Null));
                    rec.saved.insert(n, r);
                    Ok(json!({"saved": summary, "recording": include}))
                }
                other => Err(ApiError::invalid(format!("unknown action '{other}'")).hint("action is \"start\" or \"stop\"")),
            }
        },
    );
    app.api.add(
        "input.replay",
        spec("input", "Replay a recording from the next tick (live input ignored meanwhile)").mutates().example(json!({"name": "jump"})),
        |app, p: ReplayParams| {
            let tick = app.world.tick;
            let mut rec = app.world.runtime_or_default::<Recorder>();
            if p.stop {
                return match rec.replay.take() {
                    Some((n, ..)) => Ok(json!({"stopped": n})),
                    None => Err(ApiError::bad_state("no replay is running").hint("input.state shows replay status")),
                };
            }
            if rec.recording.is_some() {
                return Err(ApiError::bad_state("cannot replay while recording").hint("input.record {\"action\": \"stop\"} first"));
            }
            let (name, r) = match (p.recording, p.name) {
                (Some(_), Some(_)) => {
                    return Err(ApiError::invalid("give name or recording, not both").hint("name refers to a saved recording"));
                }
                (Some(r), None) => ("inline".to_string(), r),
                (None, name) => {
                    let n = name.unwrap_or_else(|| "last".into());
                    match rec.saved.get(&n) {
                        Some(r) => (n, r.clone()),
                        None => {
                            let similar = gv_core::registry::similar(&n, rec.saved.keys().map(String::as_str));
                            return Err(ApiError::not_found("recording", &n)
                                .with("similar", json!(similar))
                                .with("saved", json!(rec.saved.keys().collect::<Vec<_>>()))
                                .hint("record first: input.record {\"action\":\"start\"} … {\"action\":\"stop\"}"));
                        }
                    }
                }
            };
            if r.frames.windows(2).any(|w| w[0].0 >= w[1].0) || r.frames.last().is_some_and(|f| f.0 >= r.ticks) {
                return Err(ApiError::invalid("recording frames must have increasing offsets below ticks")
                    .hint("use a recording produced by input.record"));
            }
            let summary = json!({"replaying": name, "start_tick": tick, "ticks": r.ticks, "end_tick": tick + r.ticks});
            rec.replay = Some((name, r, tick, 0));
            drop(rec);
            app.world.runtime_or_default::<InputQueue>().events.clear();
            Ok(summary)
        },
    );
}

/// Deterministic input: `input.State`, the `input.apply` system and the `input.*` API.
#[derive(Default)]
pub struct InputPlugin;

impl Plugin for InputPlugin {
    fn name(&self) -> &'static str {
        "input"
    }
    fn build(&self, app: &mut App) {
        app.world.register_resource::<InputState>(
            "Input this tick: keys held/pressed/released (sorted names), mouse (world pos, screen 0..1, buttons, wheel), text, touches, timed holds. Written only by input.apply (PreTick -1000).",
        );
        app.world.insert_runtime(InputQueue::default());
        app.world.insert_runtime(InputView::default());
        app.world.insert_runtime(Recorder::default());
        app.add_system(Stage::PreTick, "input.apply", -1000, apply_system);
        register_api(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taps_holds_and_release_all() {
        let mut st = InputState::default();
        apply_events(&mut st, vec![PendingInput::KeyDown("a".into()), PendingInput::KeyUp("a".into())], 0);
        assert_eq!((st.keys.len(), st.pressed.clone(), st.released.clone()), (0, vec!["a".to_string()], vec!["a".to_string()]));
        apply_events(&mut st, vec![], 1);
        assert!(st.pressed.is_empty() && st.released.is_empty());
        apply_events(&mut st, vec![PendingInput::HoldFor("space".into(), 3), PendingInput::KeyDown("b".into())], 2);
        assert_eq!(st.keys, vec!["b", "space"]);
        apply_events(&mut st, vec![], 4);
        assert!(st.held("space"));
        apply_events(&mut st, vec![], 5);
        assert!(!st.held("space") && st.released == vec!["space"]);
        apply_events(&mut st, vec![PendingInput::MouseDown(MouseButton::Left), PendingInput::KeyDown("mouse_right".into())], 6);
        assert_eq!(st.mouse.buttons, vec!["left", "right"]);
        apply_events(&mut st, vec![PendingInput::ReleaseAll], 7);
        assert!(st.keys.is_empty() && st.mouse.buttons.is_empty());
        assert_eq!(st.released, vec!["b"]);
        assert_eq!(st.mouse.released, vec!["left", "right"]);
    }

    #[test]
    fn ortho_view_roundtrips() {
        let v = OrthoView { center: [1.0, -2.0], height: 8.0 };
        let w = World::new();
        let p = v.to_world(&w, [0.25, 0.75], [1600.0, 900.0]);
        let s = v.to_screen(&w, p, [1600.0, 900.0]).unwrap();
        assert!((s[0] - 0.25).abs() < 1e-6 && (s[1] - 0.75).abs() < 1e-6, "{s:?}");
        assert_eq!(v.to_world(&w, [0.5, 0.5], [10.0, 10.0]), [1.0, -2.0]);
    }

    #[test]
    fn queue_coalesces_moves() {
        let mut q = InputQueue::default();
        q.push(PendingInput::MouseMove([0.1, 0.1]));
        q.push(PendingInput::MouseMove([0.2, 0.2]));
        q.push(PendingInput::KeyDown("a".into()));
        q.push(PendingInput::MouseMove([0.3, 0.3]));
        assert_eq!(
            q.events,
            vec![PendingInput::MouseMove([0.2, 0.2]), PendingInput::KeyDown("a".into()), PendingInput::MouseMove([0.3, 0.3])]
        );
    }
}
