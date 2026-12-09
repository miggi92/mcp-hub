//! The hub's own MCP surface (ARCHITECTURE.md §2.1 `aggregator` and `server`,
//! §3.2 "A tool call").
//!
//! Every serving server's tools under `{alias}_{name}`, read from the
//! registry on each request, so a server that starts, fails or restarts is
//! reflected at once, plus the hub's own `hub_*` tools. Calls are routed by
//! alias, then by the name map the server's session built at discovery; every
//! failure after routing is a tool error that names the server (ADR-0028).
//!
//! When the exposed tool list changes, every client is told with
//! `notifications/tools/list_changed`, at most once per [`LIST_CHANGED_DEBOUNCE`]:
//! clients on protocol `2026-07-28` through their `subscriptions/listen`
//! request, earlier ones directly.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, SubscriptionFilter,
    Tool,
};
use rmcp::service::{NotificationContext, RequestContext, SubscriptionContext};
use rmcp::{ErrorData as McpError, Peer, RoleServer, ServerHandler, ServiceError};
use tokio::sync::{broadcast, watch};

use crate::hub_tools;
use crate::registry::{Registry, RegistryEvent, ServerState, Status};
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
}

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            default_call_timeout: DEFAULT_CALL_TIMEOUT,
        }
    }
}

/// One instance is shared by every connected client; each connection gets a
/// clone, which is a reference count.
#[derive(Clone)]
pub struct HubProxy {
    inner: Arc<Inner>,
}

struct Inner {
    supervisor: Arc<Supervisor>,
    options: ProxyOptions,
    /// Clients on a protocol with `initialize`: they get `list_changed`
    /// without asking.
    legacy_clients: Mutex<Vec<Peer<RoleServer>>>,
    /// Counts changes of the exposed tool list; a `subscriptions/listen`
    /// request waits on it.
    tools_changed: watch::Sender<u64>,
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
            tools_changed: watch::channel(0).0,
        });
        tokio::spawn(announce_changes(Arc::downgrade(&inner), events));
        Self { inner }
    }

    fn registry(&self) -> &Registry {
        self.inner.supervisor.registry()
    }
}

impl Inner {
    /// What `tools/list` returns from downstream servers. The hub's own tools
    /// are added on top; they never change.
    fn downstream_tools(&self) -> Vec<Tool> {
        self.supervisor
            .registry()
            .serving()
            .iter()
            .flat_map(|session| session.tools().iter().cloned())
            .collect()
    }

    fn fingerprint(&self) -> Vec<u8> {
        rmcp::serde_json::to_vec(&self.downstream_tools()).unwrap_or_default()
    }

    async fn announce(&self) {
        self.tools_changed.send_modify(|n| *n += 1);
        let clients: Vec<Peer<RoleServer>> = {
            let mut clients = self
                .legacy_clients
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            clients.retain(|peer| !peer.is_transport_closed());
            clients.clone()
        };
        for peer in clients {
            match tokio::time::timeout(NOTIFY_TIMEOUT, peer.notify_tool_list_changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::debug!(error = %e, "a client did not take list_changed"),
                Err(_) => tracing::debug!("a client was too slow to take list_changed"),
            }
        }
    }
}

/// Turn registry changes into `list_changed`: wait for a change, let the
/// burst it may start settle, and tell clients only if the exposed tools
/// actually differ from what they were last told.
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
        if now != told {
            told = now;
            tracing::info!("exposed tools changed; telling clients");
            inner.announce().await;
        }
    }
}

fn tool_error(alias: &str, message: impl std::fmt::Display) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(format!("[{alias}] {message}"))])
}

/// Why a known server takes no calls right now, in words a person can act on.
fn not_serving(state: &ServerState) -> String {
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
        other => format!("is not running: it is {other}.{last}"),
    }
}

impl ServerHandler for HubProxy {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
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
        self.inner
            .legacy_clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(context.peer);
        self.inner.supervisor.start_lazy();
    }

    /// Protocol `2026-07-28`: tool list changes are the one thing the hub
    /// announces.
    fn accepted_subscription_filter(
        &self,
        _requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(SubscriptionFilter::builder().tools_list_changed().build())
    }

    async fn listen(&self, context: SubscriptionContext) -> Result<(), McpError> {
        // That protocol has no `initialized`; a client listening is connected.
        self.inner.supervisor.start_lazy();
        if context.accepted().tools_list_changed != Some(true) {
            context.cancelled().await;
            return Ok(());
        }
        let mut changes = self.inner.tools_changed.subscribe();
        changes.mark_unchanged();
        loop {
            tokio::select! {
                () = context.cancelled() => return Ok(()),
                changed = changes.changed() => {
                    if changed.is_err() || context.sink().notify_tool_list_changed().await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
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
        self.inner.supervisor.start_lazy();
        let exposed = request.name.as_ref();
        let unknown = || McpError::invalid_params(format!("unknown tool {exposed:?}"), None);

        // `hub` is a reserved alias (ADR-0007): no server's tool starts so.
        if exposed.starts_with(hub_tools::PREFIX) {
            let arguments = request.arguments.unwrap_or_default();
            return match hub_tools::call(&self.inner.supervisor, exposed, &arguments).await {
                Some(result) => result.map(Into::into),
                None => Err(unknown()),
            };
        }

        // An alias never contains `_` (ADR-0007), so the first one ends it.
        // The original name is not re-derived from the rest: the session's
        // map has it.
        let registry = self.registry();
        let (alias, _) = exposed.split_once('_').ok_or_else(unknown)?;
        let id = registry.find_alias(alias).ok_or_else(unknown)?;
        let view = registry.get(&id).ok_or_else(unknown)?;
        let Some(session) = registry.session(&id).filter(|_| view.state.status.serves()) else {
            return Ok(tool_error(alias, not_serving(&view.state)).into());
        };
        // Not routable at all: a protocol error, as the specification wants.
        let original = session.original_name(exposed).ok_or_else(unknown)?;

        let mut params = CallToolRequestParams::new(original.to_owned());
        if let Some(arguments) = request.arguments {
            params = params.with_arguments(arguments);
        }
        tracing::debug!(alias = %alias, tool = %original, "routing call");

        let timeout = view
            .config
            .limits
            .call_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(self.inner.options.default_call_timeout);
        let _running = session.begin_call();
        // Dropping the downstream call future — on timeout or when the client
        // cancels — makes rmcp send notifications/cancelled downstream.
        let outcome = tokio::select! {
            () = context.ct.cancelled() => {
                return Err(McpError::internal_error("cancelled by the client", None));
            }
            outcome = tokio::time::timeout(timeout, session.peer().call_tool(params)) => outcome,
        };

        let result = match outcome {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => {
                if !matches!(error, ServiceError::McpError(_)) {
                    registry.degrade(&id);
                }
                tool_error(alias, describe(&error))
            }
            Err(_elapsed) => {
                registry.degrade(&id);
                tool_error(
                    alias,
                    format!(
                        "did not answer within {}; the call was cancelled",
                        human(timeout)
                    ),
                )
            }
        };
        Ok(result.into())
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
            "did not answer within {}; the call was cancelled",
            human(*timeout)
        ),
        ServiceError::Cancelled { reason } => format!(
            "the call was cancelled: {}",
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
