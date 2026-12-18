//! The hub's own MCP surface (ARCHITECTURE.md §2.1 `aggregator` and `server`,
//! §3.2 "A tool call").
//!
//! Every serving server's tools and prompts under `{alias}_{name}` and its
//! resources under `mcphub://{alias}/{uri}`, read from the registry on each
//! request, so a server that starts, fails or restarts is reflected at once,
//! plus the hub's own `hub_*` tools. Tool calls and prompts are routed by
//! alias, then by the name map the server's session built at discovery; a
//! resource read by the alias in its URI (ADR-0033). Every failure after
//! routing names the server: in a tool error for a tool (ADR-0028), in the
//! JSON-RPC error for a read or a prompt.
//!
//! When an exposed list changes, every client is told with that kind's
//! `list_changed`, at most once per [`LIST_CHANGED_DEBOUNCE`]: clients on
//! protocol `2026-07-28` through their `subscriptions/listen` request,
//! earlier ones directly.

use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResponse, GetPromptResult, Implementation, JsonObject, ListPromptsResult,
    ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    Prompt, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ResourceTemplate, ServerCapabilities, ServerConfig, SubscriptionFilter, Tool,
};
use rmcp::service::{NotificationContext, RequestContext, SubscriptionContext};
use rmcp::{ErrorData as McpError, Peer, RoleServer, ServerHandler, ServiceError};
use tokio::sync::{broadcast, watch};

use crate::auth;
use crate::calls::{CallGuard, CallKind, NewCall, Origin, Outcome};
use crate::downstream::Kinds;
use crate::hub_tools;
use crate::ids::ServerId;
use crate::naming::{exposed_uri, split_uri};
use crate::registry::{Registry, RegistryEvent, ServerView, Session, Status};
use crate::sessions::ClientSession;
use crate::supervisor::Supervisor;

/// Changes closer together than this reach clients as one `list_changed`
/// (BACKEND.md §2 `aggregator`), so a restart storm does not flood them.
pub const LIST_CHANGED_DEBOUNCE: Duration = Duration::from_millis(250);

/// How long one client may take to accept a `list_changed` before the hub
/// moves on to the next.
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(1);

/// `defaultCallTimeoutMs` from DATA-MODEL.md §2.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_millis(120_000);

#[derive(Debug, Clone)]
pub struct ProxyOptions {
    /// For servers whose `limits.callTimeoutMs` is `null`.
    pub default_call_timeout: Duration,
    /// What `hub_search_catalog` searches; without it, it says there is no
    /// catalog (ADR-0067).
    pub catalog: Option<hub_tools::CatalogView>,
}

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            default_call_timeout: DEFAULT_CALL_TIMEOUT,
            catalog: None,
        }
    }
}

/// One instance is shared by every connected client; each connection gets a
/// clone, which is a reference count, and its own entry in the list of
/// connected clients (ADR-0044).
#[derive(Clone)]
pub struct HubProxy {
    inner: Arc<Inner>,
    /// The connection this clone serves; none for the tool runner's.
    session: Option<Arc<ClientSession>>,
}

struct Inner {
    supervisor: Arc<Supervisor>,
    options: ProxyOptions,
    /// Clients on a protocol with `initialize`: they get `list_changed`
    /// without asking.
    legacy_clients: Mutex<Vec<Peer<RoleServer>>>,
    /// Counts changes of each exposed list; a `subscriptions/listen` request
    /// waits on it.
    changed: watch::Sender<Generations>,
}

/// How often each exposed list changed since the hub started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Generations {
    tools: u64,
    resources: u64,
    prompts: u64,
}

impl Generations {
    fn bump(&mut self, kinds: Kinds) {
        self.tools += u64::from(kinds.tools);
        self.resources += u64::from(kinds.resources);
        self.prompts += u64::from(kinds.prompts);
    }

    fn since(self, earlier: Self) -> Kinds {
        Kinds {
            tools: self.tools != earlier.tools,
            resources: self.resources != earlier.resources,
            prompts: self.prompts != earlier.prompts,
        }
    }
}

/// What clients were last told, one entry per list.
#[derive(Debug, Default, PartialEq, Eq)]
struct Fingerprint {
    tools: Vec<u8>,
    /// Resources and templates: one notification covers both.
    resources: Vec<u8>,
    prompts: Vec<u8>,
}

impl Fingerprint {
    fn differs(&self, other: &Self) -> Kinds {
        Kinds {
            tools: self.tools != other.tools,
            resources: self.resources != other.resources,
            prompts: self.prompts != other.prompts,
        }
    }
}

impl HubProxy {
    /// Must be called inside a Tokio runtime: it starts the task that turns
    /// registry changes into `list_changed` notifications. The task ends with
    /// the last clone of the proxy.
    pub fn new(supervisor: Arc<Supervisor>, options: ProxyOptions) -> Self {
        let events = supervisor.registry().subscribe();
        let inner = Arc::new(Inner {
            supervisor,
            options,
            legacy_clients: Mutex::new(Vec::new()),
            changed: watch::channel(Generations::default()).0,
        });
        tokio::spawn(announce_changes(Arc::downgrade(&inner), events));
        Self {
            inner,
            session: None,
        }
    }

    /// The handler for a connection that just opened: it is listed among the
    /// connected clients until the last clone of it is dropped.
    pub fn for_new_session(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            session: Some(self.registry().sessions().open()),
        }
    }

    /// Take the client's name from its handshake the first time it is known,
    /// and count its call.
    fn note(&self, peer: &Peer<RoleServer>, call: bool) {
        let Some(session) = &self.session else {
            return;
        };
        if !session.is_introduced()
            && let Some(info) = peer.peer_info()
        {
            session.introduce(&info.client_info);
        }
        if call {
            session.count_call();
        }
    }

    pub(crate) fn registry(&self) -> &Registry {
        self.inner.supervisor.registry()
    }
}

impl Inner {
    fn serving(&self) -> Vec<Arc<Session>> {
        self.supervisor.registry().serving()
    }

    /// What `tools/list` returns from downstream servers. The hub's own tools
    /// are added on top; they never change.
    fn downstream_tools(&self) -> Vec<Tool> {
        collect(&self.serving(), Session::tools)
    }

    fn resources(&self) -> Vec<Resource> {
        collect(&self.serving(), Session::resources)
    }

    fn resource_templates(&self) -> Vec<ResourceTemplate> {
        collect(&self.serving(), Session::resource_templates)
    }

    fn prompts(&self) -> Vec<Prompt> {
        collect(&self.serving(), Session::prompts)
    }

    fn fingerprint(&self) -> Fingerprint {
        let sessions = self.serving();
        Fingerprint {
            tools: json_bytes(&collect(&sessions, Session::tools)),
            resources: json_bytes(&(
                collect(&sessions, Session::resources),
                collect(&sessions, Session::resource_templates),
            )),
            prompts: json_bytes(&collect(&sessions, Session::prompts)),
        }
    }

    async fn announce(&self, kinds: Kinds) {
        self.changed.send_modify(|g| g.bump(kinds));
        let clients: Vec<Peer<RoleServer>> = {
            let mut clients = self
                .legacy_clients
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            clients.retain(|peer| !peer.is_transport_closed());
            clients.clone()
        };
        for peer in clients {
            if kinds.tools {
                notify(peer.notify_tool_list_changed()).await;
            }
            if kinds.resources {
                notify(peer.notify_resource_list_changed()).await;
            }
            if kinds.prompts {
                notify(peer.notify_prompt_list_changed()).await;
            }
        }
    }
}

/// For comparison only: what matters is that two equal lists give equal
/// bytes.
fn json_bytes(value: &impl serde::Serialize) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_default()
}

fn collect<T: Clone>(sessions: &[Arc<Session>], items: impl Fn(&Session) -> &[T]) -> Vec<T> {
    sessions
        .iter()
        .flat_map(|session| items(session).iter().cloned())
        .collect()
}

async fn notify<E: std::fmt::Display>(sent: impl Future<Output = Result<(), E>>) {
    match tokio::time::timeout(NOTIFY_TIMEOUT, sent).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::debug!(error = %e, "a client did not take list_changed"),
        Err(_) => tracing::debug!("a client was too slow to take list_changed"),
    }
}

/// Turn registry changes into `list_changed`: wait for a change, let the
/// burst it may start settle, and tell clients about each list that actually
/// differs from what they were last told.
async fn announce_changes(inner: Weak<Inner>, mut events: broadcast::Receiver<RegistryEvent>) {
    let Some(mut told) = inner.upgrade().map(|i| i.fingerprint()) else {
        return;
    };
    loop {
        match events.recv().await {
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
        tokio::time::sleep(LIST_CHANGED_DEBOUNCE).await;
        loop {
            match events.try_recv() {
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Closed) => return,
            }
        }
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let now = inner.fingerprint();
        let kinds = now.differs(&told);
        if !kinds.is_empty() {
            told = now;
            tracing::info!(?kinds, "exposed lists changed; telling clients");
            inner.announce(kinds).await;
        }
    }
}

fn tool_error(alias: &str, message: impl std::fmt::Display) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(format!("[{alias}] {message}"))])
}

/// Why a known server takes no calls right now, in words a person can act on.
fn not_serving(view: &ServerView) -> String {
    let state = &view.state;
    let last = state
        .last_error
        .as_ref()
        .map(|e| format!(" Last error: {}", e.message))
        .unwrap_or_default();
    match state.status {
        Status::Starting | Status::Probing => {
            "is still starting; try again in a moment.".to_owned()
        }
        Status::Failed => match state.next_retry_at {
            Some(at) => format!(
                "is not running: it failed and is retried automatically in {} s.{last}",
                at.saturating_duration_since(std::time::Instant::now())
                    .as_secs()
                    .max(1)
            ),
            None => format!(
                "is not running: it failed {} times in a row and is not retried until restarted.{last}",
                state.consecutive_failures
            ),
        },
        Status::AuthBlocked => format!(
            "is blocked: it stopped after {} failed login attempt(s) so the account is not \
             locked. {} {}",
            state.auth.failures,
            state
                .auth
                .reason
                .as_deref()
                .unwrap_or("The reason was not recorded."),
            auth::TO_TRY_AGAIN
        ),
        Status::Unreachable => {
            let probe = state.last_probe.as_ref();
            let target = probe.map_or("its endpoint".to_owned(), |p| p.target.clone());
            let why = probe
                .and_then(|p| p.outcome.as_ref().err())
                .map(|e| format!(" ({e})"))
                .unwrap_or_default();
            let again = state
                .next_probe_at
                .map(|at| {
                    format!(
                        " It is checked again in {} s.",
                        at.saturating_duration_since(std::time::Instant::now())
                            .as_secs()
                            .max(1)
                    )
                })
                .unwrap_or_default();
            let hint = view
                .config
                .reachability
                .as_ref()
                .and_then(|r| r.hint.as_deref())
                .map(|h| format!(" {h}"))
                .unwrap_or_default();
            format!("is not reachable from here: {target} did not answer{why}.{again}{hint}")
        }
        other => format!("is not running: it is {other}.{last}"),
    }
}

/// Where a request goes once its alias is known.
pub(crate) enum Route {
    Serving(Box<Target>),
    /// A known server that takes no calls now; the text says why.
    NotServing(String),
    Unknown,
}

pub(crate) struct Target {
    pub(crate) id: ServerId,
    pub(crate) view: ServerView,
    pub(crate) session: Arc<Session>,
}

/// How a routed request ended: what a client gets is made from it, and so is
/// what the tool runner shows (ADR-0015).
pub enum Routed<T> {
    Answered(T),
    Failed(Failure),
    /// A known server that takes no calls now; the text says why.
    NotServing(String),
    /// No server, tool, resource or prompt by that name.
    Unknown,
}

/// How a forwarded request ended, if not with an answer.
#[derive(Debug)]
pub enum Failure {
    /// The caller cancelled it; the downstream was told.
    Cancelled,
    /// The server answered with a JSON-RPC error.
    Server(McpError),
    /// No answer in time, in words.
    Timeout(String),
    /// A broken connection, in words.
    Other(String),
}

impl Failure {
    /// The outcome the call log records for it.
    pub fn outcome(&self) -> Outcome {
        match self {
            Self::Cancelled => Outcome::Cancelled,
            Self::Server(_) => Outcome::ProtocolError,
            Self::Timeout(_) => Outcome::Timeout,
            Self::Other(_) => Outcome::TransportError,
        }
    }

    /// What happened, in words.
    pub fn message(&self) -> String {
        match self {
            Self::Cancelled => "cancelled".to_owned(),
            Self::Server(e) => format!("the server returned error {}: {}", e.code.0, e.message),
            Self::Timeout(message) | Self::Other(message) => message.clone(),
        }
    }
}

/// Who is asking, for the call log.
fn origin(context: &RequestContext<RoleServer>) -> Origin {
    Origin::Client {
        client_name: context
            .peer
            .peer_info()
            .map(|info| info.client_info.name.clone()),
    }
}

/// Show the error text of a call to the run's login watch (ADR-0038): a
/// server that logs in on demand reports a failed login in its answer.
fn watch_login<T>(
    session: &Session,
    result: &Result<T, Failure>,
    tool_error: impl FnOnce(&T) -> Option<String>,
) {
    let text = match result {
        Ok(answer) => tool_error(answer),
        Err(Failure::Server(e)) => Some(e.message.to_string()),
        Err(_) => None,
    };
    if let Some(text) = text {
        session.login().check("the answer to a call", &text);
    }
}

/// The text a tool error carries, as the server wrote it.
fn error_text(result: &CallToolResult) -> String {
    serde_json::to_value(&result.content)
        .ok()
        .and_then(|content| {
            content.as_array().map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| b.get("text").and_then(serde_json::Value::as_str))
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    )
            })
        })
        .unwrap_or_default()
}

/// Write how a forwarded call ended into the call log (ADR-0014). The answer
/// is recorded as the server sent it, before any URI is pointed at the hub.
pub(crate) fn record<T: serde::Serialize>(
    call: Option<CallGuard>,
    result: &Result<T, Failure>,
    tool_error: impl FnOnce(&T) -> bool,
) {
    let Some(call) = call else {
        return;
    };
    match result {
        Ok(answer) if tool_error(answer) => call.answered(Outcome::ToolError, answer),
        Ok(answer) => call.answered(Outcome::Ok, answer),
        Err(Failure::Cancelled) => {
            call.failed(Outcome::Cancelled, "cancelled by the client".into())
        }
        Err(Failure::Server(e)) => call.failed(
            Outcome::ProtocolError,
            format!("error {}: {}", e.code.0, e.message),
        ),
        Err(Failure::Timeout(message)) => call.failed(Outcome::Timeout, message.clone()),
        Err(Failure::Other(message)) => call.failed(Outcome::TransportError, message.clone()),
    }
}

impl Failure {
    /// For `resources/read` and `prompts/get`, which have no error result:
    /// a JSON-RPC error that names the server (ADR-0033). A downstream error
    /// keeps its code and its message.
    fn into_error(self, alias: &str) -> McpError {
        match self {
            Self::Cancelled => cancelled(),
            Self::Server(e) => McpError::new(e.code, format!("[{alias}] {}", e.message), e.data),
            Self::Timeout(message) | Self::Other(message) => {
                McpError::internal_error(format!("[{alias}] {message}"), None)
            }
        }
    }
}

fn cancelled() -> McpError {
    McpError::internal_error("cancelled by the client", None)
}

impl HubProxy {
    /// Call a tool by its exposed name, as `origin`: the path every tool
    /// call takes, a client's or one made by hand (ADR-0015). It ends early
    /// when `stop` resolves, and the server is told.
    pub async fn route_tool(
        &self,
        origin: Origin,
        exposed: &str,
        arguments: Option<JsonObject>,
        stop: impl Future<Output = ()>,
    ) -> Routed<CallToolResult> {
        // An alias never contains `_` (ADR-0007), so the first one ends it.
        // The original name is not re-derived from the rest: the session's
        // map has it.
        let Some((alias, _)) = exposed.split_once('_') else {
            return Routed::Unknown;
        };
        let target = match self.route(alias) {
            Route::Serving(target) => target,
            Route::NotServing(why) => return Routed::NotServing(why),
            Route::Unknown => return Routed::Unknown,
        };
        let Some(original) = target.session.original_tool(exposed) else {
            return Routed::Unknown;
        };

        let mut params = CallToolRequestParams::new(original.to_owned());
        if let Some(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        tracing::debug!(alias = %alias, tool = %original, "routing call");

        let call = self.registry().calls().begin(
            &target.id,
            alias,
            NewCall {
                origin,
                kind: CallKind::ToolCall,
                method: "tools/call",
                target: Some(exposed.to_owned()),
                original_target: Some(original.to_owned()),
            },
            Some(&params),
        );
        let peer = target.session.peer().clone();
        let forwarded = self.forward(&target, stop, peer.call_tool(params)).await;
        record(call, &forwarded, |r| r.is_error == Some(true));
        watch_login(&target.session, &forwarded, |r| {
            (r.is_error == Some(true)).then(|| error_text(r))
        });
        match forwarded {
            Ok(mut result) => {
                for block in &mut result.content {
                    expose_block(alias, block);
                }
                Routed::Answered(result)
            }
            Err(failure) => Routed::Failed(failure),
        }
    }

    /// Read a resource by its exposed URI, as `origin`.
    pub async fn route_read(
        &self,
        origin: Origin,
        exposed: &str,
        stop: impl Future<Output = ()>,
    ) -> Routed<ReadResourceResult> {
        // Routed by the alias in the URI, not by a listing: a template
        // expands to URIs no listing contains (ADR-0033).
        let Some((alias, original)) = split_uri(exposed) else {
            return Routed::Unknown;
        };
        let target = match self.route(alias) {
            Route::Serving(target) => target,
            Route::NotServing(why) => return Routed::NotServing(why),
            Route::Unknown => return Routed::Unknown,
        };
        tracing::debug!(alias = %alias, uri = %original, "routing read");

        let peer = target.session.peer().clone();
        let params = ReadResourceRequestParams::new(original);
        let call = self.registry().calls().begin(
            &target.id,
            alias,
            NewCall {
                origin,
                kind: CallKind::ResourceRead,
                method: "resources/read",
                target: Some(exposed.to_owned()),
                original_target: Some(original.to_owned()),
            },
            Some(&params),
        );
        let forwarded = self
            .forward(&target, stop, peer.read_resource(params))
            .await;
        record(call, &forwarded, |_| false);
        watch_login(&target.session, &forwarded, |_| None);
        match forwarded {
            Ok(mut result) => {
                for contents in &mut result.contents {
                    expose_contents(alias, contents);
                }
                Routed::Answered(result)
            }
            Err(failure) => Routed::Failed(failure),
        }
    }

    /// Get a prompt by its exposed name, as `origin`.
    pub async fn route_prompt(
        &self,
        origin: Origin,
        exposed: &str,
        arguments: Option<JsonObject>,
        stop: impl Future<Output = ()>,
    ) -> Routed<GetPromptResult> {
        let Some((alias, _)) = exposed.split_once('_') else {
            return Routed::Unknown;
        };
        let target = match self.route(alias) {
            Route::Serving(target) => target,
            Route::NotServing(why) => return Routed::NotServing(why),
            Route::Unknown => return Routed::Unknown,
        };
        let Some(original) = target.session.original_prompt(exposed) else {
            return Routed::Unknown;
        };
        tracing::debug!(alias = %alias, prompt = %original, "routing prompt");

        let mut params = GetPromptRequestParams::new(original);
        if let Some(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        let call = self.registry().calls().begin(
            &target.id,
            alias,
            NewCall {
                origin,
                kind: CallKind::PromptGet,
                method: "prompts/get",
                target: Some(exposed.to_owned()),
                original_target: Some(original.to_owned()),
            },
            Some(&params),
        );
        let peer = target.session.peer().clone();
        let forwarded = self.forward(&target, stop, peer.get_prompt(params)).await;
        record(call, &forwarded, |_| false);
        watch_login(&target.session, &forwarded, |_| None);
        match forwarded {
            Ok(mut result) => {
                for message in &mut result.messages {
                    expose_block(alias, &mut message.content);
                }
                Routed::Answered(result)
            }
            Err(failure) => Routed::Failed(failure),
        }
    }

    pub(crate) fn route(&self, alias: &str) -> Route {
        let registry = self.registry();
        let Some(id) = registry.find_alias(alias) else {
            return Route::Unknown;
        };
        let Some(view) = registry.get(&id) else {
            return Route::Unknown;
        };
        match registry.session(&id).filter(|_| view.state.status.serves()) {
            Some(session) => Route::Serving(Box::new(Target { id, view, session })),
            None => Route::NotServing(not_serving(&view)),
        }
    }

    /// Send one request to a routed server: bounded by its call timeout,
    /// counted as in flight, and cancelled downstream when the client cancels
    /// — dropping the request future makes rmcp send notifications/cancelled.
    pub(crate) async fn forward<T>(
        &self,
        target: &Target,
        client_cancelled: impl Future<Output = ()>,
        request: impl Future<Output = Result<T, ServiceError>>,
    ) -> Result<T, Failure> {
        let timeout = target
            .view
            .config
            .limits
            .call_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(self.inner.options.default_call_timeout);
        let _running = target.session.begin_call();
        let outcome = tokio::select! {
            () = client_cancelled => return Err(Failure::Cancelled),
            outcome = tokio::time::timeout(timeout, request) => outcome,
        };
        match outcome {
            Ok(Ok(answer)) => Ok(answer),
            // The server is there and answered: nothing to say about its health.
            Ok(Err(ServiceError::McpError(e))) => Err(Failure::Server(e)),
            // A refused login is not a health problem: the run ends at once,
            // and the server is blocked before the credential is sent again
            // (ADR-0017, ADR-0057).
            Ok(Err(error)) if let Some(status) = crate::remote::refused_login(&error) => {
                target
                    .session
                    .login()
                    .refuse(crate::remote::refusal(status));
                Err(Failure::Other(format!(
                    "refused the login (HTTP {status}); the hub stopped it so the account is not \
                     locked, and it waits for you in mcp-hub"
                )))
            }
            Ok(Err(error)) => {
                self.registry().degrade(&target.id);
                Err(Failure::Other(describe(&error)))
            }
            Err(_elapsed) => {
                self.registry().degrade(&target.id);
                Err(Failure::Timeout(format!(
                    "did not answer within {}; the request was cancelled",
                    human(timeout)
                )))
            }
        }
    }
}

/// Point every URI in a block at the hub (ADR-0033): a client that follows a
/// resource link, or reads an embedded resource again, reaches the server it
/// came from. Everything else in the block passes through unchanged.
fn expose_block(alias: &str, block: &mut ContentBlock) {
    match block {
        ContentBlock::ResourceLink(link) => link.uri = exposed_uri(alias, &link.uri),
        ContentBlock::Resource(embedded) => expose_contents(alias, &mut embedded.resource),
        _ => {}
    }
}

fn expose_contents(alias: &str, contents: &mut ResourceContents) {
    match contents {
        ResourceContents::TextResourceContents { uri, .. }
        | ResourceContents::BlobResourceContents { uri, .. } => *uri = exposed_uri(alias, uri),
        #[allow(unreachable_patterns)]
        _ => {}
    }
}

impl ServerHandler for HubProxy {
    fn get_info(&self) -> ServerConfig {
        // No resource subscriptions (ADR-0033): `subscribe` stays undeclared.
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_prompts()
                .enable_prompts_list_changed()
                .enable_resources()
                .enable_resources_list_changed()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
        .with_server_info(Implementation::new("mcp-hub", env!("CARGO_PKG_VERSION")))
    }

    /// A client is connected: `lazy` servers start now (ADR-0031), and it
    /// gets `list_changed` from here on.
    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        tracing::info!("client initialized");
        self.note(&context.peer, false);
        self.inner
            .legacy_clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(context.peer);
        self.inner.supervisor.start_lazy();
    }

    /// Protocol `2026-07-28`: list changes are what the hub announces.
    fn accepted_subscription_filter(
        &self,
        _requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(
            SubscriptionFilter::builder()
                .tools_list_changed()
                .resources_list_changed()
                .prompts_list_changed()
                .build(),
        )
    }

    async fn listen(&self, context: SubscriptionContext) -> Result<(), McpError> {
        // That protocol has no `initialized`; a client listening is connected.
        self.inner.supervisor.start_lazy();
        self.note(&context.request_context().peer, false);
        let accepted = context.accepted();
        let wanted = Kinds {
            tools: accepted.tools_list_changed == Some(true),
            resources: accepted.resources_list_changed == Some(true),
            prompts: accepted.prompts_list_changed == Some(true),
        };
        if wanted.is_empty() {
            context.cancelled().await;
            return Ok(());
        }
        let mut changes = self.inner.changed.subscribe();
        let mut seen = *changes.borrow_and_update();
        loop {
            tokio::select! {
                () = context.cancelled() => return Ok(()),
                changed = changes.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                    let now = *changes.borrow_and_update();
                    let kinds = now.since(seen);
                    seen = now;
                    let sink = context.sink();
                    let sent = async {
                        if kinds.tools && wanted.tools {
                            sink.notify_tool_list_changed().await?;
                        }
                        if kinds.resources && wanted.resources {
                            sink.notify_resource_list_changed().await?;
                        }
                        if kinds.prompts && wanted.prompts {
                            sink.notify_prompt_list_changed().await?;
                        }
                        Ok::<(), rmcp::service::SubscriptionSendError>(())
                    };
                    if sent.await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        self.note(&context.peer, false);
        // Under `2026-07-28` there is no `initialized`; a request is the
        // first sign of a client.
        self.inner.supervisor.start_lazy();
        let mut tools = hub_tools::tools();
        tools.extend(self.inner.downstream_tools());
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        self.note(&context.peer, true);
        self.inner.supervisor.start_lazy();
        let exposed = request.name.as_ref();
        let unknown = || McpError::invalid_params(format!("unknown tool {exposed:?}"), None);

        // `hub` is a reserved alias (ADR-0007): no server's tool starts so.
        if exposed.starts_with(hub_tools::PREFIX) {
            let arguments = request.arguments.unwrap_or_default();
            let catalog = self.inner.options.catalog.as_ref();
            return match hub_tools::call(&self.inner.supervisor, catalog, exposed, &arguments).await
            {
                Some(result) => result.map(Into::into),
                None => Err(unknown()),
            };
        }
        let alias = exposed.split_once('_').map_or(exposed, |(alias, _)| alias);
        let routed = self
            .route_tool(
                origin(&context),
                exposed,
                request.arguments,
                context.ct.cancelled(),
            )
            .await;
        let result = match routed {
            Routed::Answered(result) => result,
            Routed::NotServing(why) => tool_error(alias, why),
            // Not routable at all: a protocol error, as the specification wants.
            Routed::Unknown => return Err(unknown()),
            Routed::Failed(Failure::Cancelled) => return Err(cancelled()),
            Routed::Failed(Failure::Server(e)) => tool_error(
                alias,
                format!("the server returned error {}: {}", e.code.0, e.message),
            ),
            Routed::Failed(Failure::Timeout(message) | Failure::Other(message)) => {
                tool_error(alias, message)
            }
        };
        Ok(result.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        self.note(&context.peer, false);
        self.inner.supervisor.start_lazy();
        Ok(ListResourcesResult::with_all_items(self.inner.resources()))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        self.note(&context.peer, false);
        self.inner.supervisor.start_lazy();
        Ok(ListResourceTemplatesResult::with_all_items(
            self.inner.resource_templates(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        self.note(&context.peer, true);
        self.inner.supervisor.start_lazy();
        let exposed = request.uri.as_str();
        let alias = split_uri(exposed).map_or("", |(alias, _)| alias);
        match self
            .route_read(origin(&context), exposed, context.ct.cancelled())
            .await
        {
            Routed::Answered(result) => Ok(result.into()),
            Routed::Failed(failure) => Err(failure.into_error(alias)),
            Routed::NotServing(why) => {
                Err(McpError::internal_error(format!("[{alias}] {why}"), None))
            }
            Routed::Unknown => Err(McpError::resource_not_found(
                format!("unknown resource {exposed:?}"),
                None,
            )),
        }
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        self.note(&context.peer, false);
        self.inner.supervisor.start_lazy();
        Ok(ListPromptsResult::with_all_items(self.inner.prompts()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        self.note(&context.peer, true);
        self.inner.supervisor.start_lazy();
        let exposed = request.name.as_str();
        let alias = exposed.split_once('_').map_or(exposed, |(alias, _)| alias);
        match self
            .route_prompt(
                origin(&context),
                exposed,
                request.arguments,
                context.ct.cancelled(),
            )
            .await
        {
            Routed::Answered(result) => Ok(result.into()),
            Routed::Failed(failure) => Err(failure.into_error(alias)),
            Routed::NotServing(why) => {
                Err(McpError::internal_error(format!("[{alias}] {why}"), None))
            }
            Routed::Unknown => Err(McpError::invalid_params(
                format!("unknown prompt {exposed:?}"),
                None,
            )),
        }
    }
}

/// What the person reading Claude's answer needs to know, with the original
/// message kept verbatim where there is one (ADR-0028).
fn describe(error: &ServiceError) -> String {
    match error {
        ServiceError::McpError(e) => {
            format!("the server returned error {}: {}", e.code.0, e.message)
        }
        ServiceError::TransportClosed | ServiceError::TransportSend(_) => {
            "is not reachable: the connection to the server closed (did the process exit?)"
                .to_owned()
        }
        ServiceError::Timeout { timeout } => format!(
            "did not answer within {}; the request was cancelled",
            human(*timeout)
        ),
        ServiceError::Cancelled { reason } => format!(
            "the request was cancelled: {}",
            reason.as_deref().unwrap_or("no reason given")
        ),
        ServiceError::UnexpectedResponse => {
            "replied with something the hub cannot relay yet (an input request or a task)"
                .to_owned()
        }
        other => other.to_string(),
    }
}

fn human(d: Duration) -> String {
    if d.as_millis().is_multiple_of(1000) {
        format!("{} s", d.as_secs())
    } else {
        format!("{} ms", d.as_millis())
    }
}
