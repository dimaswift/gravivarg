//! The relay (`gv_script::set_relay`): extra receivers of a signal sent to an entity hear it
//! after the target's own script, with `member`. Runs natively and under node.
mod common;
use common::*;
use gv_core::{App, Entity, Name, Signal, json};
use gv_script::{Settings, clear_relay, set_relay};
use serde_json::Value;
use std::borrow::Cow;

/// Writes who heard what into the name of the `log` entity (in the order they heard it), and
/// what it heard into its vars.
const LISTENER: &str = r#"
function on_ping(self, data)
    local g = gv.call("entity.get", {entity = self.vars.log, components = {"core.Name"}})
    gv.call("entity.set", {entity = self.vars.log, components = {["core.Name"] = g.components["core.Name"] .. " " .. self.entity}})
    self.vars.pings = (self.vars.pings or 0) + 1
    self.vars.member = data and data.member
    self.vars.n = data and data.n
    self.vars.value = data and data.value
end
function on_signal(self, name, data)
    self.vars.other = name
    self.vars.member = data and data.member
end
"#;

/// Never returns: the hook budget kills it.
const RUNAWAY: &str = "function on_ping(self, data) while true do end end";

struct World {
    log: Entity,
    target: Entity,
    b: Entity,
    c: Entity,
    plain: Entity,
    gone: Entity,
}

fn world(app: &mut App) -> World {
    put(app, "test:/listener.lua", LISTENER);
    put(app, "test:/runaway.lua", RUNAWAY);
    let log = app.world.spawn_named("log");
    let vars = json!({"log": log.to_string()});
    let target = spawn(app, "test:/listener.lua", vars.clone());
    let b = spawn(app, "test:/listener.lua", vars.clone());
    let c = spawn(app, "test:/listener.lua", vars);
    let plain = app.world.spawn_named("no script");
    let gone = app.world.spawn();
    app.world.despawn(gone);
    World { log, target, b, c, plain, gone }
}

fn heard(app: &App, w: &World) -> String {
    app.world.get::<Name>(w.log).unwrap().0.clone()
}

/// The relay of a machine: a signal to the target also goes to its members (listed out of
/// order, twice, with the target itself, a dead entity and one without a script).
fn relay_members(app: &mut App, w: &World) {
    let (target, b, c, plain, gone) = (w.target, w.b, w.c, w.plain, w.gone);
    set_relay(app, move |_, sig| if sig.entity == target { vec![c, b, target, gone, plain, b] } else { Vec::new() });
}

fn signal(app: &mut App, e: Entity, name: &str, data: Value) -> Value {
    app.call("script.signal", json!({"entity": e, "name": name, "data": data})).unwrap()
}

#[test]
fn members_hear_after_the_target_in_entity_order_with_member() {
    let mut app = app();
    let w = world(&mut app);
    relay_members(&mut app, &w);
    let r = signal(&mut app, w.target, "ping", json!({"n": 7}));
    assert_eq!(r["delivered"], 1, "one signal, heard by three scripts: {r}");
    assert_eq!(heard(&app, &w), format!("log {} {} {}", w.target, w.b, w.c));
    // The target hears the data as sent; each member with `member`, the target.
    assert_eq!(vars(&app, w.target)["n"], 7);
    assert!(vars(&app, w.target).get("member").is_none());
    for m in [w.b, w.c] {
        assert_eq!(vars(&app, m)["member"], json!(w.target.to_string()));
        assert_eq!(vars(&app, m)["n"], 7);
    }
    // Data that is not an object: `{member, value}`; none: `{member}`.
    signal(&mut app, w.target, "ping", json!(5));
    assert_eq!(vars(&app, w.c)["value"], 5);
    assert_eq!(vars(&app, w.c)["member"], json!(w.target.to_string()));
    signal(&mut app, w.target, "ping", Value::Null);
    assert_eq!((vars(&app, w.c)["pings"].clone(), vars(&app, w.c).get("value").cloned()), (json!(3), None));
    // A signal without its own handler reaches on_signal, as at the target.
    signal(&mut app, w.target, "hello", json!({}));
    assert_eq!(vars(&app, w.b)["other"], "hello");
    // A signal to a member is not relayed (the relay names nobody for it).
    signal(&mut app, w.b, "ping", json!({"n": 1}));
    assert_eq!(vars(&app, w.c)["pings"], 3);
}

/// Data that names its own `member` keeps it: a signal about a member sent to the machine's
/// root (`member_added {member}`) tells the receivers which member, not the root.
#[test]
fn data_with_its_own_member_keeps_it() {
    let mut app = app();
    let w = world(&mut app);
    relay_members(&mut app, &w);
    signal(&mut app, w.target, "ping", json!({"n": 2, "member": w.plain.to_string()}));
    for m in [w.b, w.c] {
        assert_eq!(vars(&app, m)["member"], json!(w.plain.to_string()), "{m}");
        assert_eq!(vars(&app, m)["n"], 2);
    }
    // A `member` that is null is no member: the target goes in.
    signal(&mut app, w.target, "ping", json!({"n": 3, "member": null}));
    assert_eq!(vars(&app, w.c)["member"], json!(w.target.to_string()));
}

/// The members hear in the same cascade round as the target: with one round a tick, a relay
/// that sent signals of its own would lose them; inside a tick it is the same.
#[test]
fn members_hear_in_the_same_round_also_inside_a_tick() {
    let mut app = app();
    let w = world(&mut app);
    relay_members(&mut app, &w);
    app.world.resource_mut::<Settings>().max_signal_rounds = 1;
    let target = w.target;
    app.add_system(gv_core::Stage::Tick, "test.poke", 500, move |app| {
        if app.world.tick == 2 {
            app.send_event(Signal { entity: target, name: Cow::Borrowed("ping"), data: json!({"n": 2}) });
        }
    });
    app.step(4);
    assert_eq!(heard(&app, &w), format!("log {} {} {}", w.target, w.b, w.c));
    assert_eq!(vars(&app, w.c)["n"], 2);
    let stats = app.call("script.stats", json!({})).unwrap();
    assert_eq!(stats["dropped_signals"], 0, "{stats}");
}

/// A member's hook has the target's budget and fails as the target's would: it is disabled with
/// the error, recorded with its entity; the others still hear.
#[test]
fn a_failing_member_is_disabled_like_a_target_and_the_rest_hear() {
    let mut app = app();
    let w = world(&mut app);
    app.world.insert(w.b, gv_script::Script::new("test:/runaway.lua"));
    app.world.resource_mut::<Settings>().hook_budget = 10_000;
    relay_members(&mut app, &w);
    signal(&mut app, w.target, "ping", json!({"n": 1}));
    assert_eq!(heard(&app, &w), format!("log {} {}", w.target, w.c), "c heard after b failed");
    let s = script(&app, w.b);
    assert!(!s.enabled && s.error.as_deref().is_some_and(|e| !e.is_empty()), "{s:?}");
    let errs = errors(&mut app);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0]["entity"], json!(w.b.to_string()));
    assert_eq!(errs[0]["hook"], "on_ping");
    assert!(app.last_panic.is_none(), "a budget kill is no fault");
    assert!(script(&app, w.target).enabled && script(&app, w.c).enabled);
}

/// Without a relay nothing changes: a relay that names nobody, one taken away again and none
/// give the same state, and nobody but the target hears.
#[test]
fn without_a_relay_nothing_changes() {
    let run = |how: u8| {
        let mut app = app();
        let w = world(&mut app);
        match how {
            1 => set_relay(&mut app, |_, _| Vec::new()),
            2 => {
                relay_members(&mut app, &w);
                assert!(clear_relay(&mut app));
            }
            _ => {}
        }
        signal(&mut app, w.target, "ping", json!({"n": 1}));
        app.step(3);
        assert_eq!(heard(&app, &w), format!("log {}", w.target));
        app.state_hash_hex()
    };
    let none = run(0);
    assert_eq!(run(1), none);
    assert_eq!(run(2), none);
}

/// The relay is runtime: a restore keeps it, and the world steps the same way again.
#[test]
fn a_restore_keeps_the_relay_and_the_same_steps_follow() {
    let mut app = app();
    let w = world(&mut app);
    relay_members(&mut app, &w);
    let target = w.target;
    app.add_system(gv_core::Stage::Tick, "test.poke", 500, move |app| {
        if app.world.tick % 3 == 0 {
            app.send_event(Signal { entity: target, name: Cow::Borrowed("ping"), data: json!({"n": app.world.tick}) });
        }
    });
    app.call("snapshot.save", json!({"slot": "s"})).unwrap();
    app.step(10);
    let (first, log) = (app.state_hash_hex(), heard(&app, &w));
    assert_eq!(vars(&app, w.c)["pings"], 4, "ticks 0, 3, 6 and 9: {log}");
    app.call("snapshot.load", json!({"slot": "s"})).unwrap();
    app.step(10);
    assert_eq!(app.state_hash_hex(), first);
    assert_eq!(heard(&app, &w), log);
}
