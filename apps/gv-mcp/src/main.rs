//! gv-mcp — **stub**. To implement (docs/ARCHITECTURE.md §12, spike: mcp-and-agent-tooling):
//! stdio MCP server (rmcp) + WebSocket listener the engine dials into; tools: engine_launch /
//! engine_attach / engine_stop, discover, call (any engine method), batch, step, screenshot
//! (image content), logs; writes `.gravivarg/bridge.json`; child engine stdout → null.
fn main() {
    eprintln!("gv-mcp: not implemented yet");
    std::process::exit(2);
}
