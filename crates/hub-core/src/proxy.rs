//! The hub's own MCP surface (ARCHITECTURE.md §2.1 `aggregator` and `server`,
//! §3.2 "A tool call").
//!
//! M1 serves one downstream server: its tools under `{alias}_{name}`, calls
//! routed back by a map built at discovery, a timeout on every call, and every
//! failure after routing returned as a tool error that names the server
//! (ADR-0028).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, Peer, RoleClient, RoleServer, ServerHandler, ServiceError};

use crate::downstream::{Downstream, DownstreamError};
use crate::naming::{exposed_name, is_valid_tool_name};

/// `defaultCallTimeoutMs` from DATA-MODEL.md §2.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_millis(120_000);

#[derive(Debug, Clone)]
pub struct ProxyOptions {
    pub call_timeout: Duration,
}

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            call_timeout: DEFAULT_CALL_TIMEOUT,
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
    alias: String,
    peer: Peer<RoleClient>,
    tools: Vec<Tool>,
    /// Exposed name → original name. Routing never splits on `_`: an original
    /// name may contain underscores of its own (ADR-0007).
    routes: HashMap<String, String>,
    call_timeout: Duration,
}

impl HubProxy {
    /// Discover the downstream tools and build the exposed view.
    pub async fn new(
        downstream: &Downstream,
        options: ProxyOptions,
    ) -> Result<Self, DownstreamError> {
        let alias = downstream.alias().to_owned();
        let discovered = downstream.list_tools().await?;

        let mut tools = Vec::with_capacity(discovered.len());
        let mut routes = HashMap::with_capacity(discovered.len());
        for mut tool in discovered {
            let original = tool.name.to_string();
            if !is_valid_tool_name(&original) {
                // Untrusted input: not exposed, and not "repaired" into a name
                // the server never offered. Logged escaped, never raw.
                tracing::warn!(alias = %alias, name = ?original, "tool skipped: name outside the protocol's character set");
                continue;
            }
            let exposed = exposed_name(&alias, &original);
            if routes.contains_key(&exposed) {
                tracing::warn!(alias = %alias, name = %original, "tool skipped: reported twice");
                continue;
            }
            tool.name = exposed.clone().into();
            routes.insert(exposed, original);
            tools.push(tool);
        }
        tracing::info!(alias = %alias, tools = tools.len(), "exposed view built");

        Ok(Self {
            inner: Arc::new(Inner {
                alias,
                peer: downstream.peer(),
                tools,
                routes,
                call_timeout: options.call_timeout,
            }),
        })
    }

    pub fn exposed_tools(&self) -> &[Tool] {
        &self.inner.tools
    }

    fn tool_error(&self, message: impl std::fmt::Display) -> CallToolResult {
        CallToolResult::error(vec![ContentBlock::text(format!(
            "[{}] {message}",
            self.inner.alias
        ))])
    }
}

impl ServerHandler for HubProxy {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("mcp-hub", env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.inner.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let exposed = request.name.as_ref();
        // Not routable at all: a protocol error, as the specification wants.
        let Some(original) = self.inner.routes.get(exposed) else {
            return Err(McpError::invalid_params(
                format!("unknown tool {exposed:?}"),
                None,
            ));
        };

        let mut params = CallToolRequestParams::new(original.clone());
        if let Some(arguments) = request.arguments {
            params = params.with_arguments(arguments);
        }
        tracing::debug!(alias = %self.inner.alias, tool = %original, "routing call");

        let timeout = self.inner.call_timeout;
        // Dropping the downstream call future — on timeout or when the client
        // cancels — makes rmcp send notifications/cancelled downstream.
        let outcome = tokio::select! {
            () = context.ct.cancelled() => {
                return Err(McpError::internal_error("cancelled by the client", None));
            }
            outcome = tokio::time::timeout(timeout, self.inner.peer.call_tool(params)) => outcome,
        };

        let result = match outcome {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => self.tool_error(describe(&error)),
            Err(_elapsed) => self.tool_error(format!(
                "did not answer within {}; the call was cancelled",
                human(timeout)
            )),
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
