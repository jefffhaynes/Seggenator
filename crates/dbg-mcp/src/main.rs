//! `dbg-mcp`: Model Context Protocol server for the debug core.
//!
//! This binary is a placeholder. The server will expose probe discovery, target
//! connection, memory and register access, run control, flashing and trace capture as MCP
//! tools, so that AI agents can drive a debug session with the same core the CLI uses.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!(
        "dbg-mcp {}: the MCP server is not implemented yet",
        env!("CARGO_PKG_VERSION")
    );
    ExitCode::FAILURE
}
