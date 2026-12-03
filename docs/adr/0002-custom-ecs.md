# ADR 0002: Custom minimal ECS with reflection by NAME

Status: accepted (2026-12-03)

Spike measured hecs (restore not exact: allocator state not serializable), bevy_ecs and flecs
(fail to build/run on wasm32-emscripten). A ~1k-line sparse-set ECS gives: deterministic dense
iteration, serializable allocator (LIFO free list) ⇒ byte-exact restore, erased-serde reflection
by stable NAME (JSON, postcard, Lua through one path), dynamic JSON components for mods, orphan
columns. Trade-off: no parallel scheduler/archetype queries; revisit if profiling demands.
