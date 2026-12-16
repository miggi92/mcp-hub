//! The shape of `config.json` (DATA-MODEL.md §2–§3).
//!
//! Every object carries an `extra` map that collects the keys this version does
//! not know and writes them back unchanged, so an older app never deletes a
//! field a newer one added (DATA-MODEL.md §2). Omitted fields take the defaults
//! the spec shows; `null` where the spec shows it means "inherit".

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ids::{AccountId, ServerId};

/// Keys of an object that this version does not understand, kept verbatim.
pub type Extra = Map<String, Value>;

/// The `schemaVersion` this build reads and writes.
pub const SCHEMA_VERSION: u32 = 2;

/// The catalog a fresh install starts with (CATALOG.md §1).
pub const OFFICIAL_CATALOG_URL: &str = "https://miggi92.github.io/mcp-hub/catalog/index.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFile {
    pub schema_version: u32,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default = "official_catalog_only")]
    pub catalog_sources: Vec<CatalogSource>,
    #[serde(default)]
    pub servers: Vec<ServerConfig>,
    /// Users and passwords several servers share (ADR-0061).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<Account>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            settings: Settings::default(),
            catalog_sources: official_catalog_only(),
            servers: Vec::new(),
            accounts: Vec::new(),
            extra: Extra::new(),
        }
    }
}

impl ConfigFile {
    pub fn account(&self, id: &AccountId) -> Option<&Account> {
        self.accounts.iter().find(|a| &a.id == id)
    }

    pub fn server(&self, id: &ServerId) -> Option<&ServerConfig> {
        self.servers.iter().find(|s| &s.id == id)
    }

    pub fn server_by_alias(&self, alias: &str) -> Option<&ServerConfig> {
        self.servers.iter().find(|s| s.alias == alias)
    }
}

fn official_catalog_only() -> Vec<CatalogSource> {
    vec![CatalogSource {
        id: "official".into(),
        url: OFFICIAL_CATALOG_URL.into(),
        trusted: true,
        enabled: true,
        extra: Extra::new(),
    }]
}

fn yes() -> bool {
    true
}

// ---------------------------------------------------------------------------
// settings

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub secret_backend: SecretBackend,
    pub start_minimised_to_tray: bool,
    pub autostart_on_login: bool,
    pub update_channel: UpdateChannel,
    pub auto_check_updates: bool,
    pub catalog_refresh_interval_hours: u32,
    pub endpoint: EndpointSettings,
    pub log_level: LogLevel,
    pub log_retention_days: u32,
    pub default_call_timeout_ms: u64,
    pub call_log: CallLogSettings,
    pub reachability: ReachabilitySettings,
    pub notifications: NotificationSettings,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            secret_backend: SecretBackend::Keychain,
            start_minimised_to_tray: true,
            autostart_on_login: false,
            update_channel: UpdateChannel::Stable,
            auto_check_updates: true,
            catalog_refresh_interval_hours: 24,
            endpoint: EndpointSettings::default(),
            log_level: LogLevel::Info,
            log_retention_days: 14,
            default_call_timeout_ms: 120_000,
            call_log: CallLogSettings::default(),
            reachability: ReachabilitySettings::default(),
            notifications: NotificationSettings::default(),
            extra: Extra::new(),
        }
    }
}

/// Which changes the app tells the person about with a desktop notification
/// (ADR-0062). All on by default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationSettings {
    /// The automatic check found a newer version.
    pub update_available: bool,
    /// A server was blocked after a failed login.
    pub login_blocked: bool,
    /// A server waits for the person to sign in.
    pub sign_in_needed: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            update_available: true,
            login_blocked: true,
            sign_in_needed: true,
            extra: Extra::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SecretBackend {
    #[default]
    Keychain,
    FileVault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EndpointSettings {
    /// ADR-0025: stable, so the client configs pointing at it stay valid.
    pub http_port: u16,
    pub port_fallback_attempts: u8,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for EndpointSettings {
    fn default() -> Self {
        Self {
            http_port: 7801,
            port_fallback_attempts: 5,
            extra: Extra::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CaptureLevel {
    Off,
    #[default]
    Summary,
    Full,
    Trace,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CallLogSettings {
    pub default_capture_level: CaptureLevel,
    pub max_entries_per_server: u32,
    pub max_bytes_per_server: u64,
    pub max_bytes_total: u64,
    pub max_payload_bytes: u64,
    pub max_pinned_per_server: u32,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for CallLogSettings {
    fn default() -> Self {
        Self {
            default_capture_level: CaptureLevel::Summary,
            max_entries_per_server: 500,
            max_bytes_per_server: 8 * 1024 * 1024,
            max_bytes_total: 64 * 1024 * 1024,
            max_payload_bytes: 64 * 1024,
            max_pinned_per_server: 50,
            extra: Extra::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReachabilitySettings {
    pub probe_timeout_ms: u64,
    pub reprobe_interval_seconds: u32,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for ReachabilitySettings {
    fn default() -> Self {
        Self {
            probe_timeout_ms: 3000,
            reprobe_interval_seconds: 60,
            extra: Extra::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSource {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub trusted: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// servers

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub id: ServerId,
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub start_policy: StartPolicy,
    #[serde(default)]
    pub tags: Vec<String>,

    pub transport: Transport,

    #[serde(default)]
    pub health: Health,
    #[serde(default)]
    pub restart: Restart,
    /// ADR-0016; `None` (written as `null`) means "infer from the transport".
    #[serde(default)]
    pub reachability: Option<Reachability>,
    /// ADR-0034: what a login failure of this server looks like.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthPolicy>,
    #[serde(default)]
    pub call_log: ServerCallLog,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_filter: Option<CapabilityFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,

    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,

    #[serde(flatten)]
    pub extra: Extra,
}

impl ServerConfig {
    /// A new server with a fresh id and every optional block at its default.
    pub fn new(
        alias: impl Into<String>,
        transport: Transport,
        now: DateTime<Utc>,
    ) -> Result<Self, getrandom::Error> {
        Ok(Self {
            id: ServerId::generate()?,
            alias: alias.into(),
            display_name: None,
            description: None,
            enabled: true,
            start_policy: StartPolicy::default(),
            tags: Vec::new(),
            transport,
            health: Health::default(),
            restart: Restart::default(),
            reachability: None,
            auth: None,
            call_log: ServerCallLog::default(),
            limits: Limits::default(),
            capability_filter: None,
            origin: None,
            created_at: now,
            updated_at: now,
            extra: Extra::new(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StartPolicy {
    #[default]
    Eager,
    Lazy,
    Manual,
}

/// DATA-MODEL.md §3.1. A new `type` is a breaking change (§8): an older app
/// refuses the file rather than guessing what the transport means.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Transport {
    Stdio(StdioTransport),
    Http(HttpTransport),
    /// Legacy servers only; accepted and marked deprecated.
    Sse(HttpTransport),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StdioTransport {
    /// A program name looked up in `PATH`, or a path (ADR-0030).
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// `None` (written as `null`) means the per-server directory under app data.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, ConfigValue>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpTransport {
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, ConfigValue>,
    #[serde(default)]
    pub auth: HttpAuth,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpAuth {
    pub kind: AuthKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_ref: Option<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_server: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    /// A client registered with the authorization server beforehand, for one
    /// that does not register clients itself. A public client: there is no
    /// client secret (ADR-0055).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthKind {
    #[default]
    None,
    Bearer,
    Oauth,
}

/// An env value or header: either written in the file, or a reference into the
/// secret store. The file never holds a secret value (SECURITY.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ConfigValue {
    Literal(LiteralValue),
    Secret(SecretValue),
}

impl ConfigValue {
    pub fn literal(value: impl Into<String>) -> Self {
        Self::Literal(LiteralValue {
            value: value.into(),
            account: None,
            extra: Extra::new(),
        })
    }

    /// The account this value comes from, if it is linked to one.
    pub fn account(&self) -> Option<AccountId> {
        match self {
            Self::Literal(literal) => literal.account.clone(),
            Self::Secret(secret) => secret.reference.account(),
        }
    }

    pub fn secret(reference: SecretRef) -> Self {
        Self::Secret(SecretValue {
            reference,
            revision: None,
            extra: Extra::new(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiteralValue {
    pub value: String,
    /// Set when the value is an account's user (ADR-0061): saving the
    /// account writes its user here again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountId>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// accounts (ADR-0061)

/// A user and a password with a name, for several servers to use. The
/// password is in the secret store under [`Account::password_ref`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: AccountId,
    pub name: String,
    /// The service the account signs in to, such as `sap-id`. The catalog
    /// offers accounts whose kind an entry names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub user: String,
    /// Raised with each new password, and copied into every linked secret,
    /// so their entries change with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Account {
    pub const PASSWORD: &'static str = "password";

    pub fn password_ref(&self) -> SecretRef {
        Self::password_ref_of(&self.id)
    }

    pub fn password_ref_of(id: &AccountId) -> SecretRef {
        SecretRef(format!("account/{}/{}", id.as_str(), Self::PASSWORD))
    }
}

impl SecretRef {
    /// The account whose password this is, for `account/<id>/password`.
    pub fn account(&self) -> Option<AccountId> {
        let rest = self.0.strip_prefix("account/")?;
        let (id, _) = rest.split_once('/')?;
        AccountId::parse(id).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecretValue {
    #[serde(rename = "ref")]
    pub reference: SecretRef,
    /// Raised each time `mcp-hub-secrets` gives the reference a new value, so
    /// the entry changes with it: the hub restarts the server and a login
    /// block is lifted, as editing a literal would (ADR-0039). Absent until
    /// the first change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// DATA-MODEL.md §3.2: `<serverId>/<name>` or `catalog/<sourceId>/<name>`.
/// A key into the secret store; safe to log, unlike the value it names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretRef(pub String);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Health {
    pub ping_interval_seconds: u32,
    pub failure_threshold: u32,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            ping_interval_seconds: 30,
            failure_threshold: 3,
            extra: Extra::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Restart {
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
    /// Transport and crash failures only — never authentication (ADR-0017).
    pub max_consecutive_failures: u32,
    /// Possible login failures — unknown failures of a server with
    /// credentials — allowed before the server is blocked (ADR-0034). A
    /// recognised login failure blocks at once, whatever this says.
    pub max_auth_failures: u32,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Restart {
    fn default() -> Self {
        Self {
            initial_backoff_ms: 1000,
            max_backoff_ms: 60_000,
            max_consecutive_failures: 5,
            max_auth_failures: 1,
            extra: Extra::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Reachability {
    pub probe: Option<Probe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    pub kind: ProbeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// `http` probes only: the URL the `HEAD` request goes to (ADR-0034).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// `None` means `settings.reachability.probeTimeoutMs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// ADR-0034. Copied from a catalog template's `auth` block, or written by
/// hand.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AuthPolicy {
    /// Regular expressions matched against a failure's message and the stderr
    /// of the run that failed. A match is a login failure.
    pub failure_patterns: Vec<String>,
    /// What the target system tolerates before it locks the account. Shown,
    /// not enforced: the hub stays below it anyway.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lockout_after_attempts: Option<u32>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProbeKind {
    Tcp,
    Tls,
    Http,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ServerCallLog {
    /// `None` (written as `null`) means `settings.callLog.defaultCaptureLevel`.
    pub capture_level: Option<CaptureLevel>,
    pub persist_to_disk: bool,
    pub retention_days: u32,
    pub max_file_bytes: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for ServerCallLog {
    fn default() -> Self {
        Self {
            capture_level: None,
            persist_to_disk: false,
            retention_days: 7,
            max_file_bytes: 50 * 1024 * 1024,
            extra: Extra::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Limits {
    /// `None` (written as `null`) means `settings.defaultCallTimeoutMs`.
    pub call_timeout_ms: Option<u64>,
    pub start_timeout_ms: u64,
    pub max_response_bytes: u64,
    /// ADR-0022; user-initiated stops only.
    pub drain_grace_ms: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            call_timeout_ms: None,
            start_timeout_ms: 30_000,
            max_response_bytes: 8 * 1024 * 1024,
            drain_grace_ms: 5000,
            extra: Extra::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CapabilityFilter {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<PatternFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<PatternFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompts: Option<PatternFilter>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `allow` is matched first, then `deny` wins over it (BACKEND.md §2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PatternFilter {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for PatternFilter {
    fn default() -> Self {
        Self {
            allow: vec!["*".into()],
            deny: Vec::new(),
            extra: Extra::new(),
        }
    }
}

/// Where a server came from, when a template made it. Secret parameters are
/// never in here (DATA-MODEL.md §6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    pub template_id: String,
    pub template_version: String,
    pub source_id: String,
    #[serde(default)]
    pub parameters: Map<String, Value>,
    /// A newer template version the user chose not to take (ADR-0049); a
    /// later one is offered again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignored_version: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}
