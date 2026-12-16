//! The inspector's read-outs (docs/systems/editor.md, "Read-outs"): what `editor.state
//! {inspect: true}` gathers about the selection, for the inspector to bind to.
//!
//! A read-out is a plugin's own reply, asked for by the components the entity has: a body is
//! read with `body.info`, a connector with `joint.info`, a device with `power.info`, a socket or
//! a plug with `dock.info`, a tool with `tool.info`, a watch with `sense.info` ([`READS`]), and
//! what a tool spent on a connector is its `tool.Spent` as it is ([`COMPONENTS`]). Nothing here
//! formats a kind: the panel (packages/core/ui/inspector.ui.json) says how each reply is shown,
//! and an agent reads the same reply from the same method.
//!
//! Read-outs are derived and host-side: they are built by read-only calls between ticks or in a
//! frame, write nothing, and change no state hash. They are built only when asked for (the
//! inspector asks while it is shown: `"inspect": "{state.show.inspector}"`), so a hidden
//! inspector costs nothing; [`Readouts`] counts what was built and the time it took goes to
//! the per-system clock as the span `editor.inspect`.
use crate::build::{self, Anchor, FastenerKind, Part};
use gv_core::{App, Entity, Value, World, json};

/// One read-out: the key it goes under, the components that call for it (any of them), the
/// method whose reply it is and that method's entity parameter.
pub struct Read {
    pub key: &'static str,
    pub when: &'static [&'static str],
    pub method: &'static str,
    pub param: &'static str,
}

/// The read-outs, by the components that call for them. A method that refuses the entity
/// (a plug that is no wire's) gives no read-out.
pub const READS: &[Read] = &[
    Read { key: "body", when: &["body.Body"], method: "body.info", param: "entity" },
    Read { key: "joint", when: &["build.Fastener", "build.Anchor", "build.Cable"], method: "joint.info", param: "joint" },
    Read {
        key: "power",
        when: &["power.Source", "power.Load", "power.Motor", "power.Switch", "power.Port", "power.Wire", "dock.Plug"],
        method: "power.info",
        param: "entity",
    },
    Read { key: "dock", when: &["dock.Plug", "dock.Socket"], method: "dock.info", param: "entity" },
    Read { key: "tool", when: &["tool.Tool"], method: "tool.info", param: "tool" },
    Read { key: "watch", when: &["sense.Watch"], method: "sense.info", param: "entity" },
];

/// Components shown as they are (`entity.get` reads them): the key and the component.
pub const COMPONENTS: &[(&str, &str)] = &[("spent", "tool.Spent")];

/// What is read besides the selection, at most: the pins, sockets and connectors of a part
/// (a bench with more welds shows the first ones by entity, and `more` says how many are left).
pub const MAX_ATTACHED: usize = 16;

/// How many read-out sets were built, and of how many entities (host counters: the test that
/// a hidden inspector costs nothing reads them).
#[derive(Default, Clone, Copy, Debug)]
pub struct Readouts {
    /// `editor.state {inspect: true}` calls that built read-outs.
    pub built: u64,
    /// Entities read in them.
    pub entities: u64,
}

/// The read-outs of `e` itself: `{entity, role, what, <key>: reply...}`.
fn reads_of(app: &mut App, e: Entity, role: &str) -> Value {
    let mut out = json!({"entity": e, "role": role, "what": what_of(&app.world, e)});
    for r in READS {
        if !r.when.iter().any(|c| app.world.has_component_named(e, c).unwrap_or(false)) {
            continue;
        }
        if let Ok(reply) = app.call_read_only(r.method, json!({ r.param: e })) {
            out[r.key] = reply;
        }
    }
    for (key, component) in COMPONENTS {
        if let Ok(v) = app.world.get_json(e, component) {
            out[*key] = v;
        }
    }
    out
}

/// What the editor calls `e`, or "socket" for a socket (no editor thing of its own).
fn what_of(world: &World, e: Entity) -> Option<&'static str> {
    super::what(world, e).or_else(|| world.has::<crate::dock::Socket>(e).then_some("socket"))
}

/// What belongs to part `e` and is read with it: the pins on it or that it turns on, its
/// sockets, and the connectors that hold it (the inspector's rows), each once, by entity.
fn attached(world: &World, e: Entity) -> Vec<(Entity, &'static str)> {
    let mut out: Vec<(Entity, &'static str)> = Vec::new();
    for (pin, a) in world.store::<Anchor>().iter() {
        if a.host == Some(e) || a.lock.as_ref().is_some_and(|l| l.part == e) {
            out.push((pin, "pin"));
        }
    }
    for (s, socket) in world.store::<crate::dock::Socket>().iter() {
        if socket.host == e {
            out.push((s, "socket"));
        }
    }
    for (j, kind, a, b) in build::fasteners(world) {
        if kind != FastenerKind::Link && (a == e || b == e) {
            out.push((j, "fixed"));
        }
    }
    out.sort_unstable_by_key(|(x, _)| *x);
    out.dedup_by_key(|(x, _)| *x);
    out
}

/// `editor.state`'s `inspect` for selection `sel` (its machine when `machine`): `{of, reads,
/// more, member, machine}`. Null when nothing is selected.
pub fn inspect(app: &mut App, sel: Option<Entity>, machine: bool) -> Value {
    let Some(e) = sel else { return Value::Null };
    let started = gv_core::perf::now();
    let mut reads = Vec::new();
    let mut more = 0;
    let mut machine_reads = Value::Null;
    if machine {
        let info = app.call_read_only("machine.info", json!({"entity": e})).unwrap_or(Value::Null);
        let bounds = app.call_read_only("machine.bounds", json!({"entity": e})).unwrap_or(Value::Null);
        let scripts = app
            .call_read_only("machine.members", json!({"entity": e, "with": ["script.Script"]}))
            .map_or(Value::Null, |m| m["members"].clone());
        machine_reads = json!({"info": info, "bounds": bounds, "scripts": scripts});
    } else {
        reads.push(reads_of(app, e, "self"));
        if app.world.has::<Part>(e) {
            let all = attached(&app.world, e);
            more = all.len().saturating_sub(MAX_ATTACHED);
            for (x, role) in all.into_iter().take(MAX_ATTACHED) {
                reads.push(reads_of(app, x, role));
            }
        }
    }
    let member = member_of(&app.world, e);
    let n = reads.len() as u64;
    if let Some(mut c) = app.world.runtime_mut::<Readouts>() {
        c.built += 1;
        c.entities += n;
    }
    app.perf.record_span("editor.inspect", gv_core::perf::now() - started);
    json!({"of": e, "reads": reads, "more": more, "member": member, "machine": machine_reads})
}

/// The rooted machine part `e` is a member of: `{root, name, kind}` (null: none).
fn member_of(world: &World, e: Entity) -> Value {
    let Some(root) = world.get::<crate::machine::Member>(e).map(|m| m.machine) else { return Value::Null };
    match world.get::<crate::machine::Machine>(root) {
        Some(m) => json!({"root": root, "name": m.name, "kind": m.kind}),
        None => Value::Null,
    }
}

/// The limits a connector's last read-out showed (`joint.info`'s `stress`), by connector: what
/// the note of its break compares the load with once the connector is gone.
pub(super) fn limits_seen(inspect: &Value) -> Vec<(Entity, Value)> {
    let mut out = Vec::new();
    for r in inspect["reads"].as_array().into_iter().flatten() {
        let stress = &r["joint"]["stress"];
        if stress.is_null() {
            continue;
        }
        let Ok(c) = serde_json::from_value::<Entity>(r["joint"]["connector"].clone()) else { continue };
        out.push((
            c,
            json!({"break_force": stress["break_force"], "break_torque": stress["break_torque"], "max_bend": stress["max_bend"]}),
        ));
    }
    out
}
