//! The editor's modes (docs/systems/editor.md, "Modes"): what a click on the scene does in
//! stasis. **Select** picks and drags; **Axle**, **Motor**, **Fix**, **Bolt**, **Slide**,
//! **Spring** and **Rope** join parts where you click, with the calls agents make
//! (`build.axle`, `build.fix`, `joint.make`, `build.rope`), so every kind of joint has an
//! action in the editor as well as a method. (A *tool* is something a hand holds and works:
//! [`crate::tool`].)
//!
//! The mode, the strength the next connector gets, the points being laid and what the pointer
//! is over are host state of the editor (never saved or hashed); what a mode makes is
//! simulation state, as an API call makes it.
use crate::build::{self, Anchor, MAX_LAYER, MIN_LAYER, MOTOR_TORQUE, PIN_RADIUS, Part, PinMotor, dist};
use crate::connect::{self, MAX_ROPE_POINTS, RopePoint};
use crate::editor::{self, PIN_PICK};
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Serialize, Value, json};

/// The spring a click of the Spring mode makes: its constant, N/m (a 14 g rod hangs 7 mm below
/// its rest length at the workshop's gravity).
pub const SPRING_STIFFNESS: f32 = 2.0;
/// And its damper, N·s/m (under the critical damping of the core's parts: it bounces a little).
pub const SPRING_DAMPING: f32 = 0.1;

/// What a click on the scene does in stasis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Pick, drag, turn and delete things.
    #[default]
    Select,
    /// An axle through the part clicked: it turns on what is right behind it, or on the board.
    Axle,
    /// A driven axle: as Axle, and the part turns by itself. It starts parked (holding still);
    /// the Motors panel and the inspector run it.
    Motor,
    /// Fix the part clicked to what is behind it there (a screw) or what it touches (a weld).
    Fix,
    /// Bolt the part clicked to what is on the layer right behind it there.
    Bolt,
    /// Two clicks: the part that slides, then where it slides to (a rail on what is right
    /// behind it, or on the board).
    Slide,
    /// Two clicks: the part a spring holds, then its other end (another part, or the board).
    Spring,
    /// A rope: click where it starts (a drum winds it), Shift+click points it runs over, click
    /// where it ends.
    Rope,
}

impl Mode {
    pub const ALL: [Mode; 8] = [Mode::Select, Mode::Axle, Mode::Motor, Mode::Fix, Mode::Bolt, Mode::Slide, Mode::Spring, Mode::Rope];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Select => "select",
            Mode::Axle => "axle",
            Mode::Motor => "motor",
            Mode::Fix => "fix",
            Mode::Bolt => "bolt",
            Mode::Slide => "slide",
            Mode::Spring => "spring",
            Mode::Rope => "rope",
        }
    }

    /// Its key in stasis.
    pub fn key(self) -> &'static str {
        match self {
            Mode::Select => "v",
            Mode::Axle => "a",
            Mode::Motor => "m",
            Mode::Fix => "f",
            Mode::Bolt => "b",
            Mode::Slide => "s",
            Mode::Spring => "g",
            Mode::Rope => "c",
        }
    }

    pub fn from_key(key: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.key() == key)
    }

    /// Does what it makes take the editor's strength (`editor.mode {strength}`)?
    pub fn takes_strength(self) -> bool {
        matches!(self, Mode::Fix | Mode::Bolt | Mode::Slide | Mode::Spring)
    }

    /// How to use it (the status line while it is on).
    pub fn how(self) -> &'static str {
        match self {
            Mode::Select => "drag parts · wheel or R/T turn · Q/E layer · D duplicate · Del delete · Ctrl+Z undo · Space start",
            Mode::Axle => {
                "Axle: click a part where it should turn (a gear, a wheel's hub, a rod's hole). It turns on what is right behind it, or on the board."
            }
            Mode::Motor => "Motor: click a part to drive it. It starts parked (holding still); < and > in the Motors panel run it.",
            Mode::Fix => {
                "Fix: click where a part lies over another (a screw holds them) or touches one (a weld). With a strength it breaks over that load."
            }
            Mode::Bolt => {
                "Bolt: click where a part lies over another on the layer right behind it: a bolt holds them (more than a screw, with a strength)."
            }
            Mode::Slide => {
                "Slide: click the part that slides, then where it slides to: a rail on what is right behind it, or on the board. Esc cancels."
            }
            Mode::Spring => {
                "Spring: click the part where the spring holds it, then where its other end goes (another part, or the board). Esc cancels."
            }
            Mode::Rope => {
                "Rope: click where it starts (on a drum it winds), Shift+click points it runs over, click where it ends. Esc cancels."
            }
        }
    }
}

/// What the pointer is over, for a mode.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
pub struct Aim {
    /// The topmost part under the pointer.
    pub part: Option<Entity>,
    /// A pin under the pointer (on the part's layer).
    pub pin: Option<Entity>,
    /// The layer of what is under the pointer (layer 0 over the board).
    pub layer: i32,
    /// The point under the pointer on that layer's plane.
    pub at: [f32; 2],
    /// Where the mode acts: an axle snaps to the part's hole, a rope to a drum's middle.
    pub snap: [f32; 2],
}

/// What is under the normalized screen position `screen` for `mode`: the nearest layer to the
/// camera with a pin or a part there.
pub fn aim(app: &mut App, screen: [f32; 2], mode: Mode) -> Option<Aim> {
    let aspect = editor::aspect(app);
    for layer in (MIN_LAYER..=MAX_LAYER).rev() {
        let Some(p) = editor::screen_to_layer(&app.world, screen, aspect, layer) else { continue };
        let pin = build::anchors(&app.world)
            .into_iter()
            .filter(|(_, a)| a.layer == layer)
            .filter_map(|(e, a)| build::pin_pos(&app.world, &a).map(|pp| (dist(pp, p), e)))
            .filter(|(d, _)| *d <= PIN_PICK)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, e)| e);
        let part = build::near(app, p, 0.0002, layer, true, &[])
            .into_iter()
            .map(|(e, _)| e)
            .find(|e| app.world.has::<Part>(*e) && build::buildable(&app.world, *e));
        if pin.is_none() && part.is_none() {
            continue;
        }
        let mut a = Aim { part, pin, layer, at: p, snap: p };
        a.snap = snap(app, &a, mode);
        return Some(a);
    }
    let p = editor::screen_to_layer(&app.world, screen, aspect, MIN_LAYER)?;
    Some(Aim { part: None, pin: None, layer: MIN_LAYER, at: p, snap: p })
}

fn snap(app: &App, a: &Aim, mode: Mode) -> [f32; 2] {
    match mode {
        Mode::Axle | Mode::Motor => {
            if let Some(pp) = a.pin.and_then(|e| app.world.get::<Anchor>(e).and_then(|an| build::pin_pos(&app.world, &an))) {
                return pp;
            }
            a.part.and_then(|e| connect::pivot(&app.world, e, a.at)).unwrap_or(a.at)
        }
        Mode::Rope => match a.part {
            Some(e) if app.world.get::<Part>(e).is_some_and(|p| connect::drum_radius(&p.kind).is_some()) => {
                build::pose(&app.world, e).map_or(a.at, |t| t.pos)
            }
            _ => a.at,
        },
        Mode::Select | Mode::Fix | Mode::Bolt | Mode::Slide | Mode::Spring => a.at,
    }
}

/// The outcome of a click in a mode: the note for the status line, and what to select.
pub struct Done {
    pub note: String,
    pub select: Option<Entity>,
}

fn nothing_here(mode: Mode) -> ApiError {
    let what = match mode {
        Mode::Fix => "click on the part to fix, where it lies over or touches another",
        Mode::Bolt => "click on the part to bolt, where it lies over another on the layer right behind it",
        Mode::Slide => "click on the part that is to slide",
        Mode::Spring => "click on the part the spring is to hold",
        _ => "click on a part (a gear, a wheel, a rod's hole)",
    };
    ApiError::bad_state(format!("{}: nothing there", mode.name())).hint(what)
}

/// The note and the connector of a `joint.make` reply.
fn made(v: &Value) -> Done {
    Done { note: v["note"].as_str().unwrap_or("made").to_string(), select: serde_json::from_value(v["connector"].clone()).ok() }
}

/// `joint.make` with `p`, and the editor's strength when there is one: the method's own checks.
fn make(app: &mut App, mut p: Value, strength: Option<f32>) -> Result<Done, ApiError> {
    if let Some(s) = strength {
        p["strength"] = json!(s);
    }
    app.call("joint.make", p).map(|v| made(&v))
}

/// A click in `mode` (not Select) at `screen`; `shift` adds a point a rope runs over.
/// `strength` (N) is what Fix, Bolt, Slide and Spring give what they make (None: it never
/// breaks).
pub fn click(app: &mut App, mode: Mode, screen: [f32; 2], shift: bool, strength: Option<f32>) -> Result<Done, ApiError> {
    let Some(a) = aim(app, screen, mode) else {
        return Err(ApiError::bad_state("the pointer is not over the workshop").hint("click on a part"));
    };
    let strength = strength.filter(|_| mode.takes_strength());
    match mode {
        Mode::Select => Ok(Done { note: String::new(), select: a.part.or(a.pin) }),
        Mode::Axle | Mode::Motor => {
            // On a pin: the part locked on it (or the part there, for a bare pin).
            let on_pin = a.pin.and_then(|e| app.world.get::<Anchor>(e).map(|an| (e, an.clone())));
            let part = on_pin.as_ref().and_then(|(_, an)| an.lock.map(|l| l.part)).or(a.part).ok_or_else(|| nothing_here(mode))?;
            let at = a.snap;
            // A motor clicked again keeps its speed and direction.
            let existing = on_pin.as_ref().and_then(|(_, an)| an.motor).or_else(|| {
                build::anchors(&app.world)
                    .into_iter()
                    .find(|(_, an)| {
                        an.lock.is_some_and(|l| l.part == part)
                            && build::pin_pos(&app.world, an).is_some_and(|pp| dist(pp, at) < 2.0 * PIN_RADIUS)
                    })
                    .and_then(|(_, an)| an.motor)
            });
            // A new one is parked (it holds the part still): the Motors panel runs it.
            let motor = (mode == Mode::Motor).then(|| existing.unwrap_or(PinMotor { on: true, speed: 0.0, max_torque: MOTOR_TORQUE }));
            let v = connect::axle(app, at, Some(part), motor)?;
            let mut note = v["note"].as_str().unwrap_or("axle").to_string();
            if mode == Mode::Motor && existing.is_none() {
                note.push_str(": parked, it holds still; run it with < or > in the Motors panel");
            }
            Ok(Done { note, select: Some(part) })
        }
        Mode::Fix => {
            let part = a.part.ok_or_else(|| nothing_here(mode))?;
            let v = connect::fix(app, a.at, Some(part), strength)?;
            let j: Option<Entity> = serde_json::from_value(v["joint"].clone()).ok();
            Ok(Done { note: v["note"].as_str().unwrap_or("fixed").to_string(), select: j })
        }
        Mode::Bolt => {
            let part = a.part.ok_or_else(|| nothing_here(mode))?;
            let behind = if a.layer > MIN_LAYER { build::body_at(app, a.at, a.layer - 1, &[part]) } else { None };
            let Some(behind) = behind else {
                return Err(ApiError::bad_state(format!("bolt: nothing behind {part} there, on layer {}", a.layer - 1))
                    .hint("click where the part lies over another on the layer right behind it: a bolt holds two stacked parts"));
            };
            // The one behind first, as joint.make, build.fix and the screwdriver make a screw.
            make(app, json!({"kind": "bolt", "a": behind, "b": part, "at": a.at}), strength)
        }
        Mode::Slide | Mode::Spring | Mode::Rope => lay(app, mode, a, screen, shift, strength),
    }
}

/// The modes of two clicks or more: the first point is laid, the last makes it.
fn lay(app: &mut App, mode: Mode, a: Aim, screen: [f32; 2], shift: bool, strength: Option<f32>) -> Result<Done, ApiError> {
    let pending = editor::laid_points(app);
    let first = pending.is_empty();
    if mode != Mode::Rope && first {
        // A slide and a spring start on a part.
        let part = a.part.ok_or_else(|| nothing_here(mode))?;
        editor::lay_point(app, RopePoint::On { at: a.at, body: Some(part) });
        let note = match mode {
            Mode::Slide => format!("slide: {part} slides from here; now click where it slides to"),
            _ => format!("spring: from {part}; now click where its other end goes (a part, or the board)"),
        };
        return Ok(Done { note, select: None });
    }
    match mode {
        Mode::Slide => {
            let RopePoint::On { at: from, body: Some(part) } = pending[0] else {
                editor::clear_laid_points(app);
                return Err(ApiError::bad_state("slide: it starts on a part").hint("click the part that is to slide"));
            };
            let layer = build::layer_of(&app.world, part).unwrap_or(MIN_LAYER);
            // Where it slides to, on its own layer's plane; the rail is on what is right behind
            // it, or on the board.
            let aspect = editor::aspect(app);
            let to = editor::screen_to_layer(&app.world, screen, aspect, layer).unwrap_or(a.at);
            let axis = [to[0] - from[0], to[1] - from[1]];
            let length = dist(to, from);
            let behind = if layer > MIN_LAYER { build::body_at(app, from, layer - 1, &[part]) } else { None };
            let mut p = json!({"kind": "slide", "a": part, "at": from, "axis": axis, "travel": [0.0, length]});
            if let Some(b) = behind {
                p["b"] = json!(b);
            }
            // Refused, the first click stays: click again where it slides to (Esc drops it).
            let done = make(app, p, strength)?;
            editor::clear_laid_points(app);
            Ok(done)
        }
        Mode::Spring => {
            let RopePoint::On { at: from, body: Some(part) } = pending[0] else {
                editor::clear_laid_points(app);
                return Err(ApiError::bad_state("spring: it starts on a part").hint("click the part the spring is to hold"));
            };
            let mut p = json!({"kind": "spring", "a": part, "at": from, "stiffness": SPRING_STIFFNESS, "damping": SPRING_DAMPING});
            match a.part {
                Some(b) => {
                    p["b"] = json!(b);
                    p["at_b"] = json!(a.at);
                }
                None => {
                    // A point of the board, where it is drawn on the plane of the first part.
                    let layer = build::layer_of(&app.world, part).unwrap_or(MIN_LAYER);
                    let aspect = editor::aspect(app);
                    p["at_b"] = json!(editor::screen_to_layer(&app.world, screen, aspect, layer).unwrap_or(a.at));
                }
            }
            let done = make(app, p, strength)?;
            editor::clear_laid_points(app);
            Ok(done)
        }
        _ => {
            let point = match a.part {
                Some(e) => RopePoint::On { at: a.snap, body: Some(e) },
                None => RopePoint::At(a.snap),
            };
            if first || shift {
                if pending.len() + 1 >= MAX_ROPE_POINTS {
                    return Err(ApiError::invalid(format!("rope: at most {MAX_ROPE_POINTS} points")).hint("click where it ends"));
                }
                editor::lay_point(app, point);
                let n = pending.len() + 1;
                let note = if n == 1 {
                    "rope: now click where it ends (Shift+click: a point it runs over first)".to_string()
                } else {
                    format!("rope: over {} {}; click where it ends", n - 1, if n == 2 { "point" } else { "points" })
                };
                return Ok(Done { note, select: None });
            }
            let v = connect::rope(app, pending[0], point, &pending[1..], 0.0)?;
            editor::clear_laid_points(app);
            let e: Option<Entity> = serde_json::from_value(v["cable"].clone()).ok();
            Ok(Done { note: v["note"].as_str().unwrap_or("rope").to_string(), select: e })
        }
    }
}

/// The JSON the editor reports for the points laid.
pub fn points_json(points: &[RopePoint]) -> Value {
    json!(points.iter().map(|p| p.at()).collect::<Vec<_>>())
}
