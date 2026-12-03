//! Tick-local events (contacts, triggers, script signals, sounds to play).
//!
//! Rule (keeps snapshots exact): events are produced AND consumed inside the same tick; every
//! queue is cleared at the very end of `PostTick`, so queues are always empty between ticks and
//! never need serializing. Consumers of an event must run *after* its producer (by stage/order),
//! e.g. physics (Tick 500) emits contacts → script `on_contact` handlers run in PostTick.
//! Render/audio code that needs "what happened this frame" should copy what it needs in a
//! PostTick system into its own runtime state.
use crate::{App, Stage};
use std::cell::{Ref, RefMut};

fn clear_queue<T: 'static>(w: &crate::World) {
    if let Some(mut q) = w.runtime_mut::<Events<T>>() {
        q.0.clear();
    }
}

pub struct Events<T>(pub Vec<T>);
impl<T> Default for Events<T> {
    fn default() -> Self {
        Events(Vec::new())
    }
}

impl App {
    /// Register an event type (idempotent). Adds the end-of-tick clear system.
    pub fn add_event<T: 'static>(&mut self) -> &mut Self {
        if !self.world.has_runtime::<Events<T>>() {
            self.world.insert_runtime(Events::<T>::default());
            let name = format!("core.clear_events<{}>", std::any::type_name::<T>());
            self.add_system(Stage::PostTick, name, i32::MAX, |app| clear_queue::<T>(&app.world));
            // Also cleared by the App itself after PostTick (even when a system panicked and the
            // stage stopped early) and before PostRestore, so no event outlives its tick.
            self.event_clears.push(clear_queue::<T>);
        }
        self
    }
    /// Empty every event queue (end of tick, restores).
    pub(crate) fn clear_all_events(&self) {
        for clear in &self.event_clears {
            clear(&self.world);
        }
    }
    /// Queue an event. Panics if `add_event::<T>()` was not called (a wiring bug).
    #[track_caller]
    pub fn send_event<T: 'static>(&self, ev: T) {
        self.events_mut::<T>().0.push(ev);
    }
    #[track_caller]
    pub fn events<T: 'static>(&self) -> Ref<'_, [T]> {
        let q = self
            .world
            .runtime::<Events<T>>()
            .unwrap_or_else(|| panic!("event type {} not registered; call app.add_event::<T>()", std::any::type_name::<T>()));
        Ref::map(q, |q| q.0.as_slice())
    }
    #[track_caller]
    pub fn events_mut<T: 'static>(&self) -> RefMut<'_, Events<T>> {
        self.world
            .runtime_mut::<Events<T>>()
            .unwrap_or_else(|| panic!("event type {} not registered; call app.add_event::<T>()", std::any::type_name::<T>()))
    }
}

/// Generic entity-targeted signal: the decoupled way subsystems talk to game logic and scripts.
/// Physics sends `contact_begin`/`contact_end`/`sensor_enter`..., scripts send their own; the
/// script plugin dispatches them to `on_signal`/`on_<name>` handlers in `PostTick`.
/// Registered by `App::new`.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Signal {
    pub entity: crate::Entity,
    pub name: std::borrow::Cow<'static, str>,
    pub data: serde_json::Value,
}
