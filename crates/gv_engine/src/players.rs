//! Per-player input (`input.Players`): the input a multiplayer game reads.
//!
//! `input.State` is one machine's devices (keyboard, mouse, touches). A game with several
//! players reads [`Players`] instead: for every player id a cursor in world metres, the named
//! controls it holds (with this tick's press/release edges) and this tick's one-shot actions.
//! It is folded by the same `input.apply` system at the same tick boundary, from two sources:
//!
//! - [`PlayerChange`]s queued for a player: the `input.player` API (agents, tests, a network
//!   layer feeding remote players) and [`queue_player`];
//! - the local devices, through the game's **binder** ([`set_player_binder`]): a pure function
//!   of the world and this tick's `input.State` that returns the local player's changes (which
//!   key is "grab", where the cursor is on the player's plane).
//!
//! Simulation code reads only `input.Players`, so it never sees whose mouse a cursor came from.
//! The resource is serialized (snapshots, state hash) and recorded per tick next to the device
//! state, so a replay reproduces every player bit-exactly. A change list is plain data
//! (`Serialize`): what an input-sync netcode sends per tick.
use crate::input::InputState;
use gv_core::{ApiError, App, Deserialize, JsonSchema, Resource, Serialize, World, json};
use std::collections::BTreeMap;

/// Players at most (ids are free-form u32; this bounds the state).
pub const MAX_PLAYERS: usize = 64;
/// Controls one player holds at most.
pub const MAX_HELD: usize = 32;
/// Actions per player and tick at most.
pub const MAX_ACTIONS: usize = 32;
/// Longest control / action name.
pub const MAX_NAME: usize = 32;
/// Longest action text.
pub const MAX_TEXT: usize = 64;

fn zero() -> f32 {
    0.0
}

/// A one-shot command of a player, valid for one tick ("hop" with value 1, "spawn" with text
/// "gear").
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct PlayerAction {
    /// Action name: lowercase letters, digits and `_` (at most 32 characters).
    pub name: String,
    /// Amount or direction (default 0), e.g. +1 / -1.
    #[serde(default = "zero")]
    pub value: f32,
    /// Text argument (default ""; at most 64 characters), e.g. what to spawn.
    #[serde(default)]
    pub text: String,
}

/// One player's input this tick.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct PlayerInput {
    /// Cursor in world metres on the player's plane.
    pub cursor: [f32; 2],
    /// Controls held, sorted by name.
    pub held: Vec<String>,
    /// Controls that went down this tick (sorted).
    pub pressed: Vec<String>,
    /// Controls that went up this tick (sorted).
    pub released: Vec<String>,
    /// One-shot actions of this tick, in arrival order.
    pub actions: Vec<PlayerAction>,
}

impl PlayerInput {
    /// Is `control` held this tick?
    pub fn is_held(&self, control: &str) -> bool {
        self.held.binary_search_by(|k| k.as_str().cmp(control)).is_ok()
    }
    /// Did `control` go down this tick? (True for a tap too: pressed and released in one tick.)
    pub fn just_pressed(&self, control: &str) -> bool {
        self.pressed.iter().any(|k| k == control)
    }
    /// Did `control` go up this tick?
    pub fn just_released(&self, control: &str) -> bool {
        self.released.iter().any(|k| k == control)
    }
    /// This tick's actions called `name`, in arrival order.
    pub fn actions_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a PlayerAction> + 'a {
        self.actions.iter().filter(move |a| a.name == name)
    }
}

/// `input.Players`: every player's input this tick, by player id. Written only by the
/// `input.apply` system.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Players {
    /// Player id → input. A player appears with its first change and stays until it leaves.
    pub players: BTreeMap<u32, PlayerInput>,
}

impl Resource for Players {
    const NAME: &'static str = "input.Players";
}

impl Players {
    pub fn get(&self, player: u32) -> Option<&PlayerInput> {
        self.players.get(&player)
    }
}

/// One change to a player's input, applied at the next tick.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PlayerChange {
    /// Move the cursor (world metres).
    Cursor([f32; 2]),
    /// A control goes down.
    Down(String),
    /// A control goes up.
    Up(String),
    /// A one-shot action.
    Action(PlayerAction),
    /// The player leaves: its entry is removed.
    Leave,
}

impl PlayerChange {
    /// Ends something (never dropped from a full queue: a lost release leaves a control stuck).
    pub fn is_release(&self) -> bool {
        matches!(self, PlayerChange::Up(_) | PlayerChange::Leave)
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

/// The players of the next tick when nothing happens: this tick's edges and actions are over.
/// Replay installs this for ticks without a recorded frame; the recorder stores a frame exactly
/// when the live state differs from it.
pub fn advance(p: &Players) -> Players {
    let mut next = p.clone();
    for pl in next.players.values_mut() {
        pl.pressed.clear();
        pl.released.clear();
        pl.actions.clear();
    }
    next
}

/// Is `name` a well-formed control / action name?
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && name.as_bytes()[0].is_ascii_lowercase()
}

fn valid_action(a: &PlayerAction) -> bool {
    valid_name(&a.name) && a.value.is_finite() && a.text.chars().count() <= MAX_TEXT && !a.text.chars().any(char::is_control)
}

/// Apply `changes` in order (edges accumulate on top of what `players` already holds for this
/// tick: call [`advance`] first at a tick boundary). Malformed or over-limit changes are
/// skipped, so the state stays bounded whatever a binder or a peer sends; returns how many.
pub fn apply_changes(players: &mut Players, changes: impl IntoIterator<Item = (u32, PlayerChange)>) -> usize {
    let mut skipped = 0;
    for (id, change) in changes {
        if matches!(change, PlayerChange::Leave) {
            players.players.remove(&id);
            continue;
        }
        if !players.players.contains_key(&id) && players.players.len() >= MAX_PLAYERS {
            skipped += 1;
            continue;
        }
        let ok = match &change {
            PlayerChange::Cursor(c) => c.iter().all(|v| v.is_finite()),
            PlayerChange::Down(k) | PlayerChange::Up(k) => valid_name(k),
            PlayerChange::Action(a) => valid_action(a),
            PlayerChange::Leave => true,
        };
        if !ok {
            skipped += 1;
            continue;
        }
        let pl = players.players.entry(id).or_default();
        match change {
            PlayerChange::Cursor(c) => pl.cursor = c,
            PlayerChange::Down(k) => {
                if pl.is_held(&k) {
                    // already down
                } else if pl.held.len() >= MAX_HELD {
                    skipped += 1;
                } else {
                    insert_sorted(&mut pl.held, &k);
                    insert_sorted(&mut pl.pressed, &k);
                }
            }
            PlayerChange::Up(k) => {
                if remove_sorted(&mut pl.held, &k) {
                    insert_sorted(&mut pl.released, &k);
                }
            }
            PlayerChange::Action(a) => {
                if pl.actions.len() >= MAX_ACTIONS {
                    skipped += 1;
                } else {
                    pl.actions.push(a);
                }
            }
            PlayerChange::Leave => {}
        }
    }
    skipped
}

/// Maps the local devices to the local player's changes for one tick. Runs inside
/// `input.apply`, after this tick's `input.State` is known, and its result is simulation
/// state: it must be a deterministic function of `world` (as the previous tick left it), the
/// device state and the player id (no wall clock, no interpolated values, `libm` for
/// transcendental functions). Emit `Down`/`Up` on the device's press/release **edges**, so
/// controls driven through `input.player` are left alone while the devices are idle.
pub type PlayerBinder = Box<dyn Fn(&World, &InputState, u32) -> Vec<PlayerChange>>;

/// Runtime (not simulation state): which player the local devices drive, the game's binder and
/// the control / action names it declared.
pub struct PlayerBinding {
    /// The player the local devices drive (default 1).
    pub local: u32,
    pub binder: Option<PlayerBinder>,
    /// Declared controls: (name, what it does). Empty = any well-formed name is accepted.
    pub controls: Vec<(String, String)>,
    /// Declared actions: (name, what it does).
    pub actions: Vec<(String, String)>,
}

impl Default for PlayerBinding {
    fn default() -> Self {
        PlayerBinding { local: 1, binder: None, controls: Vec::new(), actions: Vec::new() }
    }
}

/// Install the game's device → local player mapping (see [`PlayerBinder`]).
pub fn set_player_binder(app: &mut App, binder: PlayerBinder) {
    app.world.runtime_or_default::<PlayerBinding>().binder = Some(binder);
}

/// Choose which player the local devices drive (default 1).
pub fn set_local_player(app: &mut App, player: u32) {
    app.world.runtime_or_default::<PlayerBinding>().local = player;
}

/// Declare the game's control and action names with one line of help each. `input.player`
/// then refuses unknown names (with the closest ones) and `input.state` lists them.
pub fn declare_player_controls(app: &mut App, controls: &[(&str, &str)], actions: &[(&str, &str)]) {
    let mut guard = app.world.runtime_or_default::<PlayerBinding>();
    let b = &mut *guard;
    for (list, new) in [(&mut b.controls, controls), (&mut b.actions, actions)] {
        for (name, help) in new {
            debug_assert!(valid_name(name), "player control/action name '{name}' is not [a-z][a-z0-9_]*");
            match list.iter_mut().find(|(n, _)| n == name) {
                Some(slot) => slot.1 = help.to_string(),
                None => list.push((name.to_string(), help.to_string())),
            }
        }
        list.sort();
    }
}

/// Queue one change for `player`, applied at the next tick; false if the input queue was full
/// and it was dropped (releases and leaves are never dropped).
pub fn queue_player(app: &mut App, player: u32, change: PlayerChange) -> bool {
    crate::input::queue(app, crate::input::PendingInput::Player(player, change))
}

/// The local player's changes for this tick from the binder (none without one).
pub(crate) fn bound_changes(world: &World, device: &InputState) -> Vec<(u32, PlayerChange)> {
    let Some(b) = world.runtime::<PlayerBinding>() else { return Vec::new() };
    let Some(binder) = b.binder.as_ref() else { return Vec::new() };
    let local = b.local;
    binder(world, device, local).into_iter().map(|c| (local, c)).collect()
}

// ------------------------------------------------------------------------------------------ API

fn one() -> u32 {
    1
}

/// input.player params.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlayerParams {
    /// Player id (default 1). Every id is its own player: cursor, controls, actions.
    #[serde(default = "one")]
    pub player: u32,
    /// Move the cursor: world [x, y] in metres.
    #[serde(default)]
    pub cursor: Option<[f32; 2]>,
    /// Controls to hold from the next tick until released.
    #[serde(default)]
    pub press: Vec<String>,
    /// Controls to release at the next tick.
    #[serde(default)]
    pub release: Vec<String>,
    /// Controls to press and release within the next tick (the game sees the press edge).
    #[serde(default)]
    pub tap: Vec<String>,
    /// One-shot actions for the next tick, e.g. [{"name": "hop", "value": 1}].
    #[serde(default)]
    pub actions: Vec<PlayerAction>,
    /// Remove the player (after the other changes of this call).
    #[serde(default)]
    pub leave: bool,
}

fn check_name(kind: &str, name: &str, declared: &[(String, String)]) -> Result<(), ApiError> {
    if !valid_name(name) {
        return Err(ApiError::invalid(format!("{kind} name '{name}' is not valid"))
            .hint(format!("names are lowercase letters, digits and '_' starting with a letter, at most {MAX_NAME} characters")));
    }
    if !declared.is_empty() && !declared.iter().any(|(n, _)| n == name) {
        let names: Vec<&str> = declared.iter().map(|(n, _)| n.as_str()).collect();
        return Err(ApiError::invalid(format!("unknown {kind} '{name}'"))
            .with("similar", json!(gv_core::registry::similar(name, names.iter().copied())))
            .with(&format!("{kind}s"), json!(declared.iter().map(|(n, h)| json!({"name": n, "help": h})).collect::<Vec<_>>()))
            .hint(format!("this game's {kind}s: {}", names.join(", "))));
    }
    Ok(())
}

/// Validate `p` and turn it into the changes it queues, in order.
pub(crate) fn changes_of(app: &App, p: &PlayerParams) -> Result<Vec<PlayerChange>, ApiError> {
    let binding = app.world.runtime::<PlayerBinding>();
    let none: Vec<(String, String)> = Vec::new();
    let (controls, actions) = binding.as_ref().map_or((&none, &none), |b| (&b.controls, &b.actions));
    let mut out = Vec::new();
    if let Some(c) = p.cursor {
        if !c.iter().all(|v| v.is_finite()) {
            return Err(ApiError::invalid("cursor must be finite").hint("world metres, e.g. [0.05, 0.1]"));
        }
        out.push(PlayerChange::Cursor(c));
    }
    for k in p.press.iter().chain(&p.release).chain(&p.tap) {
        check_name("control", k, controls)?;
    }
    for a in &p.actions {
        check_name("action", &a.name, actions)?;
        if !a.value.is_finite() {
            return Err(
                ApiError::invalid(format!("action '{}': value must be finite", a.name)).hint("e.g. {\"name\": \"hop\", \"value\": 1}")
            );
        }
        if a.text.chars().count() > MAX_TEXT || a.text.chars().any(char::is_control) {
            return Err(ApiError::invalid(format!("action '{}': text must be at most {MAX_TEXT} printable characters", a.name))
                .hint("text is a short argument such as a part name"));
        }
    }
    if p.actions.len() > MAX_ACTIONS {
        return Err(ApiError::invalid(format!("{} actions in one call; a player takes at most {MAX_ACTIONS} per tick", p.actions.len()))
            .hint("step the simulation between batches of actions (sim.step)"));
    }
    out.extend(p.press.iter().cloned().map(PlayerChange::Down));
    out.extend(p.release.iter().cloned().map(PlayerChange::Up));
    for k in &p.tap {
        out.push(PlayerChange::Down(k.clone()));
        out.push(PlayerChange::Up(k.clone()));
    }
    out.extend(p.actions.iter().cloned().map(PlayerChange::Action));
    if p.leave {
        out.push(PlayerChange::Leave);
    }
    if out.is_empty() {
        return Err(ApiError::invalid("nothing to change").hint("pass cursor, press, release, tap, actions and/or leave"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(name: &str, value: f32) -> PlayerChange {
        PlayerChange::Action(PlayerAction { name: name.into(), value, text: String::new() })
    }

    #[test]
    fn changes_fold_into_edges_and_actions() {
        let mut p = Players::default();
        apply_changes(
            &mut p,
            vec![
                (2, PlayerChange::Cursor([1.0, 2.0])),
                (2, PlayerChange::Down("grab".into())),
                (2, PlayerChange::Down("grab".into())),
                (1, PlayerChange::Down("fire".into())),
                (1, PlayerChange::Up("fire".into())),
                (2, act("hop", 1.0)),
            ],
        );
        let two = p.get(2).unwrap();
        assert_eq!(two.cursor, [1.0, 2.0]);
        assert!(two.is_held("grab") && two.just_pressed("grab") && two.pressed.len() == 1);
        assert_eq!(two.actions_named("hop").map(|a| a.value).collect::<Vec<_>>(), vec![1.0]);
        // a tap: both edges, not held
        let one = p.get(1).unwrap();
        assert!(!one.is_held("fire") && one.just_pressed("fire") && one.just_released("fire"));
        // the next quiet tick: edges and actions are gone, holds and cursors stay
        let next = advance(&p);
        let two = next.get(2).unwrap();
        assert!(two.is_held("grab") && !two.just_pressed("grab") && two.actions.is_empty());
        assert_eq!(two.cursor, [1.0, 2.0]);
        assert!(next.get(1).unwrap().pressed.is_empty());
        // leaving removes the entry; an Up for a control that is not held is no edge
        let mut p = next;
        apply_changes(&mut p, vec![(2, PlayerChange::Up("jump".into())), (1, PlayerChange::Leave)]);
        assert!(p.get(1).is_none() && p.get(2).unwrap().released.is_empty());
    }

    #[test]
    fn malformed_and_over_limit_changes_are_skipped() {
        let mut p = Players::default();
        let bad = vec![
            (1, PlayerChange::Cursor([f32::NAN, 0.0])),
            (1, PlayerChange::Down("Grab".into())),
            (1, PlayerChange::Down(String::new())),
            (1, PlayerChange::Down("x".repeat(MAX_NAME + 1))),
            (1, act("hop", f32::INFINITY)),
            (1, PlayerChange::Action(PlayerAction { name: "say".into(), value: 0.0, text: "a\nb".into() })),
        ];
        assert_eq!(apply_changes(&mut p, bad), 6);
        assert!(p.players.is_empty(), "nothing valid: no player joined");
        // caps: held controls, actions per tick, players
        let downs = (0..MAX_HELD + 3).map(|i| (1, PlayerChange::Down(format!("c{i}"))));
        assert_eq!(apply_changes(&mut p, downs), 3);
        let acts = (0..MAX_ACTIONS + 2).map(|_| (1, act("hop", 1.0)));
        assert_eq!(apply_changes(&mut p, acts), 2);
        let joins = (2..MAX_PLAYERS as u32 + 5).map(|id| (id, PlayerChange::Cursor([0.0, 0.0])));
        assert_eq!(apply_changes(&mut p, joins), 4);
        assert_eq!(p.players.len(), MAX_PLAYERS);
        // a full table still lets players leave and existing ones act
        assert_eq!(apply_changes(&mut p, vec![(2, PlayerChange::Leave), (999, PlayerChange::Cursor([1.0, 1.0]))]), 0);
        assert!(p.get(999).is_some());
    }

    #[test]
    fn names() {
        for ok in ["grab", "a", "hop_2", "x9"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "Grab", "9x", "_x", "a-b", "a b", "é"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
