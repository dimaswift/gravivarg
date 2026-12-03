# ADR 0005: Engine dials out to the MCP bridge

Status: accepted (2026-12-03)

A browser tab cannot listen on a port; a native process can do either. Making the engine the
WebSocket *client* gives one mechanism for native and web. gv-mcp (stdio MCP server) owns the
listener, launches engines (native or headless Chrome), and forwards JSON-RPC. Requests execute
on the engine main thread between frames (p50 3.6 ms in the spike). Loopback + token + Origin.
