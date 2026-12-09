//! Domain logic for mcp-hub.
//!
//! This crate holds everything the hub does and knows nothing about Tauri, the
//! WebView, or any particular MCP client, so it can be driven headless from a
//! test harness. See `.agents/ARCHITECTURE.md` for the module plan.
//!
//! M1 is the proxy spike (`.agents/ROADMAP.md`): one downstream stdio server,
//! the hub's own MCP surface over IPC, and nothing persisted. The modules here
//! are the first cut of `client`, `aggregator`/`server` and `transport`; M2
//! grows them into the registry and supervisor.

#![forbid(unsafe_code)]

pub mod downstream;
pub mod hub;
pub mod naming;
pub mod proxy;

pub use naming::{
    AliasError, HUB_PREFIX, MAX_NAME_LEN, RESERVED_ALIASES, exposed_name, is_valid_tool_name,
    validate_alias,
};
