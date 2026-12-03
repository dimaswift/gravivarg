# ADR 0003: One typed API for agents, scripts and tests

Status: accepted (2026-12-03)

Every capability is a named method with schemars-typed params in gv_core::Api. MCP tools,
Lua `gv.call`, Rust tests and the CLI all go through it, so there is one implementation to test
and agents discover the surface from the code (`rpc.discover`), never from stale docs. Errors are
structured with hints/similar names/param schemas because agents act on them.
