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

/// A server's state, as `Status` in the core (ARCHITECTURE.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ServerStatus {
    Disabled,
    Stopped,
    Probing,
    Unreachable,
    Starting,
    Ready,
    Degraded,
    Failed,
    NeedsAuth,
    AuthBlocked,
    NeedsUnlock,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum TransportKind {
    Stdio,
    Http,
    Sse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum StartPolicy {
    Eager,
    Lazy,
    Manual,
}

/// An error kept verbatim, with when it happened (RFC 3339).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ErrorInfo {
    pub message: String,
    pub at: String,
}

/// How much of the login budget is spent (ADR-0034).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LoginInfo {
    pub failed_attempts: u32,
    /// While blocked: since when (RFC 3339).
    pub blocked_since: Option<String>,
    /// Why it was blocked: the server's own words, untrusted.
    pub reason: Option<String>,
    /// How many failed logins the target system allows, if declared.
    pub account_locks_after: Option<u32>,
}

/// The last reachability probe (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProbeInfo {
    /// What was probed, without credentials, query or fragment.
    pub target: String,
    pub reachable: bool,
    pub milliseconds: Option<u32>,
    pub error: Option<String>,
    pub at: String,
    pub next_probe_at: Option<String>,
    /// The server's own note on how to reach it, e.g. "company VPN only".
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Counts {
    pub tools: u32,
    pub resources: u32,
    pub resource_templates: u32,
    pub prompts: u32,
}

/// One server, as a dashboard card shows it. Sent by `servers_list` and,
/// on every change, by the `server:state` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ServerSummary {
    pub id: String,
    pub alias: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
    pub start_policy: StartPolicy,
    pub transport: TransportKind,
    /// The program's file name, or the URL without credentials or query.
    pub target: String,
    pub status: ServerStatus,
    pub status_since: String,
    /// While it serves.
    pub counts: Option<Counts>,
    pub consecutive_failures: u32,
    pub next_retry_at: Option<String>,
    pub last_error: Option<ErrorInfo>,
    pub login: Option<LoginInfo>,
    pub probe: Option<ProbeInfo>,
    /// The last lines the server wrote to stderr, while it failed or is
    /// blocked: shown on its card under the error (FRONTEND.md §4).
    pub recent_stderr: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ValueKind {
    Literal,
    Secret,
}

/// An env variable or a header: its name and kind. Never its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NamedValue {
    pub name: String,
    pub kind: ValueKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReportedServer {
    pub name: String,
    pub version: String,
}

/// Everything the detail page shows besides capabilities and logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ServerDetail {
    pub summary: ServerSummary,
    pub tags: Vec<String>,
    /// A process: the command as configured, and its arguments with any
    /// credential masked.
    pub command: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    /// A remote server: its URL without credentials, query or fragment.
    pub url: Option<String>,
    /// `env` for a process, headers for a remote server.
    pub values: Vec<NamedValue>,
    pub reported: Option<ReportedServer>,
    pub protocol_version: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ToolInfo {
    /// What Claude sees: `{alias}_{name}`.
    pub exposed: String,
    /// The server's own name.
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// The server's own claims, not guarantees (FRONTEND.md §4).
    pub read_only: Option<bool>,
    pub destructive: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ResourceInfo {
    /// What Claude sees: `mcphub://{alias}/…`.
    pub exposed: String,
    pub name: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PromptInfo {
    pub exposed: String,
    pub name: String,
    pub description: Option<String>,
    pub arguments: u32,
}

/// What a running server offers, as Claude sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Capabilities {
    pub tools: Vec<ToolInfo>,
    pub resources: Vec<ResourceInfo>,
    pub resource_templates: Vec<ResourceInfo>,
    pub prompts: Vec<PromptInfo>,
}

/// One stderr line, sent as the `server:log` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LogLine {
    pub id: String,
    pub line: String,
}

/// The `server:removed` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ServerRemoved {
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SecretBackend {
    Keychain,
    FileVault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum StoreState {
    Unlocked,
    Locked,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SecretsStatus {
    pub backend: SecretBackend,
    pub state: StoreState,
    /// For the file vault: whether it exists yet. Without one, unlocking
    /// means creating it with a new master password.
    pub vault_exists: bool,
    pub vault_path: Option<String>,
}

/// What a command's error says (BACKEND.md §3): the UI reacts to `code`,
/// shows `message`, and keeps `detail` verbatim behind a disclosure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ErrorCode {
    /// The hub is not running.
    HubStopped,
    NotFound,
    /// The server is not running, so it has nothing to show.
    NotRunning,
    /// The action does not apply in this state.
    Refused,
    Config,
    WrongPassword,
    Secret,
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}
