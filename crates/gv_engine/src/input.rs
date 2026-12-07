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
//! - Timed holds (`input.press {ticks}`) count down in `input.State.hold` (ticks left), so a
//!   recorded state means the same thing at any tick.
//! - Per-player input ([`crate::players`], resource `input.Players`) is folded by the same
//!   system at the same tick boundary: changes queued with `input.player`, then the local
//!   devices through the game's binder. Multiplayer-ready game code reads it instead of
//!   `input.State`.
//! - Recordings store a frame for every tick whose state differs from what replay would
//!   reconstruct for it ([`advance`]: the previous state with this tick's edges cleared and the
//!   holds counted down). Restores (`snapshot.load`, `save.load`, …) rewind an active recording
//!   and re-seek an active replay (`input.restore`, PostRestore).
use crate::players::{self, PlayerBinding, PlayerChange, PlayerParams, Players};
use crate::view;
use gv_core::{ApiError, App, Deserialize, JsonSchema, Plugin, Resource, Serialize, Stage, World, json, spec};
use gv_platform::{InputEvent, Key, MouseButton, TouchPhase};
use serde_json::Value;
use std::collections::BTreeMap;

/// Pending events kept at most (a paused sim with a moving mouse coalesces moves anyway).
/// Releases are never dropped: they make room by evicting the oldest event that is not one.
pub const MAX_PENDING: usize = 4096;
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
    /// Timed holds from `input.press {ticks}`: key → ticks left until it is released (counted
    /// down every tick, released when it reaches 0). Relative, so a recorded state replays the
    /// same way at any tick.
    pub hold: BTreeMap<String, u64>,
    /// Viewport size in pixels [width, height] (window framebuffer, offscreen or
    /// --width/--height size) when this tick's world positions were computed; its aspect ratio
    /// is part of the screen → world mapping.
    // `default` only helps JSON images: binary snapshots written before this field existed are
    // refused by layout fingerprint (postcard is positional), not read with a default.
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
    /// A change to one player's `input.Players` entry (player id, change).
    Player(u32, PlayerChange),
}

impl PendingInput {
    /// Ends a key, button, touch or hover. Never dropped when the queue is full: a lost release
    /// leaves a key or button stuck.
    pub fn is_release(&self) -> bool {
        match self {
            PendingInput::KeyUp(_) | PendingInput::MouseUp(_) | PendingInput::ReleaseAll | PendingInput::Inside(false) => true,
            PendingInput::Touches(list) => list.iter().any(|t| t.2),
            PendingInput::Player(_, c) => c.is_release(),
            _ => false,
        }
    }
}

/// Runtime queue of input waiting for the next tick.
#[derive(Default)]
pub struct InputQueue {
    pub events: Vec<PendingInput>,
    /// Events dropped or evicted because the queue was full (reported by `input.state`).
    pub dropped: u64,
}

impl InputQueue {
    /// Queue `ev`; returns false if it was dropped. Consecutive mouse moves (and cursor moves of
    /// one player) coalesce (the last position wins), consecutive wheel events add up. When [`MAX_PENDING`] events wait, a
    /// release evicts the oldest event that is not a release; anything else is dropped.
    pub fn push(&mut self, ev: PendingInput) -> bool {
        match (&ev, self.events.last_mut()) {
            (PendingInput::MouseMove(p), Some(PendingInput::MouseMove(last))) => {
                *last = *p;
                return true;
            }
            (PendingInput::Wheel(d), Some(PendingInput::Wheel(w))) => {
                w[0] += d[0];
                w[1] += d[1];
                return true;
            }
            (PendingInput::Player(id, PlayerChange::Cursor(c)), Some(PendingInput::Player(last_id, PlayerChange::Cursor(last))))
                if id == last_id =>
            {
                *last = *c;
                return true;
            }
            _ => {}
        }
        if self.is_full() {
            if !ev.is_release() {
                self.dropped += 1;
                return false;
            }
            match self.events.iter().position(|e| !e.is_release()) {
                Some(i) => {
                    self.events.remove(i);
                    self.dropped += 1;
                }
                // only releases are queued: keep this one too, up to a hard cap
                None if self.events.len() < 2 * MAX_PENDING => {}
                None => {
                    self.dropped += 1;
                    return false;
                }
            }
        }
        self.events.push(ev);
        true
    }

    /// [`MAX_PENDING`] events are waiting: new events other than releases are dropped.
    pub fn is_full(&self) -> bool {
        self.events.len() >= MAX_PENDING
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

/// Format of recordings made by this build: 2 = with `player_frames`. 1 = device frames only
/// (`hold` holds ticks left). 0 (field absent) = older recordings whose `hold` values are
/// absolute release ticks; replay converts them.
pub const RECORDING_VERSION: u32 = 2;

/// A recorded input sequence: the `input.State` and `input.Players` of every tick that replay
/// cannot reconstruct from the tick before ([`advance`], [`players::advance`]).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    /// Format version (2 today; 1 = no `player_frames`; absent = 0, absolute `hold` ticks,
    /// converted on replay).
    #[serde(default)]
    pub version: u32,
    /// Tick at which recording started (informational; replay is relative).
    pub start_tick: u64,
    /// Ticks covered (at most 32768).
    pub ticks: u64,
    /// (tick offset, state) for every tick whose state differs from what replay would
    /// reconstruct: the previous tick's state with its edges (pressed/released, mouse
    /// pressed/released, wheel, text) cleared and timed holds counted down. Offsets increase
    /// and are below `ticks`.
    pub frames: Vec<(u64, InputState)>,
    /// (tick offset, players) for every tick whose `input.Players` differs from what replay
    /// would reconstruct: the previous tick's players with their edges and actions cleared.
    /// Same rules as `frames`. Empty in recordings older than version 2: players then keep
    /// what they hold during the replay.
    #[serde(default)]
    pub player_frames: Vec<(u64, Players)>,
}

struct ActiveRecording {
    name: String,
    rec: Recording,
    /// What replay reconstructs for the next tick if no frame is stored for it (None: store
    /// the next tick whatever it is).
    expect: Option<InputState>,
    /// The same for `input.Players`.
    expect_players: Option<Players>,
}

struct ActiveReplay {
    name: String,
    rec: Recording,
    /// Tick at which offset 0 is applied.
    start: u64,
    /// Next frame index to look at.
    next: usize,
    /// Next player frame index to look at.
    next_player: usize,
}

#[derive(Default)]
struct Recorder {
    recording: Option<ActiveRecording>,
    replay: Option<ActiveReplay>,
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

/// Queue one input change for the next tick; false if the queue was full and it was dropped
/// (see [`InputQueue::push`]).
pub fn queue(app: &mut App, ev: PendingInput) -> bool {
    app.world.runtime_or_default::<InputQueue>().push(ev)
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
        // the key-up events of a hidden page never arrive
        InputEvent::Unfocused | InputEvent::Iconified | InputEvent::Suspended | InputEvent::VisibilityChanged { visible: false } => {
            q.push(PendingInput::ReleaseAll)
        }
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

/// Clear the per-tick edges: pressed/released keys and buttons, wheel, text.
fn clear_edges(st: &mut InputState) {
    st.pressed.clear();
    st.released.clear();
    st.mouse.pressed.clear();
    st.mouse.released.clear();
    st.mouse.wheel = [0.0, 0.0];
    st.text.clear();
}

/// The state of the next tick when nothing happens: this tick's edges are over and timed holds
/// count down (a hold that reaches 0 releases its key, which is a change and is recorded).
/// Replay installs this for ticks without a recorded frame; the recorder stores a frame exactly
/// when the live state differs from it.
pub fn advance(st: &InputState) -> InputState {
    let mut next = st.clone();
    clear_edges(&mut next);
    for left in next.hold.values_mut() {
        *left = left.saturating_sub(1);
    }
    next
}

/// Fold `events` into `st` for the next tick: edges are cleared, timed holds count down (and
/// release at 0, before the events), then the events apply in order.
pub fn apply_events(st: &mut InputState, events: Vec<PendingInput>) {
    clear_edges(st);
    // timed holds count down; the ones that reach 0 release now
    let mut expired = Vec::new();
    for (k, left) in st.hold.iter_mut() {
        *left = left.saturating_sub(1);
        if *left == 0 {
            expired.push(k.clone());
        }
    }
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
                st.hold.insert(k, ticks.max(1));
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
            // folded into input.Players by the apply system
            PendingInput::Player(..) => {}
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

/// The frame a recording stores for offset `off`, if any; moves `next` past it.
fn frame_at<T: Clone>(frames: &[(u64, T)], next: &mut usize, off: u64) -> Option<T> {
    let mut found = None;
    while *next < frames.len() && frames[*next].0 <= off {
        if frames[*next].0 == off {
            found = Some(frames[*next].1.clone());
        }
        *next += 1;
    }
    found
}

/// PreTick -1000: pending input (or the replay) → `input.State` and `input.Players`; feed the
/// recorder.
fn apply_system(app: &mut App) {
    let tick = app.world.tick;
    let events = std::mem::take(&mut app.world.runtime_or_default::<InputQueue>().events);
    let mut rec = app.world.take_runtime::<Recorder>().unwrap_or_default();
    let mut st = app.world.resource::<InputState>().clone();
    let mut pl = app.world.resource::<Players>().clone();
    let mut replaying = false;
    if let Some(rp) = rec.replay.as_mut() {
        match tick.checked_sub(rp.start) {
            Some(off) if off < rp.rec.ticks => {
                // a tick the recording did not store: replay reconstructs it like the recorder did
                st = frame_at(&rp.rec.frames, &mut rp.next, off).unwrap_or_else(|| advance(&st));
                pl = frame_at(&rp.rec.player_frames, &mut rp.next_player, off).unwrap_or_else(|| players::advance(&pl));
                replaying = true;
            }
            _ => {
                log::info!(target: "input", "replay '{}' finished at tick {tick}", rp.name);
                rec.replay = None;
            }
        }
    }
    // the replay's last tick is applied now: live input resumes with the next tick
    if replaying
        && let Some(rp) = &rec.replay
        && (tick - rp.start).saturating_add(1) >= rp.rec.ticks
    {
        log::info!(target: "input", "replay '{}' finished at tick {}", rp.name, tick + 1);
        rec.replay = None;
    }
    if !replaying {
        let (changes, events): (Vec<PendingInput>, Vec<PendingInput>) =
            events.into_iter().partition(|e| matches!(e, PendingInput::Player(..)));
        apply_events(&mut st, events);
        // world positions from the view mapping (the camera may have moved): simulation state
        // only — camera components and transforms as the previous tick left them
        if let Some(view) = app.world.runtime::<InputView>() {
            st.viewport = view.viewport;
            st.mouse.pos = view.map.to_world(&app.world, st.mouse.screen, st.viewport);
            for t in st.touches.iter_mut() {
                t.pos = view.map.to_world(&app.world, t.screen, st.viewport);
            }
        }
        // players: queued changes in arrival order, then the local devices through the game's
        // binder (it sees this tick's device state; the world still holds the previous tick's)
        pl = players::advance(&pl);
        let queued = changes.into_iter().filter_map(|e| match e {
            PendingInput::Player(id, c) => Some((id, c)),
            _ => None,
        });
        let mut skipped = players::apply_changes(&mut pl, queued);
        let bound = players::bound_changes(&app.world, &st);
        skipped += players::apply_changes(&mut pl, bound);
        if skipped > 0 {
            log::warn!(target: "input", "tick {tick}: {skipped} player input changes were malformed or over a limit and were skipped");
        }
    }
    if let Some(ar) = rec.recording.as_mut() {
        // input.restore keeps tick >= start_tick while recording
        let off = tick.saturating_sub(ar.rec.start_tick);
        if off < MAX_RECORDING_TICKS {
            // store the tick unless replay reconstructs exactly this state from the previous one
            if ar.expect.as_ref() != Some(&st) {
                ar.rec.frames.push((off, st.clone()));
            }
            ar.expect = Some(advance(&st));
            if ar.expect_players.as_ref() != Some(&pl) {
                ar.rec.player_frames.push((off, pl.clone()));
            }
            ar.expect_players = Some(players::advance(&pl));
            ar.rec.ticks = off + 1;
        }
    }
    *app.world.resource_mut::<InputState>() = st;
    *app.world.resource_mut::<Players>() = pl;
    app.world.insert_runtime(rec);
}

/// PostRestore: a restore (`snapshot.load`, `save.load`, `snapshot.import`, an atomic
/// `rpc.batch` rolling back) moved `world.tick`. An active recording is rewound to the restored
/// tick (later frames dropped) and stores the next tick in full, since the restored
/// `input.State` comes from the snapshot; a restore to before its start restarts it there. An
/// active replay is re-seeked to the restored tick, or stopped when the tick is outside it.
fn restore_system(app: &mut App) {
    let tick = app.world.tick;
    let Some(mut rec) = app.world.take_runtime::<Recorder>() else { return };
    if let Some(ar) = rec.recording.as_mut() {
        match tick.checked_sub(ar.rec.start_tick) {
            None => {
                log::warn!(target: "input", "recording '{}' restarted at tick {tick}: the restore went back before its start (tick {}); {} recorded frames dropped", ar.name, ar.rec.start_tick, ar.rec.frames.len());
                ar.rec.start_tick = tick;
                ar.rec.ticks = 0;
                ar.rec.frames.clear();
                ar.rec.player_frames.clear();
            }
            Some(off) if off < ar.rec.ticks => {
                let before = ar.rec.frames.len();
                ar.rec.frames.retain(|f| f.0 < off);
                ar.rec.player_frames.retain(|f| f.0 < off);
                ar.rec.ticks = off;
                log::info!(target: "input", "recording '{}' rewound to tick {tick} (offset {off}) by a restore; {} later frames dropped", ar.name, before - ar.rec.frames.len());
            }
            Some(off) if off > ar.rec.ticks => {
                log::warn!(target: "input", "recording '{}': a restore jumped ahead to tick {tick} (offset {off}, recorded {}); replay will not reproduce the jump", ar.name, ar.rec.ticks);
            }
            Some(_) => {}
        }
        ar.expect = None;
        ar.expect_players = None;
    }
    if let Some(rp) = rec.replay.as_mut() {
        match tick.checked_sub(rp.start) {
            Some(off) if off < rp.rec.ticks => {
                rp.next = rp.rec.frames.partition_point(|f| f.0 < off);
                rp.next_player = rp.rec.player_frames.partition_point(|f| f.0 < off);
                log::info!(target: "input", "replay '{}' continues at offset {off} after a restore to tick {tick}", rp.name);
            }
            _ => {
                log::warn!(target: "input", "replay '{}' stopped: the restore to tick {tick} left its range {}..{}", rp.name, rp.start, rp.start.saturating_add(rp.rec.ticks));
                rec.replay = None;
            }
        }
    }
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

/// New input (anything but a release) is refused when `need` more events would not fit, instead
/// of being dropped silently. Releases always get in ([`InputQueue::push`]).
fn queue_has_room(app: &App, need: usize) -> Result<(), ApiError> {
    if app.world.runtime::<InputQueue>().is_some_and(|q| q.events.len() + need > MAX_PENDING) {
        return Err(ApiError::bad_state(format!("the input queue is full ({MAX_PENDING} events wait for the next tick)"))
            .hint("step the simulation between input batches (sim.step), or release keys (releases are always accepted)"));
    }
    Ok(())
}

/// Mouse buttons as they will be at the next tick once the queued events apply: (button, held,
/// held by a timer that has not run out). Timed holds that expire at that tick count as released.
fn buttons_after_queue(st: &InputState, queued: &[PendingInput]) -> Vec<(MouseButton, bool, bool)> {
    let timer = |b: MouseButton| st.hold.get(&format!("mouse_{}", b.name())).copied();
    let mut out: Vec<(MouseButton, bool, bool)> = MouseButton::ALL
        .iter()
        .map(|&b| {
            let held = st.mouse.buttons.iter().any(|h| h == b.name()) && timer(b).is_none_or(|left| left > 1);
            (b, held, held && timer(b).is_some())
        })
        .collect();
    for ev in queued {
        for (b, held, timed) in out.iter_mut() {
            let as_key = |k: &str| button_of_key(k) == Some(*b);
            match ev {
                PendingInput::MouseDown(x) if x == b => *held = true,
                PendingInput::MouseUp(x) if x == b => *held = false,
                PendingInput::KeyDown(k) if as_key(k) => (*held, *timed) = (true, false),
                PendingInput::HoldFor(k, _) if as_key(k) => (*held, *timed) = (true, true),
                PendingInput::KeyUp(k) if as_key(k) => (*held, *timed) = (false, false),
                PendingInput::ReleaseAll => (*held, *timed) = (false, false),
                _ => {}
            }
        }
    }
    out
}

fn register_api(app: &mut App) {
    app.api.add(
        "input.state",
        spec("input", "Current input.State (keys, mouse, touches), per-player input and controls, recording/replay status").host(),
        |app, _: NoParams| {
            let st = app.world.resource::<InputState>().clone();
            let rec = app.world.runtime::<Recorder>();
            let (pending, dropped) = app.world.runtime::<InputQueue>().map_or((0, 0), |q| (q.events.len(), q.dropped));
            let camera = view::active_camera_view(&app.world).map(|(e, _)| e);
            let pl = app.world.resource::<Players>().clone();
            let binding = app.world.runtime::<PlayerBinding>();
            let help = |list: &[(String, String)]| list.iter().map(|(n, h)| json!({"name": n, "help": h})).collect::<Vec<_>>();
            Ok(json!({
                "state": st,
                "players": pl.players,
                "local_player": binding.as_ref().map_or(1, |b| b.local),
                "controls": binding.as_ref().map(|b| help(&b.controls)).unwrap_or_default(),
                "actions": binding.as_ref().map(|b| help(&b.actions)).unwrap_or_default(),
                "pending": pending,
                "dropped": dropped,
                "camera": camera,
                "recording": rec.as_ref().and_then(|r| r.recording.as_ref().map(|a| json!({"name": a.name, "start_tick": a.rec.start_tick, "ticks": a.rec.ticks}))),
                "replaying": rec.as_ref().and_then(|r| r.replay.as_ref().map(|p| json!({"name": p.name, "start_tick": p.start, "ticks": p.rec.ticks}))),
                "saved": rec.as_ref().map(|r| r.saved.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
            }))
        },
    );
    app.api.add(
        "input.press",
        spec("input", "Press a key or mouse button at the next tick (optionally for N ticks)")
            .host()
            .mutates()
            .no_rollback()
            .example(json!({"key": "space", "ticks": 10})),
        |app, p: PressParams| {
            not_while_replaying(app)?;
            queue_has_room(app, 1)?;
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
        spec("input", "Release a key / mouse button (or all) at the next tick")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"key": "space"})),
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
            .host()
            .mutates()
            .no_rollback()
            .example(json!({"world": [1.5, 2.0], "buttons": ["left"]})),
        |app, p: SetMouseParams| {
            not_while_replaying(app)?;
            // a move, one change per button and a wheel event at most
            queue_has_room(app, 2 + MouseButton::ALL.len())?;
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
                // diff against the buttons as they will be after the queued input (a press and
                // a release before the same tick is a click), not the state of the last tick
                let after = {
                    let st = app.world.resource::<InputState>();
                    let q = app.world.runtime::<InputQueue>();
                    buttons_after_queue(&st, q.as_ref().map_or(&[][..], |q| q.events.as_slice()))
                };
                for (b, held, timed) in after {
                    let want = buttons.contains(&b);
                    if want && (!held || timed) {
                        // held from now on (a timed hold of the button is cancelled)
                        queue(app, PendingInput::KeyDown(format!("mouse_{}", b.name())));
                    } else if !want && held {
                        queue(app, PendingInput::KeyUp(format!("mouse_{}", b.name())));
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
        "input.player",
        spec("input", "Per-player input at the next tick: cursor (world), controls to press/release/tap, one-shot actions")
            .host()
            .mutates()
            .no_rollback()
            .example(json!({"player": 1, "cursor": [0.05, 0.1], "press": ["grab"]})),
        |app, p: PlayerParams| {
            not_while_replaying(app)?;
            let changes = players::changes_of(app, &p)?;
            if changes.iter().any(|c| !c.is_release()) {
                queue_has_room(app, changes.len())?;
            }
            let n = changes.len();
            for c in changes {
                queue(app, PendingInput::Player(p.player, c));
            }
            Ok(json!({"player": p.player, "queued": n, "from_tick": app.world.tick}))
        },
    );
    app.api.add(
        "input.record",
        spec("input", "Start/stop recording per-tick input (devices and players); replay with input.replay")
            .no_rollback()
            .host()
            .example(json!({"action": "start", "name": "jump"})),
        |app, p: RecordParams| {
            let name = p.name.unwrap_or_else(|| "last".into());
            let tick = app.world.tick;
            let mut rec = app.world.runtime_or_default::<Recorder>();
            match p.action.as_str() {
                "start" => {
                    if let Some(a) = &rec.recording {
                        return Err(ApiError::bad_state(format!("already recording '{}'", a.name))
                            .hint("input.record {\"action\": \"stop\"} first"));
                    }
                    let r = Recording { version: RECORDING_VERSION, start_tick: tick, ticks: 0, frames: Vec::new(), player_frames: Vec::new() };
                    rec.recording = Some(ActiveRecording { name: name.clone(), rec: r, expect: None, expect_players: None });
                    Ok(json!({"recording": name, "start_tick": tick}))
                }
                "stop" => {
                    let Some(ActiveRecording { name: n, rec: r, .. }) = rec.recording.take() else {
                        return Err(ApiError::bad_state("not recording").hint("input.record {\"action\": \"start\"} first"));
                    };
                    let summary = json!({"name": n, "start_tick": r.start_tick, "ticks": r.ticks, "frames": r.frames.len(), "player_frames": r.player_frames.len()});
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
        spec("input", "Replay a recording from the next tick (live input ignored meanwhile)")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"name": "jump"})),
        |app, p: ReplayParams| {
            let tick = app.world.tick;
            let mut rec = app.world.runtime_or_default::<Recorder>();
            if p.stop {
                return match rec.replay.take() {
                    Some(rp) => Ok(json!({"stopped": rp.name})),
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
            if r.ticks > MAX_RECORDING_TICKS {
                return Err(ApiError::invalid(format!("recording ticks = {} exceeds the maximum of {MAX_RECORDING_TICKS}", r.ticks))
                    .hint("use a recording produced by input.record (at most 32768 ticks)"));
            }
            let in_order = |offs: Vec<u64>| offs.windows(2).all(|w| w[0] < w[1]) && offs.last().is_none_or(|o| *o < r.ticks);
            if !in_order(r.frames.iter().map(|f| f.0).collect()) || !in_order(r.player_frames.iter().map(|f| f.0).collect()) {
                return Err(ApiError::invalid("recording frames and player_frames must have increasing offsets below ticks")
                    .hint("use a recording produced by input.record, unedited"));
            }
            if r.version > RECORDING_VERSION {
                return Err(ApiError::invalid(format!(
                    "recording version {} is newer than this engine understands ({RECORDING_VERSION})",
                    r.version
                ))
                .hint("record it again with this build"));
            }
            let mut r = r;
            if r.version == 0 {
                // version 0 stored absolute release ticks in `hold`: convert to ticks left
                for (off, st) in r.frames.iter_mut() {
                    let at = r.start_tick.saturating_add(*off);
                    for left in st.hold.values_mut() {
                        *left = left.saturating_sub(at).max(1);
                    }
                }
                r.version = RECORDING_VERSION;
            }
            let summary = json!({"replaying": name, "start_tick": tick, "ticks": r.ticks, "end_tick": tick.saturating_add(r.ticks)});
            rec.replay = Some(ActiveReplay { name, rec: r, start: tick, next: 0, next_player: 0 });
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
        app.world.register_resource::<Players>(
            "Per-player input this tick, by player id: cursor (world m), controls held/pressed/released (sorted names), one-shot actions. Fed by input.player and by the local devices through the game's binder; written only by input.apply (PreTick -1000).",
        );
        app.world.insert_runtime(InputQueue::default());
        app.world.insert_runtime(PlayerBinding::default());
        app.world.insert_runtime(InputView::default());
        app.world.insert_runtime(Recorder::default());
        app.add_system(Stage::PreTick, "input.apply", -1000, apply_system);
        app.add_system(Stage::PostRestore, "input.restore", 0, restore_system);
        register_api(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taps_holds_and_release_all() {
        // each apply_events call is one tick
        let mut st = InputState::default();
        apply_events(&mut st, vec![PendingInput::KeyDown("a".into()), PendingInput::KeyUp("a".into())]);
        assert_eq!((st.keys.len(), st.pressed.clone(), st.released.clone()), (0, vec!["a".to_string()], vec!["a".to_string()]));
        apply_events(&mut st, vec![]);
        assert!(st.pressed.is_empty() && st.released.is_empty());
        // tick 2: held for 3 ticks → released at tick 5
        apply_events(&mut st, vec![PendingInput::HoldFor("space".into(), 3), PendingInput::KeyDown("b".into())]);
        assert_eq!(st.keys, vec!["b", "space"]);
        assert_eq!(st.hold.get("space"), Some(&3));
        apply_events(&mut st, vec![]); // 3
        apply_events(&mut st, vec![]); // 4
        assert!(st.held("space"));
        assert_eq!(st.hold.get("space"), Some(&1));
        apply_events(&mut st, vec![]); // 5
        assert!(!st.held("space") && st.released == vec!["space"]);
        assert!(st.hold.is_empty());
        apply_events(&mut st, vec![PendingInput::MouseDown(MouseButton::Left), PendingInput::KeyDown("mouse_right".into())]);
        assert_eq!(st.mouse.buttons, vec!["left", "right"]);
        apply_events(&mut st, vec![PendingInput::ReleaseAll]);
        assert!(st.keys.is_empty() && st.mouse.buttons.is_empty());
        assert_eq!(st.released, vec!["b"]);
        assert_eq!(st.mouse.released, vec!["left", "right"]);
    }

    #[test]
    fn advance_predicts_quiet_ticks() {
        let mut st = InputState::default();
        apply_events(
            &mut st,
            vec![PendingInput::HoldFor("space".into(), 2), PendingInput::Wheel([0.0, 1.0]), PendingInput::Text("x".into())],
        );
        // a tick with no events is exactly what advance() predicts (edges over, hold counts down)
        let predicted = advance(&st);
        let mut live = st.clone();
        apply_events(&mut live, vec![]);
        assert_eq!(live, predicted);
        // the same edges again are a change replay cannot reconstruct
        let mut again = st.clone();
        apply_events(&mut again, vec![PendingInput::Wheel([0.0, 1.0]), PendingInput::Text("x".into())]);
        assert_ne!(again, advance(&st));
        // the hold reaching 0 releases the key: also not predicted, so it is recorded
        let mut release = live.clone();
        apply_events(&mut release, vec![]);
        assert!(!release.held("space"));
        assert_ne!(release, advance(&live));
    }

    #[test]
    fn queue_keeps_releases_when_full() {
        let mut q = InputQueue::default();
        q.push(PendingInput::KeyDown("a".into()));
        for i in 0..MAX_PENDING + 10 {
            q.push(if i % 2 == 0 { PendingInput::Text("x".into()) } else { PendingInput::KeyDown("b".into()) });
        }
        assert_eq!(q.events.len(), MAX_PENDING);
        assert!(q.is_full());
        assert!(q.dropped > 0);
        // a non-release is refused, a release evicts the oldest non-release
        assert!(!q.push(PendingInput::KeyDown("c".into())));
        assert!(q.push(PendingInput::KeyUp("a".into())));
        assert!(q.push(PendingInput::ReleaseAll));
        assert_eq!(q.events.len(), MAX_PENDING);
        assert_eq!(q.events.last(), Some(&PendingInput::ReleaseAll));
        assert!(q.events.contains(&PendingInput::KeyUp("a".into())));
        // only releases: still kept up to twice the limit
        let mut r = InputQueue::default();
        for _ in 0..MAX_PENDING + 5 {
            assert!(r.push(PendingInput::KeyUp("a".into())));
        }
        assert_eq!(r.events.len(), MAX_PENDING + 5);
    }

    #[test]
    fn queue_sums_consecutive_wheel() {
        let mut q = InputQueue::default();
        q.push(PendingInput::Wheel([0.0, 1.0]));
        q.push(PendingInput::Wheel([0.5, 2.0]));
        q.push(PendingInput::KeyDown("a".into()));
        q.push(PendingInput::Wheel([0.0, -1.0]));
        assert_eq!(q.events, vec![PendingInput::Wheel([0.5, 3.0]), PendingInput::KeyDown("a".into()), PendingInput::Wheel([0.0, -1.0])]);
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
