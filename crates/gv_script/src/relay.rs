//! The relay: who else hears a signal sent to an entity. A game sets one hook on the app
//! ([`set_relay`]; there is none by default); for every signal delivered to scripts it names extra
//! receivers, script entities that hear the signal as the target's own script does, right after
//! it, in the same cascade round. Docs: docs/systems/scripting.md, "The relay".
use crate::component::Script;
use gv_core::{App, Entity, Signal};
use serde_json::{Map, Value};
use std::rc::Rc;

/// The hook: extra receivers of `signal` (sent to `signal.entity`). It must answer from the
/// simulation state only (components, resources): what it answers changes the simulation.
pub type RelayFn = dyn Fn(&App, &Signal) -> Vec<Entity>;

/// The relay hook of an app: a runtime resource, never state. A restore keeps it.
#[derive(Clone)]
pub struct Relay(Rc<RelayFn>);

/// Set the app's relay (replacing the one it had). See the module docs.
pub fn set_relay(app: &mut App, hook: impl Fn(&App, &Signal) -> Vec<Entity> + 'static) {
    app.world.insert_runtime(Relay(Rc::new(hook)));
}

/// Take the app's relay away; true when it had one.
pub fn clear_relay(app: &mut App) -> bool {
    app.world.take_runtime::<Relay>().is_some()
}

/// The extra receivers of `sig`: what the relay names, in entity order, each once, without the
/// target itself (it heard the signal already), the dead and those without a script.
pub(crate) fn receivers(app: &App, sig: &Signal) -> Vec<Entity> {
    let Some(relay) = app.world.runtime::<Relay>().map(|r| r.0.clone()) else { return Vec::new() };
    let mut out = relay(app, sig);
    out.retain(|&e| e != sig.entity && app.world.is_alive(e) && app.world.has::<Script>(e));
    out.sort();
    out.dedup();
    out
}

/// What a receiver hears: the signal's data plus `member`, the entity the signal was sent to.
/// An object gets the field unless it names a `member` of its own (not null), which it keeps:
/// a signal about a member sent to a machine's root (`member_added {member}`) says which one.
/// `null` becomes `{member}`, any other value `{member, value}`.
pub(crate) fn with_member(data: &Value, target: Entity) -> Value {
    let member = Value::String(target.to_string());
    match data {
        Value::Object(m) => {
            let mut m = m.clone();
            if m.get("member").is_none_or(Value::is_null) {
                m.insert("member".into(), member);
            }
            Value::Object(m)
        }
        Value::Null => Value::Object(Map::from_iter([("member".to_string(), member)])),
        other => Value::Object(Map::from_iter([("member".to_string(), member), ("value".to_string(), other.clone())])),
    }
}
