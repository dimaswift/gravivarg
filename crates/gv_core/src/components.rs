//! Core components every crate can use.
//!
//! Coordinate convention (docs/ARCHITECTURE.md §5): engine space = glTF space. X right, Y up,
//! Z toward the camera, metres. The physics plane is XY; depth is Z (owned by render/physics
//! layering components, not by `Transform2D`).
use crate::{Component, JsonSchema};
use serde::{Deserialize, Serialize};

/// 2D pose in world space. Physics writes it after every tick for bodies it owns; writing it
/// yourself teleports the body (physics detects the external change).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Transform2D {
    /// Position [x, y] in metres.
    pub pos: [f32; 2],
    /// Rotation in radians, counter-clockwise, about +Z.
    #[serde(default)]
    pub rot: f32,
}
impl Component for Transform2D {
    const NAME: &'static str = "core.Transform2D";
}

/// Human/agent-readable label. Not required to be unique; `entity.find` looks entities up by it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
#[serde(transparent)]
pub struct Name(pub String);
impl Component for Name {
    const NAME: &'static str = "core.Name";
}

pub(crate) fn register(world: &mut crate::World) {
    world
        .register::<Transform2D>("World-space 2D pose (metres, radians CCW). Physics writes it each tick; writing it teleports the body.")
        .register::<Name>("Agent/debug label. Not unique. Used by entity.find and scene '@name' references.");
}
