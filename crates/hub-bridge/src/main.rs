//! `mcp-hub-bridge` — the stdio binary an MCP client spawns (ADR-0004).
//!
//! It reads the running hub's runtime descriptor, connects to the local IPC
//! endpoint and pipes JSON-RPC frames in both directions. It holds no
//! configuration and no secrets of its own.
//!
//! M0 is scaffolding. The piping lands in M1, which is the milestone that
//! proves `rmcp` can carry this design at all (`.agents/ROADMAP.md`).

#![forbid(unsafe_code)]

use std::process::ExitCode;

const NOT_IMPLEMENTED: &str = "\
mcp-hub-bridge is not implemented yet.

This binary is scaffolding from milestone M0. Connecting an MCP client to the
hub through it lands in M1. See .agents/ROADMAP.md.
";

fn main() -> ExitCode {
    let version = env!("CARGO_PKG_VERSION");

    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("mcp-hub-bridge {version}");
        return ExitCode::SUCCESS;
    }

    // Deliberately loud and non-zero: a client that spawns this today must not
    // be left believing it has a working MCP server on the other end.
    eprintln!("{NOT_IMPLEMENTED}");
    ExitCode::FAILURE
}
