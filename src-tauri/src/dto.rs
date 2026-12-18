//! What the WebView receives. `cargo test` writes each type's TypeScript twin
//! into `app/app/types/generated` (ts-rs, FRONTEND.md §3), so the frontend
//! never mirrors a Rust struct by hand.

use serde::{Deserialize, Serialize};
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
    /// Clients connected right now (ADR-0044).
    pub clients: u32,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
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
    /// A sign-in with OAuth is under way: the browser has the address
    /// (ADR-0055).
    pub signing_in: bool,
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
    /// As the server sent it: untrusted, shown and used as data only.
    #[ts(type = "unknown")]
    pub input_schema: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ResourceInfo {
    /// What Claude sees: `mcphub://{alias}/…`.
    pub exposed: String,
    /// The server's own URI, or URI template.
    pub uri: String,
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
    pub params: Vec<PromptParam>,
}

/// One argument a prompt takes; every value is a string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PromptParam {
    pub name: String,
    pub description: Option<String>,
    pub required: bool,
}

/// How a manual run ended (ADR-0043): the call log's outcomes, and the two
/// ways a run is not sent at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum RunOutcome {
    Ok,
    ToolError,
    ProtocolError,
    Timeout,
    Cancelled,
    TransportError,
    /// The arguments do not fit the tool's schema; `issues` says where.
    Invalid,
    /// The server takes no calls now; `message` says why.
    NotServing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SchemaIssueView {
    /// `rows`, `filters[0].id`; empty for the arguments as a whole.
    pub path: String,
    pub message: String,
}

/// A manual run's answer: `servers_call_tool`, `servers_read_resource`,
/// `servers_get_prompt`, `servers_ping`, `saved_calls_run`.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RunResult {
    pub outcome: RunOutcome,
    #[ts(type = "number")]
    pub duration_ms: u64,
    /// The answer as the server sent it, URIs pointed at the hub, masked.
    pub result: Option<PayloadView>,
    pub message: Option<String>,
    pub issues: Vec<SchemaIssueView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SavedKind {
    ToolCall,
    ResourceRead,
    PromptGet,
}

/// A saved call (DATA-MODEL.md §10).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavedCallView {
    pub id: String,
    pub server_id: String,
    pub name: String,
    pub kind: SavedKind,
    /// The server's own tool or prompt name, or resource URI.
    pub target: String,
    #[ts(type = "Record<string, unknown>")]
    pub arguments: serde_json::Map<String, serde_json::Value>,
    pub created_at: String,
    pub last_run_at: Option<String>,
    pub last_outcome: Option<RunOutcome>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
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
    /// Whether the file vault exists yet. In use without one, unlocking
    /// means creating it with a new master password; with the keychain in
    /// use, moving to the vault opens it or creates it.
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
    /// The input does not pass the rules; `detail` lists every problem.
    Invalid,
    /// A file could not be written; `detail` says why.
    File,
    /// An update could not be checked, downloaded or installed.
    Update,
    /// Signing in to a server with OAuth could not start; `detail` says
    /// what the authorization server answered (ADR-0055).
    SignIn,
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

/// A server as the add and edit form sends it (M4.3).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ServerDraft {
    pub alias: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
    pub start_policy: StartPolicy,
    pub transport: DraftTransport,
    /// Env variables for a process, headers for a remote server.
    pub values: Vec<DraftValue>,
    /// Shown when the server is unreachable.
    pub hint: Option<String>,
    /// A remote server's bearer token (ADR-0068): `secret` sets it, `keep`
    /// leaves the one it has; `null` leaves `auth` to the transport.
    pub bearer: Option<ValueInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "type")]
#[ts(export)]
pub enum DraftTransport {
    /// `args` is `null` to keep the arguments as they are: how the form
    /// leaves arguments it was shown masked.
    Stdio {
        command: String,
        args: Option<Vec<String>>,
        cwd: Option<String>,
    },
    /// `url` is `null` to keep the URL as it is, for the same reason;
    /// `auth` is `null` to keep how it signs in.
    Http {
        url: Option<String>,
        auth: Option<DraftAuth>,
    },
}

/// How a remote server signs in, as the form sends it (ADR-0055). A bearer
/// token is `ServerDraft.bearer`: `oauth: false` keeps one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DraftAuth {
    pub oauth: bool,
    pub scopes: Vec<String>,
    pub client_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DraftValue {
    pub name: String,
    pub value: ValueInput,
}

/// What becomes of one env variable or header.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export)]
pub enum ValueInput {
    /// Written into `config.json` as it is.
    Literal { text: String },
    /// Goes to the secret store; `config.json` refers to it.
    Secret { value: String },
    /// Left as it is.
    Keep,
    /// The literal in `config.json` moves to the secret store.
    ToSecret,
    /// Linked to an account's user or password (ADR-0061).
    Account {
        account: String,
        field: AccountField,
    },
}

/// Which half of an account a value is linked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AccountField {
    User,
    Password,
}

/// An account as the settings show it (ADR-0061). Its password is never
/// sent, only whether the store holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountView {
    pub id: String,
    pub name: String,
    pub kind: Option<String>,
    pub user: String,
    pub password_set: bool,
    /// The aliases of the servers that use it.
    pub used_by: Vec<String>,
    pub updated_at: String,
}

/// A new account, password included: it goes straight into the store.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NewAccount {
    pub name: String,
    pub kind: Option<String>,
    pub user: String,
    pub password: String,
}

/// What saving an account changes; a missing field stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AccountPatch {
    pub name: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
}

/// How a catalog install uses an account (ADR-0061).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export)]
pub enum AccountUse {
    /// An account that exists: its user and password are not asked for.
    Existing { id: String },
    /// The user and password given become a new account with this name.
    New { name: String },
}

/// The account a catalog entry signs in with: the parameters that are its
/// user and its password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EntryAccount {
    pub kind: String,
    pub user: String,
    pub password: String,
}

/// A server as the edit form starts from: values by name, a secret only as
/// set or not, a credential literal hidden.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ServerForm {
    pub id: String,
    pub alias: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
    pub start_policy: StartPolicy,
    pub transport: FormTransport,
    pub values: Vec<FormValue>,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
#[ts(export)]
pub enum FormTransport {
    /// `argsMasked`: an argument holds a credential, so the arguments are
    /// shown masked and cannot be edited here.
    Stdio {
        command: String,
        args: Vec<String>,
        args_masked: bool,
        cwd: Option<String>,
    },
    /// `urlMasked`: the URL has user info, a query or a fragment, which are
    /// not shown, so it cannot be edited here.
    Http {
        url: String,
        url_masked: bool,
        auth: FormAuth,
    },
}

/// How a remote server signs in, as the edit form starts from (ADR-0055).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FormAuth {
    pub kind: AuthKind,
    pub scopes: Vec<String>,
    pub client_id: Option<String>,
    /// For OAuth: whether the secret store holds a sign-in.
    pub signed_in: bool,
    /// For a bearer token: whether the secret store holds it (ADR-0068).
    pub token_set: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AuthKind {
    None,
    Bearer,
    Oauth,
}

/// A sign-in under way (ADR-0055): the address the browser was given, and
/// whether it could be opened. If not, the person opens it by hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SignInStarted {
    pub auth_url: String,
    pub opened: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FormValue {
    pub name: String,
    /// The text of a literal that does not look like a credential.
    pub literal: Option<String>,
    pub secret: bool,
    /// For a secret: whether the store holds a value.
    pub set: bool,
    /// A literal that looks like a credential: hidden, with the offer to
    /// move it to the secret store.
    pub credential: bool,
    /// The account the value is linked to (ADR-0061).
    pub account: Option<String>,
}

/// What is wrong with a draft, by field, and what would be better.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DraftCheck {
    pub issues: Vec<FieldIssue>,
    /// Literal values whose names say they are credentials.
    pub credential_literals: Vec<String>,
}

/// One problem, with the path of its field: `alias`, `transport.command`,
/// `transport.env.TOKEN`, `values.TOKEN`, ….
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FieldIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CaptureLevel {
    Off,
    Summary,
    Full,
    Trace,
}

/// The settings the app changes so far (M4.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SettingsView {
    pub secret_backend: SecretBackend,
    pub default_call_timeout_ms: u32,
    pub probe_timeout_ms: u32,
    pub reprobe_interval_seconds: u32,
    pub default_capture_level: CaptureLevel,
    pub notifications: NotificationsView,
    /// Some saved settings take effect only when the hub starts next.
    pub waits_for_restart: bool,
}

/// Which changes are told with a desktop notification (ADR-0062).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NotificationsView {
    pub update_available: bool,
    pub login_blocked: bool,
    pub sign_in_needed: bool,
}

/// A change to the notifications; `null` leaves one as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NotificationsPatch {
    pub update_available: Option<bool>,
    pub login_blocked: Option<bool>,
    pub sign_in_needed: Option<bool>,
}

/// A change to the settings; `null` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SettingsPatch {
    pub default_call_timeout_ms: Option<u32>,
    pub probe_timeout_ms: Option<u32>,
    pub reprobe_interval_seconds: Option<u32>,
    pub default_capture_level: Option<CaptureLevel>,
    #[serde(default)]
    pub notifications: Option<NotificationsPatch>,
}

/// What moving the secrets did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Migration {
    pub moved: u32,
    pub backend: SecretBackend,
}

/// Who asked for a call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum CallOrigin {
    /// A connected client, by the name it gave, if it gave one.
    Client { client_name: Option<String> },
    /// The tool runner (M4.5).
    Manual,
    /// The hub itself: handshake, lists, health checks; kept at `trace`.
    Hub,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CallKind {
    ToolCall,
    ResourceRead,
    PromptGet,
    ListTools,
    Ping,
    Initialize,
    /// Anything else; `method` says what.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CallOutcome {
    InFlight,
    Ok,
    /// The server answered with `isError: true`: a round trip that reports a
    /// failure, not a failed round trip.
    ToolError,
    /// The server answered with a JSON-RPC error.
    ProtocolError,
    Timeout,
    Cancelled,
    TransportError,
}

/// One call as a list row, and as the `call:started` and `call:finished`
/// events carry it: never a payload (BACKEND.md §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CallRow {
    pub id: String,
    pub server_id: String,
    /// The alias when the call was made, so a removed server's calls read.
    pub alias: String,
    pub origin: CallOrigin,
    pub kind: CallKind,
    pub method: String,
    /// As the client named it.
    pub target: Option<String>,
    /// As the server knows it.
    pub original_target: Option<String>,
    pub started_at: String,
    /// `null` while in flight.
    #[ts(type = "number | null")]
    pub duration_ms: Option<u64>,
    pub outcome: CallOutcome,
    /// Sizes on the wire, kept at every level but `off`.
    #[ts(type = "number")]
    pub request_bytes: u64,
    #[ts(type = "number")]
    pub response_bytes: u64,
    pub error: Option<ErrorInfo>,
    pub pinned: bool,
    /// Read back from disk when the hub started (ADR-0046).
    pub restored: bool,
}

/// A payload as kept: masked, and cut at `maxPayloadBytes`.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PayloadView {
    /// The JSON when whole; when cut, the start of its text as a string.
    #[ts(type = "unknown")]
    pub json: serde_json::Value,
    /// Bytes not kept; 0 when whole.
    #[ts(type = "number")]
    pub truncated_bytes: u64,
    /// Values masked as `[redacted]`.
    pub redactions: u32,
}

/// One raw JSON-RPC message, kept at `trace` (ADR-0042).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FrameView {
    /// Sent by the hub; else by the server.
    pub outgoing: bool,
    pub at: String,
    /// For a request or notification; `null` for an answer.
    pub method: Option<String>,
    #[ts(type = "number")]
    pub bytes: u64,
    pub message: PayloadView,
}

/// One call with what was kept of it: `calls_get`.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CallDetail {
    pub row: CallRow,
    /// `null` below `full`.
    pub request: Option<PayloadView>,
    pub response: Option<PayloadView>,
    /// `null` below `trace`.
    pub frames: Option<Vec<FrameView>>,
    /// Frames of this call past the per-call cap, not kept.
    pub dropped_frames: u32,
    /// The request as a curl command for a remote server, its headers as
    /// placeholders; `null` for a process or a request not kept whole.
    pub curl: Option<String>,
}

/// Which calls `calls_list` and `calls_export` take.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CallQuery {
    /// One server's calls; all when `null`.
    pub server_id: Option<String>,
    /// Only calls after this one: a cursor.
    pub after: Option<String>,
    /// The newest this many.
    pub limit: Option<u32>,
}

/// How full the call log is, and at which level it records: the line every
/// call view shows (FRONTEND.md §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CallLogStatus {
    /// Records held, pinned ones included.
    pub entries: u32,
    /// Per server only: the cap on unpinned records.
    pub max_entries: Option<u32>,
    #[ts(type = "number")]
    pub bytes: u64,
    #[ts(type = "number")]
    pub max_bytes: u64,
    pub pinned: u32,
    /// Per server only.
    pub max_pinned: Option<u32>,
    /// The level of every server that sets none.
    pub default_level: CaptureLevel,
    /// Per server only: its own level, `null` for the default.
    pub server_level: Option<CaptureLevel>,
    /// What the calls are recorded at now: the server's, else the default.
    pub level: CaptureLevel,
    /// Per server only: whether its calls are written to disk (ADR-0046).
    pub disk: Option<CallLogDisk>,
}

/// A server's calls on disk (ADR-0046).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CallLogDisk {
    pub writing: bool,
    /// `null` when this hub has no place for the files.
    pub dir: Option<String>,
    pub retention_days: u32,
    #[ts(type = "number")]
    pub max_bytes: u64,
    /// What its files hold now.
    #[ts(type = "number")]
    pub bytes: u64,
}

/// A client connected right now (ADR-0044): `clients_connected`, and the
/// `clients:changed` event whenever one connects, introduces itself or
/// leaves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectedClientView {
    pub id: String,
    /// As the client gave it: untrusted, shown as text.
    pub name: Option<String>,
    pub version: Option<String>,
    pub connected_at: String,
    #[ts(type = "number")]
    pub calls: u64,
}

/// The state of the hub's entry in a client's config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ClientEntryState {
    Absent,
    /// It runs this hub's bridge.
    Current,
    /// It runs something else; installing replaces it.
    Different,
    /// The file cannot be changed; `problem` says why.
    Unreadable,
}

/// A known client: `clients_detect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ClientView {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub file: String,
    pub file_exists: bool,
    pub entry: ClientEntryState,
    /// What a `different` entry runs.
    pub entry_command: Option<String>,
    pub problem: Option<String>,
    /// Other entries that run a bridge: Claude would see the hub twice.
    pub other_bridges: Vec<String>,
    /// Servers the file lists, the hub's own included.
    pub servers: u32,
    /// The bridge an install points to; `null` when it was not found.
    pub bridge: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ClientAction {
    Install,
    Remove,
}

/// A change to a client's file, before it is made: `clients_plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ClientPlan {
    pub client_id: String,
    pub action: ClientAction,
    pub file: String,
    pub creates_file: bool,
    /// The hub's member as it is, with values hidden.
    pub before: Option<String>,
    /// The hub's member as it will be.
    pub after: Option<String>,
    /// The file's other servers, by name only.
    pub other_servers: Vec<String>,
    /// Hand back to `clients_apply`: it refuses when the file changed since.
    pub fingerprint: String,
    pub changes: bool,
}

/// The hub's entry for copying by hand: `clients_snippet`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ClientSnippet {
    pub json: String,
    /// For Claude Code: the `claude mcp add` command.
    pub command: Option<String>,
    pub bridge_found: bool,
}

/// Where an import reads from: a detected client's file, or a pasted block.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImportSource {
    pub client_id: Option<String>,
    pub text: Option<String>,
}

/// An `env` value or a header of an entry to import, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImportValue {
    pub name: String,
    /// It goes to the secret store.
    pub secret: bool,
}

/// One entry of the source: `servers_import_scan`. Never a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImportCandidate {
    /// Its name in the source.
    pub key: String,
    /// The alias suggested for it.
    pub alias: String,
    pub transport: Option<TransportKind>,
    pub command: Option<String>,
    /// With the value after a credential-looking flag hidden.
    pub args: Vec<String>,
    pub cwd: Option<String>,
    /// Without user info, query or fragment.
    pub url: Option<String>,
    pub values: Vec<ImportValue>,
    /// An argument was hidden here; it is imported as it is.
    pub hidden_args: bool,
    /// Why it cannot be imported.
    pub problem: Option<String>,
}

/// An entry to import, under the alias the person chose.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImportPick {
    pub key: String,
    pub alias: String,
}

/// What became of one picked entry: `servers_import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImportResult {
    pub key: String,
    /// The new server's id, when it was added.
    pub id: Option<String>,
    /// Why it was not.
    pub problems: Vec<String>,
}

/// One section of the diagnostics bundle and what it holds (ADR-0045).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DiagnosticsSection {
    pub name: String,
    pub contains: String,
}

/// Starting at login (ADR-0021, ADR-0045).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AutostartStatus {
    /// `false` in a development build: it never registers itself.
    pub available: bool,
    /// The one-time offer was answered already.
    pub offered: bool,
    /// The operating system's own login item exists.
    pub enabled: bool,
}

/// A catalog entry in a list (ADR-0047).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CatalogEntryView {
    pub source_id: String,
    pub id: String,
    pub version: String,
    pub name: String,
    pub summary: String,
    pub categories: Vec<String>,
    /// The group the catalog shows it in (ADR-0060): one of
    /// `hub_core::catalog::GROUPS`.
    pub group: String,
    /// The official source; every other is untrusted (ADR-0023).
    pub trusted: bool,
    /// How many servers were already made from it.
    pub installed: u32,
}

/// The catalog as the app has it: what can be installed, and how many
/// entries could not be offered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CatalogList {
    pub entries: Vec<CatalogEntryView>,
    /// The groups the entries are in, in the order to show them (ADR-0060).
    pub groups: Vec<String>,
    pub skipped: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ParameterKind {
    String,
    Number,
    Boolean,
    Url,
    Path,
    Enum,
    Alias,
}

/// One field of the parameter form.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ParameterView {
    pub key: String,
    pub label: String,
    pub kind: ParameterKind,
    pub required: bool,
    /// The template's default, as the form prefills it. The alias's may hold
    /// placeholders and is shown as a placeholder instead.
    #[ts(type = "string | number | boolean | null")]
    pub default: Option<serde_json::Value>,
    pub pattern: Option<String>,
    pub help: Option<String>,
    pub placeholder: Option<String>,
    pub secret: bool,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RuntimeView {
    pub name: String,
    pub min_version: Option<String>,
}

/// An entry with everything its page shows. All text is the template
/// author's: shown as text, never as markup.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CatalogEntryDetail {
    pub entry: CatalogEntryView,
    pub description: String,
    pub homepage: Option<String>,
    /// The entry's page in the docs, which the help may carry (ADR-0054).
    pub docs_slug: Option<String>,
    pub license: Option<String>,
    pub maintainer: Option<String>,
    pub requires: Vec<RuntimeView>,
    pub parameters: Vec<ParameterView>,
    /// The parameter the alias comes from, if any.
    pub alias_key: Option<String>,
    pub multiple: bool,
    pub hint: Option<String>,
    pub lockout_after_attempts: Option<u32>,
    /// The account the entry signs in with, if it names one (ADR-0061).
    pub account: Option<EntryAccount>,
}

/// One env variable or header as installing would write it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RenderedValueView {
    pub name: String,
    /// `null` for a secret: its value is never sent back.
    pub value: Option<String>,
    pub secret: bool,
}

/// Exactly what installing would write (ADR-0047).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RenderedView {
    pub alias: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    /// The label of the parameter sent as `Authorization: Bearer`, when the
    /// server sends a bearer token (ADR-0068).
    pub bearer: Option<String>,
    pub values: Vec<RenderedValueView>,
    /// The reachability probe, as text: "tls sap.example.com:44300".
    pub probe: Option<String>,
    pub hint: Option<String>,
    pub failure_patterns: u32,
    pub lockout_after_attempts: Option<u32>,
    pub start_policy: StartPolicy,
    pub call_timeout_ms: Option<u32>,
    pub source_id: String,
    pub trusted: bool,
    pub template_id: String,
    pub template_version: String,
}

/// `catalog_preview`: the problems by parameter, or what would be written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InstallPreview {
    pub issues: Vec<FieldIssue>,
    pub free_alias: Option<String>,
    pub rendered: Option<RenderedView>,
}

/// Where a source's entries come from now (ADR-0049).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CatalogFromView {
    /// The catalog built into the app.
    Bundled,
    /// The last copy fetched.
    Cache,
    /// Nothing yet.
    Nothing,
}

/// A catalog source as the settings show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CatalogSourceView {
    pub id: String,
    pub url: String,
    pub official: bool,
    /// The official source only (ADR-0023).
    pub trusted: bool,
    pub enabled: bool,
    pub from: CatalogFromView,
    /// When it was last fetched or found unchanged, RFC 3339.
    pub fetched_at: Option<String>,
    /// The `updatedAt` of the index in use, RFC 3339.
    pub updated_at: Option<String>,
    pub entries: u32,
    pub skipped: u32,
    /// Why the last refresh did not take.
    pub problem: Option<String>,
}

/// A server whose template has a newer version (ADR-0049).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TemplateUpdateView {
    pub server_id: String,
    pub alias: String,
    pub source_id: String,
    pub entry_id: String,
    pub from: String,
    pub to: String,
}

/// What the update form starts from: the values the server was installed
/// with, and the secrets it keeps when left empty.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdateStart {
    pub update: TemplateUpdateView,
    #[ts(type = "Record<string, string | number | boolean | null>")]
    pub values: serde_json::Map<String, serde_json::Value>,
    pub kept: Vec<String>,
}

/// One side of a changed field; a secret is never shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ShownView {
    pub value: Option<String>,
    pub secret: bool,
}

/// A field that taking the update changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ChangeView {
    pub field: String,
    pub before: Option<ShownView>,
    pub after: Option<ShownView>,
}

/// `catalog_update_preview`: problems, or what would be written and what
/// differs from the server as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdatePreviewView {
    pub issues: Vec<FieldIssue>,
    pub free_alias: Option<String>,
    pub rendered: Option<RenderedView>,
    pub changes: Vec<ChangeView>,
}

/// A local template file that is not offered, and why (ADR-0050).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SkippedView {
    pub id: String,
    pub reason: String,
}

/// The local templates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TemplateList {
    pub entries: Vec<CatalogEntryView>,
    pub skipped: Vec<SkippedView>,
}

/// Where a value sits on the server being saved as a template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum PlaceView {
    Arg {
        index: u32,
    },
    Cwd,
    Url,
    /// An env variable, or a header of a remote server.
    Value {
        name: String,
    },
}

/// Why a value has to become a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ForcedView {
    Secret,
    Credential,
    Placeholder,
}

/// A value of the server that could become a parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CandidateView {
    pub place: PlaceView,
    /// `args[1]`, `env.SAP_URL`, `url`, …
    pub path: String,
    /// `null` for a secret or a credential: never shown.
    pub value: Option<String>,
    pub forced: Option<ForcedView>,
    pub suggested: bool,
    pub key: String,
    pub label: String,
    pub kind: ParameterKind,
}

/// What "Save as template" starts from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TemplateProposalView {
    pub id: String,
    pub version: String,
    pub name: String,
    pub description: String,
    pub candidates: Vec<CandidateView>,
}

/// One value made a parameter.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ChoiceView {
    pub place: PlaceView,
    pub key: String,
    pub label: String,
}

/// `templates_save_as`: the template to make of a server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SaveAsRequest {
    pub id: String,
    pub version: String,
    pub name: String,
    pub description: String,
    pub parameters: Vec<ChoiceView>,
}

/// Which releases the updater offers (UPDATES.md §3, ADR-0053).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum UpdateChannelView {
    Stable,
    Beta,
}

/// A newer version the updater found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AvailableUpdateView {
    pub version: String,
    pub date: Option<String>,
    /// The release notes, parsed into allowed elements (ADR-0059). Empty when
    /// the release has none.
    pub notes: Vec<NoteNode>,
    /// The release page, for a system the app cannot update itself on.
    pub page_url: String,
    /// Whether the app can install it itself: not a `.deb` install, not a
    /// development build.
    pub installable: bool,
}

/// A node of an update's release notes: text, or an element whose tag the
/// WebView's renderer allows (ADR-0059). Never HTML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(untagged)]
#[ts(export)]
pub enum NoteNode {
    Text(String),
    Element(NoteElement),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct NoteElement {
    pub tag: String,
    pub attrs: std::collections::BTreeMap<String, String>,
    pub children: Vec<NoteNode>,
}

impl From<hub_core::markdown::Node> for NoteNode {
    fn from(node: hub_core::markdown::Node) -> Self {
        match node {
            hub_core::markdown::Node::Text(text) => Self::Text(text),
            hub_core::markdown::Node::Element(e) => Self::Element(NoteElement {
                tag: e.tag.to_owned(),
                attrs: e.attrs,
                children: e.children.into_iter().map(Self::from).collect(),
            }),
        }
    }
}

/// Release notes in Markdown, as nodes for the WebView.
pub fn note_nodes(markdown: Option<&str>) -> Vec<NoteNode> {
    markdown
        .map(hub_core::markdown::nodes)
        .unwrap_or_default()
        .into_iter()
        .map(NoteNode::from)
        .collect()
}

/// Everything the update card and the status bar show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdateStatusView {
    pub current: String,
    pub channel: UpdateChannelView,
    pub auto_check: bool,
    pub checking: bool,
    pub last_checked: Option<String>,
    pub available: Option<AvailableUpdateView>,
    pub downloading: bool,
    /// Bytes so far, and of how many if known.
    #[ts(type = "number | null")]
    pub downloaded: Option<u64>,
    #[ts(type = "number | null")]
    pub total: Option<u64>,
    /// Downloaded and checked: installs when mcp-hub quits, or now.
    pub ready: bool,
    /// Why the last check or download asked for failed. A background check
    /// that fails says nothing.
    pub problem: Option<String>,
}

/// A change to the update settings; `null` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UpdateSettingsPatch {
    pub channel: Option<UpdateChannelView>,
    pub auto_check: Option<bool>,
}

/// One highlight of a release (ADR-0019).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HighlightView {
    pub title: String,
    pub body: String,
    /// `app://<route>`.
    pub link: Option<String>,
}

/// What one release brought.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReleaseNotesView {
    pub version: String,
    pub date: Option<String>,
    pub highlights: Vec<HighlightView>,
    /// Shown when there are no highlights.
    pub features: Vec<String>,
    pub fixes: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A notification switch sends only its own field (ADR-0062).
    #[test]
    fn a_settings_patch_may_hold_one_notification_only() {
        let patch: SettingsPatch =
            serde_json::from_str(r#"{ "notifications": { "updateAvailable": false } }"#).unwrap();
        assert_eq!(
            patch,
            SettingsPatch {
                notifications: Some(NotificationsPatch {
                    update_available: Some(false),
                    ..NotificationsPatch::default()
                }),
                ..SettingsPatch::default()
            }
        );
    }
}
