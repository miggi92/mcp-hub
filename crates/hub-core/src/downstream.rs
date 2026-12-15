//! The client side towards one downstream server (ARCHITECTURE.md §2.1
//! `client`, BACKEND.md §5): a process on stdio, or a remote server over
//! streamable HTTP (`remote`, ADR-0035).
//!
//! Spawning follows the rules that cannot be relaxed later without an ADR: an
//! argv vector and no shell, an environment built from scratch, a program the
//! hub resolved itself (`launch`, ADR-0030), a working directory of its own,
//! and a job object or process group so the child dies with the hub.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use process_wrap::tokio::CommandWrap;
use rmcp::model::{
    ErrorCode, Implementation, ServerCapabilities, ServerNotification, SubscriptionFilter, Tool,
};
use rmcp::service::{NotificationContext, RunningService, ServiceExt};
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::{IntoTransport, TokioChildProcess, Transport};
use rmcp::{ClientHandler, Peer, RoleClient, ServiceError};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::AliasError;
use crate::auth::{Class, Stage};
use crate::calls::{CallGuard, CallKind, CallLog, NewCall, Origin, Outcome};
use crate::config::CaptureLevel;
use crate::ids::ServerId;
use crate::launch::{self, Launch, LaunchError, RunNpmPrefix};
use crate::naming::validate_alias;
use crate::redact::Redactor;
use crate::registry::{Catalog, StderrTail};
use crate::remote::{self, Cause, HttpSpec};

/// How long the MCP handshake with a freshly started server may take.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest stderr line the hub keeps; the rest of an over-long line is dropped.
const STDERR_LINE_MAX: usize = 4096;

/// What to start, rendered from a server's `config.json` entry by the
/// supervisor.
#[derive(Debug, Clone)]
pub struct StdioSpec {
    pub alias: String,
    /// A bare program name looked up on the child's `PATH`, or an absolute
    /// path (`launch::resolve`).
    pub command: String,
    pub args: Vec<OsString>,
    /// The server's own declared environment, on top of the minimal base.
    pub env: Vec<(OsString, OsString)>,
    /// Working directory; created if missing. `None` keeps the hub's own, which
    /// only tests should rely on.
    pub cwd: Option<PathBuf>,
    /// Where stderr lines are kept, besides the debug log.
    pub stderr: Option<Arc<StderrTail>>,
    /// What this run must not show, masked in each stderr line before it is
    /// logged or kept (ADR-0039).
    pub redactor: Arc<Redactor>,
}

#[derive(Debug, thiserror::Error)]
pub enum DownstreamError {
    #[error("invalid alias {alias:?}: {source}")]
    Alias { alias: String, source: AliasError },
    #[error("[{alias}] {source}")]
    Launch { alias: String, source: LaunchError },
    #[error("[{alias}] starting was interrupted: the hub is shutting down")]
    Interrupted { alias: String },
    #[error("[{alias}] could not create the working directory {}: {source}", cwd.display())]
    WorkDir {
        alias: String,
        cwd: PathBuf,
        source: std::io::Error,
    },
    #[error("[{alias}] could not start {program}: {source}")]
    Spawn {
        alias: String,
        program: String,
        source: std::io::Error,
    },
    #[error("[{alias}] did not complete the MCP handshake within {}s", HANDSHAKE_TIMEOUT.as_secs())]
    HandshakeTimeout { alias: String },
    #[error("[{alias}] MCP handshake failed: {message}")]
    Handshake { alias: String, message: String },
    #[error("[{alias}] listing {what} failed: {message}")]
    List {
        alias: String,
        what: &'static str,
        message: String,
    },
    #[error("[{alias}] {message}")]
    Client { alias: String, message: String },
    #[error("[{alias}] could not connect to {url}: {message}")]
    Unconnected {
        alias: String,
        url: String,
        message: String,
    },
    #[error("[{alias}] {url} refused the login (HTTP {status}): {message}")]
    LoginRefused {
        alias: String,
        url: String,
        status: u16,
        message: String,
    },
    #[error("[{alias}] {url} answered with an error: {message}")]
    HttpFailed {
        alias: String,
        url: String,
        message: String,
    },
}

impl DownstreamError {
    /// Whether the process ran before this failed, so a credential may have
    /// been used (ADR-0034).
    pub fn stage(&self) -> Stage {
        match self {
            Self::Alias { .. }
            | Self::Launch { .. }
            | Self::Interrupted { .. }
            | Self::WorkDir { .. }
            | Self::Spawn { .. }
            | Self::Client { .. }
            | Self::Unconnected { .. } => Stage::Launch,
            Self::HandshakeTimeout { .. }
            | Self::Handshake { .. }
            | Self::List { .. }
            | Self::LoginRefused { .. }
            | Self::HttpFailed { .. } => Stage::Startup,
        }
    }

    /// What the failure says by itself, before any pattern is consulted: a
    /// remote server's 401 or 403 is a refused login, and its other HTTP
    /// errors are not about the login (ADR-0035).
    pub fn hint(&self) -> Option<Class> {
        match self {
            Self::LoginRefused { .. } => Some(Class::Auth),
            Self::HttpFailed { .. } => Some(Class::Transport),
            _ => None,
        }
    }
}

/// Which of a server's lists to read (again).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Kinds {
    pub tools: bool,
    /// Resources and resource templates: one notification covers both.
    pub resources: bool,
    pub prompts: bool,
}

impl Kinds {
    pub const ALL: Self = Self {
        tools: true,
        resources: true,
        prompts: true,
    };

    pub fn is_empty(self) -> bool {
        !(self.tools || self.resources || self.prompts)
    }
}

const TOOLS: u8 = 1;
const RESOURCES: u8 = 2;
const PROMPTS: u8 = 4;

/// Which lists a server said changed, and a wake-up for whoever lists them
/// again. Untrusted like everything else the server sends: a flood of
/// notifications collapses into one pending wake-up and a set of flags, never
/// a queue.
#[derive(Debug, Default)]
pub struct Changes {
    pending: AtomicU8,
    wake: Notify,
}

impl Changes {
    fn mark(&self, kind: u8) {
        self.pending.fetch_or(kind, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// Wait until a change was announced. One that arrived while nobody
    /// waited is not lost.
    pub async fn notified(&self) {
        self.wake.notified().await;
    }

    /// What changed since the last call, and forget it.
    pub fn take(&self) -> Kinds {
        let bits = self.pending.swap(0, Ordering::SeqCst);
        Kinds {
            tools: bits & TOOLS != 0,
            resources: bits & RESOURCES != 0,
            prompts: bits & PROMPTS != 0,
        }
    }
}

/// A running downstream server with the MCP session established.
pub struct Downstream {
    alias: String,
    service: RunningService<RoleClient, Events>,
    changes: Arc<Changes>,
    /// Where the hub's own requests to this server are recorded, at `trace`.
    recorder: Option<(Arc<CallLog>, ServerId)>,
    /// Protocol `2026-07-28` delivers `list_changed` on a subscription.
    _listener: Option<AbortOnDrop>,
}

/// What the hub listens to from a downstream server. Everything else it may
/// send is left to the SDK's defaults.
#[derive(Clone)]
struct Events {
    changes: Arc<Changes>,
}

impl ClientHandler for Events {
    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.changes.mark(TOOLS);
    }

    async fn on_resource_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.changes.mark(RESOURCES);
    }

    async fn on_prompt_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.changes.mark(PROMPTS);
    }
}

/// Where a connection's raw frames go: the call log, which keeps them at
/// `trace` only, masked for this run (ADR-0042).
#[derive(Clone)]
pub struct FrameTap {
    log: Arc<CallLog>,
    server: ServerId,
    redactor: Arc<Redactor>,
}

impl FrameTap {
    pub fn new(log: Arc<CallLog>, server: ServerId, redactor: Arc<Redactor>) -> Self {
        Self {
            log,
            server,
            redactor,
        }
    }

    /// Hand one message to the log. Below `trace` it is not even
    /// serialised.
    fn see<T: serde::Serialize>(&self, outgoing: bool, message: &T) {
        if self.log.level(&self.server) != CaptureLevel::Trace {
            return;
        }
        if let Ok(wire) = serde_json::to_string(message).map(Zeroizing::new) {
            self.log
                .frame(&self.server, outgoing, &wire, &self.redactor);
        }
    }
}

/// A transport that shows every message to a [`FrameTap`] on its way. It
/// changes nothing: what is sent and received is passed on as it is.
struct Tapped<T> {
    inner: T,
    tap: FrameTap,
}

impl<T> Transport<RoleClient> for Tapped<T>
where
    T: Transport<RoleClient>,
{
    type Error = T::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.tap.see(true, &item);
        self.inner.send(item)
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        let message = self.inner.receive().await;
        if let Some(message) = &message {
            self.tap.see(false, message);
        }
        message
    }

    fn close(&mut self) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send {
        self.inner.close()
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Downstream {
    /// Spawn the process and complete the handshake. With `tap`, the raw
    /// frames go to the call log at `trace`, the handshake's included.
    pub async fn start(spec: &StdioSpec, tap: Option<FrameTap>) -> Result<Self, DownstreamError> {
        validate_alias(&spec.alias).map_err(|source| DownstreamError::Alias {
            alias: spec.alias.clone(),
            source,
        })?;
        let alias = spec.alias.clone();

        let mut env = inherited_env();
        env.extend(spec.env.iter().cloned());
        if let Some(cwd) = &spec.cwd {
            std::fs::create_dir_all(cwd).map_err(|source| DownstreamError::WorkDir {
                alias: alias.clone(),
                cwd: cwd.clone(),
                source,
            })?;
        }

        // Resolution reads files and, for Node's bundled npx.cmd, runs node
        // once; keep it off the async workers.
        let launch = {
            let (command, env, cwd) = (spec.command.clone(), env.clone(), spec.cwd.clone());
            tokio::task::spawn_blocking(move || {
                let npm_prefix = RunNpmPrefix::new(env.clone(), cwd);
                launch::resolve(&command, &env, &npm_prefix)
            })
            .await
            // Cancelled when the runtime shuts down mid-start.
            .map_err(|_| DownstreamError::Interrupted {
                alias: alias.clone(),
            })?
            .map_err(|source| DownstreamError::Launch {
                alias: alias.clone(),
                source,
            })?
        };
        let program = launch.program.display().to_string();
        tracing::info!(
            alias = %alias,
            program = %program,
            shim = ?launch.shim,
            "starting downstream"
        );

        let command = build_command(&launch, spec, env);
        let (transport, stderr) = TokioChildProcess::builder(command)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| DownstreamError::Spawn {
                alias: alias.clone(),
                program,
                source,
            })?;

        if let Some(stderr) = stderr {
            let tail = spec.stderr.clone().map(|tail| {
                let run = tail.current_run();
                (tail, run)
            });
            tokio::spawn(drain_stderr(
                alias.clone(),
                stderr,
                tail,
                spec.redactor.clone(),
            ));
        }

        // On a timeout, dropping the half-finished service drops the
        // transport, and the transport's cleanup guard kills the child.
        Self::handshake(alias, transport, tap, |alias, e| {
            DownstreamError::Handshake {
                alias,
                message: e.to_string(),
            }
        })
        .await
    }

    /// Connect to a remote server and complete the handshake. No process is
    /// involved; the configured headers go with every request (ADR-0035).
    pub async fn connect(spec: &HttpSpec, tap: Option<FrameTap>) -> Result<Self, DownstreamError> {
        validate_alias(&spec.alias).map_err(|source| DownstreamError::Alias {
            alias: spec.alias.clone(),
            source,
        })?;
        let alias = spec.alias.clone();
        let url = remote::shown_url(&spec.url);
        let client = |message| DownstreamError::Client {
            alias: alias.clone(),
            message,
        };
        let http = remote::client().map_err(client)?;
        let redactor = spec.redactor.clone();
        tracing::info!(alias = %alias, url = %url, headers = spec.headers.len(), oauth = spec.oauth.is_some(), "connecting to remote server");

        let failed = move |alias, e: rmcp::service::ClientInitializeError| {
            // The server's own words, which may be an error page: one line,
            // no control characters, capped.
            let (cause, said) = remote::explain(&e);
            let message =
                sanitize_line(said.unwrap_or_else(|| e.to_string()).as_bytes(), &redactor);
            let url = url.clone();
            match cause {
                Cause::LoginRefused(status) => DownstreamError::LoginRefused {
                    alias,
                    url,
                    status,
                    message,
                },
                Cause::Unconnected => DownstreamError::Unconnected {
                    alias,
                    url,
                    message,
                },
                Cause::HttpError => DownstreamError::HttpFailed {
                    alias,
                    url,
                    message,
                },
                Cause::Other => DownstreamError::Handshake { alias, message },
            }
        };
        match &spec.oauth {
            None => {
                let transport = remote::transport(spec, http).map_err(client)?;
                Self::handshake(alias, transport, tap, failed).await
            }
            // The token goes with every request and is refreshed ahead of
            // expiry (ADR-0055).
            Some(run) => {
                let http = crate::oauth::client_for_run(&spec.url, run, http)
                    .await
                    .map_err(client)?;
                let transport = remote::transport(spec, http).map_err(client)?;
                Self::handshake(alias, transport, tap, failed).await
            }
        }
    }

    async fn handshake<T, E, A>(
        alias: String,
        transport: T,
        tap: Option<FrameTap>,
        failed: impl FnOnce(String, rmcp::service::ClientInitializeError) -> DownstreamError,
    ) -> Result<Self, DownstreamError>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let changes = Arc::new(Changes::default());
        let events = Events {
            changes: changes.clone(),
        };
        let serving = async move {
            match tap {
                Some(tap) => {
                    events
                        .serve(Tapped {
                            inner: transport.into_transport(),
                            tap,
                        })
                        .await
                }
                None => events.serve(transport).await,
            }
        };
        let service = match tokio::time::timeout(HANDSHAKE_TIMEOUT, serving).await {
            Ok(Ok(service)) => service,
            Ok(Err(e)) => return Err(failed(alias, e)),
            Err(_) => return Err(DownstreamError::HandshakeTimeout { alias }),
        };

        tracing::info!(
            alias = %alias,
            server = ?service
                .peer_info()
                .and_then(|i| i.server_info.as_ref().map(|s| s.name.clone())),
            "downstream ready"
        );
        let listener = listen_for_changes(&alias, &service, &changes);
        Ok(Self {
            alias,
            service,
            changes,
            recorder: None,
            _listener: listener,
        })
    }

    /// Record the hub's own requests to this server — listing, health checks
    /// — in `log`; it keeps them only at `trace` (ADR-0036).
    pub fn record_into(&mut self, log: Arc<CallLog>, server: ServerId) {
        self.recorder = Some((log, server));
    }

    /// Start a record of one of the hub's own requests.
    pub fn record_hub(&self, kind: CallKind, method: &'static str) -> Option<CallGuard> {
        let (log, server) = self.recorder.as_ref()?;
        log.begin::<()>(
            server,
            &self.alias,
            NewCall {
                origin: Origin::Hub,
                kind,
                method,
                target: None,
                original_target: None,
            },
            None,
        )
    }

    /// The server's answer to `initialize`, as JSON.
    pub fn initialized(&self) -> serde_json::Value {
        serde_json::to_value(self.service.peer_info()).unwrap_or_default()
    }

    async fn listed<T: serde::Serialize>(
        &self,
        kind: CallKind,
        method: &'static str,
        list: impl std::future::Future<Output = Result<Vec<T>, ServiceError>>,
    ) -> Result<Vec<T>, ServiceError> {
        let call = self.record_hub(kind, method);
        let listed = list.await;
        if let Some(call) = call {
            match &listed {
                Ok(items) => call.answered(Outcome::Ok, items),
                Err(ServiceError::McpError(e)) => call.failed(
                    Outcome::ProtocolError,
                    format!("error {}: {}", e.code.0, e.message),
                ),
                Err(e) => call.failed(Outcome::TransportError, e.to_string()),
            }
        }
        listed
    }

    /// Signalled when the server says one of its lists changed.
    pub fn changes(&self) -> &Changes {
        &self.changes
    }

    pub fn alias(&self) -> &str {
        &self.alias
    }

    /// The handle requests go through. Cheap to clone, safe to share.
    pub fn peer(&self) -> Peer<RoleClient> {
        self.service.peer().clone()
    }

    /// Name and version the server reported in its handshake.
    pub fn server_info(&self) -> Option<Implementation> {
        self.service
            .peer_info()
            .and_then(|info| info.server_info.clone())
    }

    /// The protocol revision negotiated in the handshake.
    pub fn protocol_version(&self) -> Option<String> {
        self.service
            .peer_info()
            .map(|info| info.protocol_version.as_str().to_owned())
    }

    /// Whether the connection is gone: the process exited or closed stdio,
    /// or the remote session ended.
    pub fn is_closed(&self) -> bool {
        self.service.peer().is_transport_closed()
    }

    /// Every tool the server offers, following pagination.
    pub async fn list_tools(&self) -> Result<Vec<Tool>, DownstreamError> {
        let peer = self.service.peer();
        self.listed(CallKind::ListTools, "tools/list", peer.list_all_tools())
            .await
            .map_err(|e| self.list_failed("tools", &e))
    }

    /// Everything the server offers: tools, resources, resource templates and
    /// prompts.
    pub async fn catalog(&self) -> Result<Catalog, DownstreamError> {
        let mut catalog = Catalog::default();
        self.refresh(Kinds::ALL, &mut catalog).await?;
        Ok(catalog)
    }

    /// List `kinds` again into `catalog`. A kind the server did not declare is
    /// empty without asking. Only tools must answer: "method not found" for
    /// the others means the server has none of them (ADR-0033). On any other
    /// failure `catalog` is left as it was.
    pub async fn refresh(
        &self,
        kinds: Kinds,
        catalog: &mut Catalog,
    ) -> Result<(), DownstreamError> {
        let declared = self
            .service
            .peer_info()
            .map(|info| info.capabilities.clone())
            .unwrap_or_default();
        let peer = self.service.peer();
        let mut next = catalog.clone();
        if kinds.tools {
            next.tools = if declared.tools.is_some() {
                self.list_tools().await?
            } else {
                Vec::new()
            };
        }
        if kinds.resources {
            let ServerCapabilities { resources, .. } = &declared;
            if resources.is_some() {
                let listed = self
                    .listed(
                        CallKind::Other("resources/list".into()),
                        "resources/list",
                        peer.list_all_resources(),
                    )
                    .await;
                next.resources = self.optional("resources", listed)?;
                let listed = self
                    .listed(
                        CallKind::Other("resources/templates/list".into()),
                        "resources/templates/list",
                        peer.list_all_resource_templates(),
                    )
                    .await;
                next.resource_templates = self.optional("resource templates", listed)?;
            } else {
                next.resources = Vec::new();
                next.resource_templates = Vec::new();
            }
        }
        if kinds.prompts {
            next.prompts = if declared.prompts.is_some() {
                let listed = self
                    .listed(
                        CallKind::Other("prompts/list".into()),
                        "prompts/list",
                        peer.list_all_prompts(),
                    )
                    .await;
                self.optional("prompts", listed)?
            } else {
                Vec::new()
            };
        }
        *catalog = next;
        Ok(())
    }

    fn optional<T>(
        &self,
        what: &'static str,
        listed: Result<Vec<T>, ServiceError>,
    ) -> Result<Vec<T>, DownstreamError> {
        match listed {
            Ok(items) => Ok(items),
            Err(ServiceError::McpError(e)) if e.code == ErrorCode::METHOD_NOT_FOUND => {
                tracing::debug!(alias = %self.alias, "the server lists no {what}");
                Ok(Vec::new())
            }
            Err(e) => Err(self.list_failed(what, &e)),
        }
    }

    fn list_failed(&self, what: &'static str, error: &ServiceError) -> DownstreamError {
        DownstreamError::List {
            alias: self.alias.clone(),
            what,
            message: error.to_string(),
        }
    }

    /// Close the session. A stdio transport then shuts the child down the way
    /// the MCP stdio transport prescribes: close stdin, wait, terminate, kill;
    /// a remote one ends its HTTP session.
    pub async fn shutdown(self) {
        if let Err(e) = self.service.cancel().await {
            tracing::warn!(alias = %self.alias, error = %e, "downstream shutdown did not finish cleanly");
        }
    }
}

/// argv only, no shell, explicit environment (BACKEND.md §5): the resolved
/// program, the shim's leading arguments, then the configured ones; the base
/// environment, the server's own, then what the shim would have changed.
fn build_command(launch: &Launch, spec: &StdioSpec, env: Vec<(OsString, OsString)>) -> CommandWrap {
    let mut command = tokio::process::Command::new(&launch.program);
    command
        .args(&launch.leading_args)
        .args(&spec.args)
        .env_clear()
        .envs(env)
        .envs(launch.env.iter().cloned());
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }

    let mut wrapped = CommandWrap::from(command);
    wrapped.wrap(process_wrap::tokio::KillOnDrop);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: a console child must not flash a window on screen.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        wrapped.wrap(process_wrap::tokio::CreationFlags(CREATE_NO_WINDOW));
        wrapped.wrap(process_wrap::tokio::JobObject);
    }
    #[cfg(unix)]
    wrapped.wrap(process_wrap::tokio::ProcessGroup::leader());
    wrapped
}

/// The minimal base every child gets (BACKEND.md §5). Everything else the hub
/// happens to have in its own environment stays out.
fn inherited_env() -> Vec<(OsString, OsString)> {
    #[cfg(windows)]
    const KEYS: &[&str] = &[
        "PATH",
        "PATHEXT",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "TEMP",
        "TMP",
        "SystemRoot",
        "windir",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramData",
        "LANG",
        "LC_ALL",
    ];
    #[cfg(not(windows))]
    const KEYS: &[&str] = &["PATH", "HOME", "TMPDIR", "TEMP", "TMP", "LANG", "LC_ALL"];

    KEYS.iter()
        .filter_map(|key| std::env::var_os(key).map(|value| (OsString::from(key), value)))
        .collect()
}

/// Under protocol `2026-07-28` a server sends `list_changed` only on a
/// `subscriptions/listen` request, and only if it advertised the capability.
/// Earlier revisions send it unasked, to [`Events`].
fn listen_for_changes(
    alias: &str,
    service: &RunningService<RoleClient, Events>,
    changes: &Arc<Changes>,
) -> Option<AbortOnDrop> {
    let info = service.peer_info()?;
    if info.protocol_version.has_initialize() {
        return None;
    }
    let declared = &info.capabilities;
    let tools = declared.tools.as_ref().and_then(|c| c.list_changed) == Some(true);
    let resources = declared.resources.as_ref().and_then(|c| c.list_changed) == Some(true);
    let prompts = declared.prompts.as_ref().and_then(|c| c.list_changed) == Some(true);
    if !(tools || resources || prompts) {
        return None;
    }
    let mut filter = SubscriptionFilter::builder();
    if tools {
        filter = filter.tools_list_changed();
    }
    if resources {
        filter = filter.resources_list_changed();
    }
    if prompts {
        filter = filter.prompts_list_changed();
    }
    let filter = filter.build();
    let (alias, peer, changes) = (alias.to_owned(), service.peer().clone(), changes.clone());
    Some(AbortOnDrop(tokio::spawn(async move {
        let mut subscription = match peer.listen(filter).await {
            Ok(subscription) => subscription,
            Err(e) => {
                tracing::warn!(alias = %alias, error = %e, "could not subscribe to list changes; its lists stay as first listed");
                return;
            }
        };
        while let Ok(Some(notification)) = subscription.next().await {
            match notification {
                ServerNotification::ToolListChangedNotification(_) => changes.mark(TOOLS),
                ServerNotification::ResourceListChangedNotification(_) => changes.mark(RESOURCES),
                ServerNotification::PromptListChangedNotification(_) => changes.mark(PROMPTS),
                _ => {}
            }
        }
    })))
}

/// stderr is opaque text from an untrusted process (ARCHITECTURE.md §6): it is
/// kept and logged, never parsed, stripped of control characters so it cannot
/// rewrite the terminal or forge log lines, and masked before either
/// (ADR-0039).
async fn drain_stderr(
    alias: String,
    stderr: tokio::process::ChildStderr,
    tail: Option<(Arc<StderrTail>, u64)>,
    redactor: Arc<Redactor>,
) {
    let mut lines = BufReader::new(stderr).split(b'\n');
    loop {
        match lines.next_segment().await {
            Ok(Some(raw)) => {
                let line = sanitize_line(&Zeroizing::new(raw), &redactor);
                if !line.is_empty() {
                    tracing::debug!(target: "downstream.stderr", alias = %alias, "{line}");
                    if let Some((tail, run)) = &tail {
                        tail.push_from(*run, line);
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                tracing::debug!(alias = %alias, error = %e, "stderr closed");
                break;
            }
        }
    }
    if let Some((tail, run)) = &tail {
        tail.end_run(*run);
    }
}

/// A line as kept: control characters replaced, values masked, then cut at
/// [`STDERR_LINE_MAX`] bytes. Masking looks past the cut by the longest value,
/// so a value the cut would split is still caught.
fn sanitize_line(raw: &[u8], redactor: &Redactor) -> String {
    let window = STDERR_LINE_MAX.saturating_add(redactor.longest());
    let text = String::from_utf8_lossy(&raw[..raw.len().min(window)]);
    let clean: Zeroizing<String> = Zeroizing::new(
        text.trim_end_matches('\r')
            .chars()
            .map(|c| {
                if c.is_control() && c != '\t' {
                    '\u{fffd}'
                } else {
                    c
                }
            })
            .collect(),
    );
    let (masked, _) = redactor.redact(&clean);
    let mut end = masked.len().min(STDERR_LINE_MAX);
    while !masked.is_char_boundary(end) {
        end -= 1;
    }
    masked[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_lines_lose_control_characters() {
        let none = Redactor::default();
        assert_eq!(sanitize_line(b"plain\r", &none), "plain");
        assert_eq!(
            sanitize_line(b"\x1b[2Jcleared", &none),
            "\u{fffd}[2Jcleared"
        );
        assert_eq!(sanitize_line(b"tab\tkept", &none), "tab\tkept");
    }

    #[test]
    fn stderr_lines_are_capped() {
        let long = vec![b'x'; STDERR_LINE_MAX * 3];
        assert_eq!(
            sanitize_line(&long, &Redactor::default()).len(),
            STDERR_LINE_MAX
        );
    }

    #[test]
    fn stderr_lines_are_masked_even_across_the_cap() {
        let redactor = Redactor::new(["token-0451-abcdef"]);
        assert_eq!(
            sanitize_line(b"login with token-0451-abcdef failed", &redactor),
            "login with [redacted] failed"
        );
        // The value starts just before the cap: cutting first would keep half.
        let mut long = vec![b'x'; STDERR_LINE_MAX - 5];
        long.extend_from_slice(b"token-0451-abcdef");
        let line = sanitize_line(&long, &redactor);
        assert!(!line.contains("token"), "{}", &line[line.len() - 20..]);
        assert_eq!(line.len(), STDERR_LINE_MAX);
    }
    // That the hub's own environment stays out is asserted end to end in
    // tests/proxy.rs, against what the spawned child actually sees.
}
