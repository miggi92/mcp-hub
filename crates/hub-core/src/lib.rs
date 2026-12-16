//! Domain logic for mcp-hub.
//!
//! This crate holds everything the hub does and knows nothing about Tauri, the
//! WebView, or any particular MCP client, so it can be driven headless from a
//! test harness. See `.agents/ARCHITECTURE.md` for the module plan.
//!
//! M1 built the proxy spike (`.agents/ROADMAP.md`): one downstream stdio
//! server and the hub's own MCP surface over IPC. M2 adds `config`, program
//! resolution (`launch`), and the `registry` and `supervisor` that run every
//! configured server at once, with a reachability `probe` before each start
//! and a login budget (`auth`, `state`) that survives a restart, remote
//! servers over HTTP (`remote`), and the bounded call log (`calls`). M3 adds
//! the secret store (`secrets`, with the file vault in `vault`) and redaction
//! at capture (`redact`). M4 starts the whole hub as one thing (`host`), for
//! the desktop app and the development hub alike.

#![forbid(unsafe_code)]

pub mod accounts;
pub mod auth;
pub mod call_files;
pub mod calls;
pub mod catalog;
pub mod clients;
pub mod config;
pub mod diagnostics;
pub mod downstream;
pub mod host;
pub mod hub;
pub mod hub_tools;
pub mod ids;
pub(crate) mod json_edit;
pub mod launch;
pub mod logs;
pub mod manual;
pub mod markdown;
pub mod naming;
pub mod notices;
pub mod oauth;
pub mod probe;
pub mod proxy;
pub mod redact;
pub mod registry;
pub mod remote;
pub mod saved_calls;
pub mod schema_check;
pub mod secrets;
pub mod secrets_admin;
pub mod server_admin;
pub mod sessions;
pub mod state;
pub mod supervisor;
pub mod updates;
pub mod vault;
pub mod whats_new;

pub use naming::{
    AliasError, HUB_PREFIX, MAX_NAME_LEN, RESERVED_ALIASES, RESOURCE_SCHEME, exposed_name,
    exposed_uri, is_valid_name, is_valid_uri, split_uri, validate_alias,
};
