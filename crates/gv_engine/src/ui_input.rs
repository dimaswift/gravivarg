//! Platform events for the UI (gv_ui) and the game: the UI sees every event; the game does not
//! see what the UI takes (presses and wheel over a UI window, keys while a field is edited).
//!
//! Releases always reach the game, so a key or button it saw go down is never stuck; the game
//! ignores the release of one it never saw. A touch that began on the UI stays the UI's until
//! it ends (the game would otherwise see a touch appear mid-drag).
//!
//! Host tools (an editor acting on the scene between ticks, while the simulation is paused)
//! read what the UI left in [`SceneInput`]; while one claims the scene, the game's input gets no
//! presses from it.
use crate::input;
use gv_core::App;
use gv_platform::{InputEvent, TouchPhase};
use gv_ui::{Capture, MouseButton, UiInput};
use std::collections::{BTreeSet, VecDeque};

/// Most events [`SceneInput`] keeps for a host tool that has not read them (the oldest go).
pub const MAX_SCENE_EVENTS: usize = 256;

/// The scene's pointer and keyboard events as host tools see them: every one the UI did not
/// take, in order (host state, never saved).
#[derive(Default)]
pub struct SceneInput {
    /// Events since the last [`take_scene_events`].
    pub events: VecDeque<InputEvent>,
    /// While true the game's input gets no presses from the scene (mouse buttons, wheel, keys,
    /// text, new touches): a host tool has them. Releases and pointer moves still reach it.
    pub claimed: bool,
}

/// The scene events since the last call (see [`SceneInput`]).
pub fn take_scene_events(app: &App) -> Vec<InputEvent> {
    app.world.runtime_mut::<SceneInput>().map(|mut s| s.events.drain(..).collect()).unwrap_or_default()
}

/// Claim the scene's presses for a host tool (true) or give them back to the game (false).
pub fn claim_scene(app: &mut App, on: bool) {
    app.world.runtime_or_default::<SceneInput>().claimed = on;
}

/// Whether the scene's presses go to a host tool now.
pub fn scene_claimed(app: &App) -> bool {
    app.world.runtime::<SceneInput>().is_some_and(|s| s.claimed)
}

fn scene_event(ev: &InputEvent) -> bool {
    matches!(
        ev,
        InputEvent::MouseMove { .. }
            | InputEvent::MouseDown { .. }
            | InputEvent::MouseUp { .. }
            | InputEvent::MouseWheel { .. }
            | InputEvent::MouseLeave
            | InputEvent::KeyDown { .. }
            | InputEvent::KeyUp { .. }
            | InputEvent::Char { .. }
            | InputEvent::Touch { .. }
    )
}

/// A press: what a claimed scene keeps from the game.
fn press(ev: &InputEvent) -> bool {
    matches!(
        ev,
        InputEvent::MouseDown { .. }
            | InputEvent::MouseWheel { .. }
            | InputEvent::KeyDown { .. }
            | InputEvent::Char { .. }
            | InputEvent::Touch { phase: TouchPhase::Began, .. }
    )
}

/// Touches that began on the UI (host state; never saved).
#[derive(Default)]
pub struct UiTouches(pub BTreeSet<u64>);

fn button(b: gv_platform::MouseButton) -> MouseButton {
    match b {
        gv_platform::MouseButton::Left => MouseButton::Left,
        gv_platform::MouseButton::Right => MouseButton::Right,
        gv_platform::MouseButton::Middle => MouseButton::Middle,
    }
}

/// The UI events for one platform event. `dpi` turns framebuffer pixels into points.
pub fn to_ui(ev: &InputEvent, dpi: f32) -> Vec<UiInput> {
    let dpi = if dpi.is_finite() && dpi > 0.05 { dpi } else { 1.0 };
    let pt = |p: &[f32; 2]| [p[0] / dpi, p[1] / dpi];
    match ev {
        InputEvent::MouseMove { pos, .. } => vec![UiInput::MouseMove { pos: pt(pos) }],
        InputEvent::MouseDown { button: b, pos, .. } => {
            vec![UiInput::MouseMove { pos: pt(pos) }, UiInput::MouseButton { button: button(*b), down: true }]
        }
        InputEvent::MouseUp { button: b, pos, .. } => {
            vec![UiInput::MouseMove { pos: pt(pos) }, UiInput::MouseButton { button: button(*b), down: false }]
        }
        InputEvent::MouseWheel { delta, pos, .. } => vec![UiInput::MouseMove { pos: pt(pos) }, UiInput::Wheel { delta: *delta }],
        InputEvent::MouseLeave => vec![UiInput::MouseLeave],
        InputEvent::KeyDown { key, .. } => vec![UiInput::Key { key: key.name().to_string(), down: true }],
        InputEvent::KeyUp { key, .. } => vec![UiInput::Key { key: key.name().to_string(), down: false }],
        InputEvent::Char { ch } => vec![UiInput::Text { text: ch.to_string() }],
        InputEvent::Focused => vec![UiInput::Focus { focused: true }],
        InputEvent::Unfocused | InputEvent::Iconified | InputEvent::Suspended | InputEvent::VisibilityChanged { visible: false } => {
            vec![UiInput::Focus { focused: false }]
        }
        // the first touch that changed is the UI's pointer
        InputEvent::Touch { phase, touches } => {
            let Some(t) = touches.iter().find(|t| t.changed) else { return Vec::new() };
            let mut v = vec![UiInput::MouseMove { pos: pt(&t.pos) }];
            match phase {
                TouchPhase::Began => v.push(UiInput::MouseButton { button: MouseButton::Left, down: true }),
                TouchPhase::Moved => {}
                TouchPhase::Ended | TouchPhase::Cancelled => v.push(UiInput::MouseButton { button: MouseButton::Left, down: false }),
            }
            v
        }
        _ => Vec::new(),
    }
}

/// The event the game sees, or None when the UI takes it all. `owned` are the touches that
/// began on the UI (updated here).
pub fn for_game(ev: &InputEvent, cap: Capture, owned: &mut BTreeSet<u64>) -> Option<InputEvent> {
    match ev {
        InputEvent::MouseDown { .. } | InputEvent::MouseWheel { .. } if cap.mouse => None,
        InputEvent::KeyDown { .. } | InputEvent::Char { .. } if cap.keyboard => None,
        InputEvent::Touch { phase, touches } => {
            if *phase == TouchPhase::Began && cap.mouse {
                owned.extend(touches.iter().filter(|t| t.changed).map(|t| t.id));
            }
            let ended = matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled);
            let kept: Vec<_> = touches.iter().filter(|t| !owned.contains(&t.id)).copied().collect();
            if ended {
                for t in touches.iter().filter(|t| t.changed) {
                    owned.remove(&t.id);
                }
            }
            if kept.iter().any(|t| t.changed) { Some(InputEvent::Touch { phase: *phase, touches: kept }) } else { None }
        }
        _ => Some(ev.clone()),
    }
}

/// Feed one platform event to the UI and (what the UI leaves) to the game's input.
pub fn platform_event(app: &mut App, ev: &InputEvent, dpi: f32) {
    for e in to_ui(ev, dpi) {
        gv_ui::push_input(app, e);
    }
    if let InputEvent::ClipboardPasted { text } = ev {
        gv_ui::set_clipboard(app, text.clone());
    }
    let cap = gv_ui::capture(app);
    let game = {
        let mut owned = app.world.runtime_or_default::<UiTouches>();
        for_game(ev, cap, &mut owned.0)
    };
    let Some(ev) = game else { return };
    let claimed = {
        let mut scene = app.world.runtime_or_default::<SceneInput>();
        if scene_event(&ev) {
            if scene.events.len() >= MAX_SCENE_EVENTS {
                scene.events.pop_front();
            }
            scene.events.push_back(ev.clone());
        }
        scene.claimed
    };
    if !(claimed && press(&ev)) {
        input::queue_platform_event(app, &ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gv_platform::{Key, Modifiers as Mods, TouchPoint};

    fn down(pos: [f32; 2]) -> InputEvent {
        InputEvent::MouseDown { button: gv_platform::MouseButton::Left, pos, norm: [0.5, 0.5], mods: Mods::default() }
    }

    #[test]
    fn positions_become_points() {
        let ui = to_ui(&down([200.0, 100.0]), 2.0);
        assert_eq!(ui[0], UiInput::MouseMove { pos: [100.0, 50.0] });
        assert_eq!(ui[1], UiInput::MouseButton { button: MouseButton::Left, down: true });
        // a broken dpi is taken as 1
        assert_eq!(to_ui(&down([8.0, 4.0]), f32::NAN)[0], UiInput::MouseMove { pos: [8.0, 4.0] });
        let k = InputEvent::KeyDown { key: Key::Enter, repeat: false, mods: Mods::default() };
        assert_eq!(to_ui(&k, 1.0), vec![UiInput::Key { key: "enter".into(), down: true }]);
    }

    #[test]
    fn the_ui_takes_presses_and_typing_but_never_releases() {
        let none = Capture::default();
        let mouse = Capture { mouse: true, ..Default::default() };
        let keys = Capture { keyboard: true, text: true, ..Default::default() };
        let mut owned = BTreeSet::new();
        assert!(for_game(&down([1.0, 1.0]), none, &mut owned).is_some());
        assert!(for_game(&down([1.0, 1.0]), mouse, &mut owned).is_none());
        let up = InputEvent::MouseUp { button: gv_platform::MouseButton::Left, pos: [0.0; 2], norm: [0.0; 2], mods: Mods::default() };
        assert!(for_game(&up, mouse, &mut owned).is_some());
        let mv = InputEvent::MouseMove { pos: [0.0; 2], norm: [0.0; 2], delta: [1.0, 0.0] };
        assert!(for_game(&mv, mouse, &mut owned).is_some(), "the game still sees the pointer move");
        let kd = InputEvent::KeyDown { key: Key::W, repeat: false, mods: Mods::default() };
        let ku = InputEvent::KeyUp { key: Key::W, mods: Mods::default() };
        assert!(for_game(&kd, mouse, &mut owned).is_some(), "the mouse over a window does not take keys");
        assert!(for_game(&kd, keys, &mut owned).is_none());
        assert!(for_game(&InputEvent::Char { ch: 'w' }, keys, &mut owned).is_none());
        assert!(for_game(&ku, keys, &mut owned).is_some());
    }

    #[test]
    fn a_claimed_scene_keeps_presses_from_the_game_but_not_releases() {
        let mut app = App::new();
        app.add_plugin(gv_ui::UiPlugin { backend: gv_ui::BackendKind::None });
        let up = InputEvent::MouseUp { button: gv_platform::MouseButton::Left, pos: [0.0; 2], norm: [0.2, 0.2], mods: Mods::default() };
        let queued = |app: &App| app.world.runtime::<input::InputQueue>().map_or(0, |q| q.events.len());
        // a claim made before any input holds (no events have arrived to make the queue)
        claim_scene(&mut app, true);
        assert!(scene_claimed(&app));
        claim_scene(&mut app, false);
        platform_event(&mut app, &down([10.0, 10.0]), 1.0);
        assert_eq!(queued(&app), 2, "move + press reach the game");
        assert_eq!(take_scene_events(&app).len(), 1, "and the host tools");
        claim_scene(&mut app, true);
        assert!(scene_claimed(&app));
        platform_event(&mut app, &down([10.0, 10.0]), 1.0);
        platform_event(&mut app, &InputEvent::Char { ch: 'x' }, 1.0);
        assert_eq!(queued(&app), 2, "a claimed scene keeps presses from the game");
        platform_event(&mut app, &up, 1.0);
        assert_eq!(queued(&app), 4, "the release still goes (move + up)");
        assert_eq!(take_scene_events(&app).len(), 3);
        for _ in 0..MAX_SCENE_EVENTS + 10 {
            platform_event(&mut app, &InputEvent::MouseMove { pos: [1.0; 2], norm: [0.1; 2], delta: [1.0, 0.0] }, 1.0);
        }
        assert_eq!(take_scene_events(&app).len(), MAX_SCENE_EVENTS, "an unread queue keeps the newest");
    }

    #[test]
    fn a_touch_that_began_on_the_ui_stays_there() {
        let t = |id, changed| TouchPoint { id, pos: [10.0, 10.0], norm: [0.1, 0.1], changed };
        let ev = |phase, touches| InputEvent::Touch { phase, touches };
        let mouse = Capture { mouse: true, ..Default::default() };
        let mut owned = BTreeSet::new();
        assert!(for_game(&ev(TouchPhase::Began, vec![t(1, true)]), mouse, &mut owned).is_none());
        // the UI no longer wants the pointer, but touch 1 is still its own
        assert!(for_game(&ev(TouchPhase::Moved, vec![t(1, true)]), Capture::default(), &mut owned).is_none());
        // a second finger on the scene goes to the game, without the first
        let g = for_game(&ev(TouchPhase::Began, vec![t(1, false), t(2, true)]), Capture::default(), &mut owned).unwrap();
        assert_eq!(g, ev(TouchPhase::Began, vec![t(2, true)]));
        assert!(for_game(&ev(TouchPhase::Ended, vec![t(1, true)]), Capture::default(), &mut owned).is_none());
        assert!(owned.is_empty());
        assert!(
            for_game(&ev(TouchPhase::Moved, vec![t(1, true)]), Capture::default(), &mut owned).is_some(),
            "a new touch 1 is the game's"
        );
    }
}
