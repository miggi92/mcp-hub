//! What the WebView receives. `cargo test` writes each type's TypeScript twin
//! into `app/app/types/generated` (ts-rs, FRONTEND.md §3), so the frontend
//! never mirrors a Rust struct by hand.

use serde::Serialize;
use ts_rs::TS;

/// The hub as a whole, for the status bar: `hub_runtime_info`, and the
/// `hub:status` event whenever it changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HubInfo {
    pub version: String,
    pub state: HubStatus,
    /// Where the bridges connect, while the hub serves.
    pub endpoint: Option<String>,
    /// Servers in `config.json`.
    pub servers: u32,
    /// Servers whose calls are routed right now.
    pub serving: u32,
    /// Servers that need the user.
    pub needs_attention: u32,
    /// Why `config.json` is not the configuration running, verbatim.
    pub config_issue: Option<String>,
    /// Why the hub is not running, verbatim, when it is not.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HubStatus {
    Ready,
    /// The file vault waits for its master password.
    Locked,
    /// Serving, but something needs the user.
    Degraded,
    /// Not serving: it could not start, or it is shutting down.
    Stopped,
}
