//! The editor's tools (docs/systems/editor.md, "Tools"): what a click on the scene does in
//! stasis. **Select** picks and drags; **Axle**, **Motor**, **Fix** and **Rope** connect parts
//! where you click, with the same calls agents make (`build.axle`, `build.fix`, `build.rope`).
//!
//! The tool, the rope being laid and what the pointer is over are host state of the editor
//! (never saved or hashed); what a tool makes is simulation state, as an API call makes it.
use crate::build::{self, Anchor, MAX_LAYER, MIN_LAYER, MOTOR_TORQUE, PIN_RADIUS, Part, PinMotor, dist};
use crate::connect::{self, MAX_ROPE_POINTS, RopePoint};
use crate::editor::{self, PIN_PICK};
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Serialize, Value, json};

/// What a click on the scene does in stasis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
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
    /// A rope: click where it starts (a drum winds it), Shift+click points it runs over, click
    /// where it ends.
    Rope,
}

impl Tool {
    pub const ALL: [Tool; 5] = [Tool::Select, Tool::Axle, Tool::Motor, Tool::Fix, Tool::Rope];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Select => "select",
            Tool::Axle => "axle",
            Tool::Motor => "motor",
            Tool::Fix => "fix",
            Tool::Rope => "rope",
        }
    }

    /// Its key in stasis.
    pub fn key(self) -> &'static str {
        match self {
            Tool::Select => "v",
            Tool::Axle => "a",
            Tool::Motor => "m",
            Tool::Fix => "f",
            Tool::Rope => "c",
        }
    }

    pub fn from_key(key: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.key() == key)
    }

    /// How to use it (the status line while it is on).
    pub fn how(self) -> &'static str {
        match self {
            Tool::Select => "drag parts · wheel or R/T turn · Q/E layer · D duplicate · Del delete · Ctrl+Z undo · Space start",
            Tool::Axle => {
                "Axle: click a part where it should turn (a gear, a wheel's hub, a rod's hole). It turns on what is right behind it, or on the board."
            }
            Tool::Motor => "Motor: click a part to drive it. It starts parked (holding still); < and > in the Motors panel run it.",
            Tool::Fix => "Fix: click where a part lies over another (a screw holds them) or touches one (a weld).",
            Tool::Rope => {
                "Rope: click where it starts (on a drum it winds), Shift+click points it runs over, click where it ends. Esc cancels."
            }
        }
    }
}

/// What the pointer is over, for a tool.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Aim {
    /// The topmost part under the pointer.
    pub part: Option<Entity>,
    /// A pin under the pointer (on the part's layer).
    pub pin: Option<Entity>,
    /// The layer of what is under the pointer (layer 0 over the board).
    pub layer: i32,
    /// The point under the pointer on that layer's plane.
    pub at: [f32; 2],
    /// Where the tool acts: an axle snaps to the part's hole, a rope to a drum's middle.
    pub snap: [f32; 2],
}

/// What is under the normalized screen position `screen` for `tool`: the nearest layer to the
/// camera with a pin or a part there.
pub fn aim(app: &mut App, screen: [f32; 2], tool: Tool) -> Option<Aim> {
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
        a.snap = snap(app, &a, tool);
        return Some(a);
    }
    let p = editor::screen_to_layer(&app.world, screen, aspect, MIN_LAYER)?;
    Some(Aim { part: None, pin: None, layer: MIN_LAYER, at: p, snap: p })
}

fn snap(app: &App, a: &Aim, tool: Tool) -> [f32; 2] {
    match tool {
        Tool::Axle | Tool::Motor => {
            if let Some(pp) = a.pin.and_then(|e| app.world.get::<Anchor>(e).and_then(|an| build::pin_pos(&app.world, &an))) {
                return pp;
            }
            a.part.and_then(|e| connect::pivot(&app.world, e, a.at)).unwrap_or(a.at)
        }
        Tool::Rope => match a.part {
            Some(e) if app.world.get::<Part>(e).is_some_and(|p| connect::drum_radius(&p.kind).is_some()) => {
                build::pose(&app.world, e).map_or(a.at, |t| t.pos)
            }
            _ => a.at,
        },
        Tool::Select | Tool::Fix => a.at,
    }
}

/// The outcome of a click with a tool: the note for the status line, and what to select.
pub struct Done {
    pub note: String,
    pub select: Option<Entity>,
}

fn nothing_here(tool: Tool) -> ApiError {
    let what = match tool {
        Tool::Fix => "click on the part to fix, where it lies over or touches another",
        _ => "click on a part (a gear, a wheel, a rod's hole)",
    };
    ApiError::bad_state(format!("{}: nothing there", tool.name())).hint(what)
}

/// A click with `tool` (not Select) at `screen`; `shift` adds a point a rope runs over.
pub fn click(app: &mut App, tool: Tool, screen: [f32; 2], shift: bool) -> Result<Done, ApiError> {
    let Some(a) = aim(app, screen, tool) else {
        return Err(ApiError::bad_state("the pointer is not over the workshop").hint("click on a part"));
    };
    match tool {
        Tool::Select => Ok(Done { note: String::new(), select: a.part.or(a.pin) }),
        Tool::Axle | Tool::Motor => {
            // On a pin: the part locked on it (or the part there, for a bare pin).
            let on_pin = a.pin.and_then(|e| app.world.get::<Anchor>(e).map(|an| (e, an.clone())));
            let part = on_pin.as_ref().and_then(|(_, an)| an.lock.map(|l| l.part)).or(a.part).ok_or_else(|| nothing_here(tool))?;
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
            let motor = (tool == Tool::Motor).then(|| existing.unwrap_or(PinMotor { on: true, speed: 0.0, max_torque: MOTOR_TORQUE }));
            let v = connect::axle(app, at, Some(part), motor)?;
            let mut note = v["note"].as_str().unwrap_or("axle").to_string();
            if tool == Tool::Motor && existing.is_none() {
                note.push_str(": parked, it holds still; run it with < or > in the Motors panel");
            }
            Ok(Done { note, select: Some(part) })
        }
        Tool::Fix => {
            let part = a.part.ok_or_else(|| nothing_here(tool))?;
            let v = connect::fix(app, a.at, Some(part))?;
            let j: Option<Entity> = serde_json::from_value(v["joint"].clone()).ok();
            Ok(Done { note: v["note"].as_str().unwrap_or("fixed").to_string(), select: j })
        }
        Tool::Rope => {
            let point = match a.part {
                Some(e) => RopePoint::On { at: a.snap, body: Some(e) },
                None => RopePoint::At(a.snap),
            };
            let pending = editor::rope_points(app);
            if pending.is_empty() || shift {
                if pending.len() + 1 >= MAX_ROPE_POINTS {
                    return Err(ApiError::invalid(format!("rope: at most {MAX_ROPE_POINTS} points")).hint("click where it ends"));
                }
                editor::push_rope_point(app, point);
                let n = pending.len() + 1;
                let note = if n == 1 {
                    "rope: now click where it ends (Shift+click: a point it runs over first)".to_string()
                } else {
                    format!("rope: over {} {}; click where it ends", n - 1, if n == 2 { "point" } else { "points" })
                };
                return Ok(Done { note, select: None });
            }
            let v = connect::rope(app, pending[0], point, &pending[1..], 0.0)?;
            editor::clear_rope_points(app);
            let e: Option<Entity> = serde_json::from_value(v["cable"].clone()).ok();
            Ok(Done { note: v["note"].as_str().unwrap_or("rope").to_string(), select: e })
        }
    }
}

/// The JSON the editor reports for the rope being laid.
pub fn rope_json(points: &[RopePoint]) -> Value {
    json!(points.iter().map(|p| p.at()).collect::<Vec<_>>())
}
