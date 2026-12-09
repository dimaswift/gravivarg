//! # gv_core — the deterministic heart of gravivarg
//!
//! Everything that defines *simulation state* and the *single command surface* lives here.
//! No platform, GPU, physics or scripting code. Compiles and tests identically on
//! `aarch64-apple-darwin` and `wasm32-unknown-emscripten` (node).
//!
//! ## Mental model (read this first)
//! - [`World`]: entities + components (sparse sets, deterministic dense order) + serialized
//!   [`Resource`]s + non-serialized *runtime* resources (caches, VMs, GPU handles).
//! - [`App`]: owns the `World`, the ordered [`Stage`]d systems, and the [`Api`] method registry.
//!   Plugins ([`Plugin`]) register components, resources, systems and API methods.
//! - [`Api`]: the ONE command surface. MCP (via gv_control), Lua (`gv.call`), tests and the CLI
//!   all call the same named methods (`entity.spawn`, `sim.step`, `physics.raycast`, ...).
//!   Params are serde structs with `JsonSchema`, so `rpc.discover` is generated, never hand-written.
//! - Snapshots: `App::snapshot()` is a byte-exact postcard image of all simulation state.
//!   `restore` + same inputs ⇒ bit-identical continuation, native and wasm alike.
//!
//! ## Rules that keep the engine deterministic (enforced by tests)
//! 1. Simulation code never iterates `HashMap`/`HashSet`; use `BTreeMap`/`Vec`.
//! 2. No wall clock, frame time, or platform libm in simulation; fixed `dt` only (`core.Time`).
//! 3. Randomness only from the serialized `core.Rng` resource.
//! 4. All simulation state lives in components/resources (never in Lua upvalues or Rust statics).
//!
//! ## Adding a component (no proc macros)
//! ```ignore
//! #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
//! #[serde(deny_unknown_fields)]
//! pub struct Spin { /// rad/s
//!     pub speed: f32 }
//! impl Component for Spin { const NAME: &'static str = "game.Spin"; }
//! // in your plugin's build(): app.world.register::<Spin>("Spins the entity at `speed` rad/s");
//! ```
pub mod api;
pub mod app;
mod builtin;
pub mod components;
pub mod conform;
pub mod diff;
pub mod entity;
pub mod events;
mod layout;
pub mod log;
pub mod perf;
pub mod pointer;
pub mod registry;
pub mod snapshot;
pub mod store;
pub mod time;
pub mod world;

pub use api::{Api, ApiError, MethodInfo, MethodSpec, Reply, ReplyToken, codes, spec};
pub use app::{App, Plugin, Stage, Stopped};
pub use builtin::{Condition, step_for, step_until_for};
pub use components::{Name, Transform2D};
pub use entity::{Allocator, Entity};
pub use events::{Events, Signal};
pub use registry::{Component, ComponentInfo, Registry, Resource, ResourceInfo};
pub use store::{ErasedStore, Store};
pub use time::{Hold, LoadingGate, Prefetcher, Rng, SimControl, Time};
pub use world::{ReflectError, SnapshotError, World};

pub use schemars::JsonSchema;
pub use serde::{Deserialize, Serialize};
pub use serde_json::{Value, json};

/// Engine-wide version string reported by `engine.info`.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");
