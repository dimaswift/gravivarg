# ADR 0008: Luau via mlua, sandboxed, budgeted

Status: accepted (2026-12-03)

Luau over PUC Lua/LuaJIT: built-in sandboxing, interrupts for instruction budgets, good
performance, builds for wasm. Per-mod environments, no require/io/os/loadstring, memory limit,
coroutine-based kill of runaway scripts. Script state lives in components for exact snapshots.
