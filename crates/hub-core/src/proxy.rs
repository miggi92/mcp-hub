//! The hub's own MCP surface (ARCHITECTURE.md §2.1 `aggregator` and `server`,
//! §3.2 "A tool call").
//!
//! Every serving server's tools under `{alias}_{name}`, read from the
//! registry on each request, so a server that starts, fails or restarts is
//! reflected at once. Calls are routed by alias, then by the name map the
//! server's session built at discovery; every failure after routing is a tool
//! error that names the server (ADR-0028).

use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::{NotificationContext, RequestContext};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, ServiceError};

use crate::registry::{Registry, ServerState, Status};
use crate::supervisor::Supervisor;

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
}

impl HubProxy {
    pub fn new(supervisor: Arc<Supervisor>, options: ProxyOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                supervisor,
                options,
            }),
        }
    }

    fn registry(&self) -> &Registry {
        self.inner.supervisor.registry()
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
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("mcp-hub", env!("CARGO_PKG_VERSION")))
    }

    /// A client is connected: `lazy` servers start now (ADR-0031).
    async fn on_initialized(&self, _context: NotificationContext<RoleServer>) {
        tracing::info!("client initialized");
        self.inner.supervisor.start_lazy();
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tools = self
            .registry()
            .serving()
            .iter()
            .flat_map(|session| session.tools().iter().cloned())
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let exposed = request.name.as_ref();
        let unknown = || McpError::invalid_params(format!("unknown tool {exposed:?}"), None);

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
