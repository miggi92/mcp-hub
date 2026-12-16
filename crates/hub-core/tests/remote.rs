//! Remote servers over streamable HTTP (M2.7, ADR-0035), against a real rmcp
//! HTTP server in the test: the configured headers arrive; the probe infers
//! its target from the URL; a refused login blocks after exactly one attempt;
//! other HTTP errors back off like any transport failure; a redirect to
//! another origin is refused; the legacy SSE transport says it cannot run.

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use common::*;
use hub_core::config::{
    AuthKind, ConfigValue, HttpAuth, HttpTransport, LiteralValue, SecretRef, ServerConfig,
    Transport,
};
use hub_core::registry::Status;
use hub_core::secrets::{MemoryStore, Secret, SecretStore};
use hub_core::supervisor::SupervisorOptions;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig as Info, Tool,
};
use rmcp::serde_json::{Value, json};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use tokio::net::TcpListener;

const CALL: Duration = Duration::from_secs(10);

/// A remote MCP server with one tool, `echo`.
#[derive(Clone)]
struct Remote;

impl ServerHandler for Remote {
    fn get_info(&self) -> Info {
        Info::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let schema = json!({
            "type": "object",
            "properties": { "text": { "type": "string" } },
            "required": ["text"]
        });
        let Value::Object(schema) = schema else {
            unreachable!()
        };
        Ok(ListToolsResult::with_all_items(vec![Tool::new(
            "echo",
            "Returns its input.",
            Arc::new(schema),
        )]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let text = request
            .arguments
            .and_then(|a| a.get("text").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
    }
}

/// How the test server treats requests before MCP sees them.
#[derive(Clone, Default)]
enum Gate {
    /// Every request goes through.
    #[default]
    Open,
    /// Only requests with this `X-Api-Key`, or else this `Authorization`;
    /// the others get 401, with a challenge if `challenge`.
    Key { key: &'static str, challenge: bool },
    /// Every request gets this status.
    Status(StatusCode),
    /// Every request is redirected here.
    Redirect(String),
}

#[derive(Default)]
struct Seen {
    gate: Gate,
    requests: AtomicUsize,
    /// The `X-Api-Key` (or else `Authorization`) values requests came with.
    keys: Mutex<Vec<String>>,
    /// Once set, every request gets 401: the key was revoked on the server.
    revoked: AtomicBool,
}

async fn gate(State(seen): State<Arc<Seen>>, request: Request, next: Next) -> Response {
    seen.requests.fetch_add(1, Ordering::SeqCst);
    let key = request
        .headers()
        .get("x-api-key")
        .or_else(|| request.headers().get("authorization"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(key) = &key {
        seen.keys.lock().unwrap().push(key.clone());
    }
    if seen.revoked.load(Ordering::SeqCst) {
        return (StatusCode::UNAUTHORIZED, "key revoked").into_response();
    }
    match &seen.gate {
        Gate::Open => next.run(request).await,
        Gate::Key { key: wanted, .. } if key.as_deref() == Some(*wanted) => next.run(request).await,
        Gate::Key { challenge, .. } => {
            let mut response = (StatusCode::UNAUTHORIZED, "wrong key").into_response();
            if *challenge {
                response
                    .headers_mut()
                    .insert("www-authenticate", "Bearer realm=\"test\"".parse().unwrap());
            }
            response
        }
        Gate::Status(status) => (*status, "something broke").into_response(),
        Gate::Redirect(to) => {
            (StatusCode::TEMPORARY_REDIRECT, [("location", to.as_str())]).into_response()
        }
    }
}

/// Serve on `listener` until the test ends.
fn serve(listener: TcpListener, gate_with: Gate) -> Arc<Seen> {
    let seen = Arc::new(Seen {
        gate: gate_with,
        ..Seen::default()
    });
    let service = StreamableHttpService::new(
        || Ok(Remote),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );
    let app = axum::Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(seen.clone(), gate));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    seen
}

async fn server(gate_with: Gate) -> (SocketAddr, Arc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    (addr, serve(listener, gate_with))
}

fn remote(alias: &str, url: &str, headers: &[(&str, &str)]) -> ServerConfig {
    let mut config = mock(alias);
    config.transport = Transport::Http(HttpTransport {
        url: url.into(),
        headers: headers
            .iter()
            .map(|(name, value)| {
                (
                    (*name).to_owned(),
                    ConfigValue::Literal(LiteralValue {
                        value: (*value).into(),
                        account: None,
                        extra: Default::default(),
                    }),
                )
            })
            .collect(),
        auth: HttpAuth::default(),
        extra: Default::default(),
    });
    config
}

fn url(addr: SocketAddr) -> String {
    format!("http://{addr}/mcp")
}

fn last_error(hub: &TestHub, alias: &str) -> String {
    hub.registry
        .get(&hub.registry.find_alias(alias).unwrap())
        .unwrap()
        .state
        .last_error
        .map(|e| e.message)
        .unwrap_or_default()
}

#[tokio::test]
async fn a_remote_server_serves_its_tools_with_the_configured_headers() {
    let (addr, seen) = server(Gate::Key {
        key: "k-123",
        challenge: true,
    })
    .await;
    let server = remote("far", &url(addr), &[("X-Api-Key", "k-123")]);
    let hub = TestHub::start(vec![server], CALL).await;
    hub.wait_for("far", Status::Ready).await;

    let client = hub.client().await;
    let echoed = call(&client, "far_echo", json!({ "text": "over http" }))
        .await
        .unwrap();
    assert_eq!(text_of(&echoed), "over http");
    assert!(seen.keys.lock().unwrap().iter().all(|k| k == "k-123"));

    let status = call(&client, "hub_status", json!({})).await.unwrap();
    let status: Value = rmcp::serde_json::from_str(&text_of(&status)).unwrap();
    let probe = &status["servers"][0]["probe"];
    assert_eq!(probe["reachable"], true, "inferred from the URL: {probe}");
    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn a_refused_login_blocks_after_exactly_one_attempt() {
    for challenge in [true, false] {
        let (addr, seen) = server(Gate::Key {
            key: "right",
            challenge,
        })
        .await;
        let server = remote("far", &url(addr), &[("X-Api-Key", "k-wrong-77")]);
        let hub = TestHub::start(vec![server], CALL).await;
        hub.wait_for("far", Status::AuthBlocked).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            seen.keys.lock().unwrap().len(),
            1,
            "one request with the key, challenge {challenge}"
        );
        let error = last_error(&hub, "far");
        assert!(error.contains("HTTP 401"), "{error}");
        assert!(
            !error.contains("k-wrong-77"),
            "the key is not repeated: {error}"
        );
        hub.stop().await;
    }
}

/// A key revoked while the server runs: the request that is refused is the
/// last one with the key. The server is blocked at once, instead of being
/// sent the key with every call and health check and restarted (ADR-0057).
#[tokio::test]
async fn a_login_refused_on_a_call_while_running_blocks_at_once() {
    let (addr, seen) = server(Gate::Key {
        key: "k-live-1",
        challenge: true,
    })
    .await;
    let server = remote("far", &url(addr), &[("X-Api-Key", "k-live-1")]);
    let hub = TestHub::start(vec![server], CALL).await;
    hub.wait_for("far", Status::Ready).await;
    let client = hub.client().await;

    seen.revoked.store(true, Ordering::SeqCst);
    let before = seen.keys.lock().unwrap().len();
    let refused = call(&client, "far_echo", json!({ "text": "x" })).await;
    let said = format!("{refused:?}");
    assert!(said.contains("refused the login"), "{said}");
    hub.wait_for("far", Status::AuthBlocked).await;

    // No second call reaches the server, and no restart either.
    let again = call(&client, "far_echo", json!({ "text": "y" })).await;
    let said = format!("{again:?}");
    assert!(
        !said.contains("\"y\""),
        "a blocked server is not called: {said}"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let after = seen.keys.lock().unwrap().len();
    assert!(
        after - before <= 2,
        "the refused call, and at most the session's closing request: {}",
        after - before
    );
    let error = last_error(&hub, "far");
    assert!(error.contains("HTTP 401"), "{error}");
    assert!(
        !error.contains("k-live-1"),
        "the key is not repeated: {error}"
    );
    drop(client);
    hub.stop().await;
}

/// The same when no call comes: the health check is refused, and the run
/// ends before the next one sends the key again.
#[tokio::test]
async fn a_login_refused_on_a_health_check_blocks_at_once() {
    let (addr, seen) = server(Gate::Key {
        key: "k-live-2",
        challenge: false,
    })
    .await;
    let mut server = remote("far", &url(addr), &[("X-Api-Key", "k-live-2")]);
    server.health.ping_interval_seconds = 1;
    server.health.failure_threshold = 5;
    let hub = TestHub::start(vec![server], CALL).await;
    hub.wait_for("far", Status::Ready).await;

    seen.revoked.store(true, Ordering::SeqCst);
    let before = seen.keys.lock().unwrap().len();
    hub.wait_for("far", Status::AuthBlocked).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let after = seen.keys.lock().unwrap().len();
    assert!(
        after - before <= 2,
        "one refused ping, and at most the session's closing request: {}",
        after - before
    );
    assert_eq!(hub.status("far"), Status::AuthBlocked);
    hub.stop().await;
}

#[tokio::test]
async fn a_login_wanted_without_credentials_says_so() {
    let (addr, _) = server(Gate::Key {
        key: "right",
        challenge: true,
    })
    .await;
    let hub = TestHub::start(vec![remote("far", &url(addr), &[])], CALL).await;
    hub.wait_for("far", Status::AuthBlocked).await;
    let error = last_error(&hub, "far");
    assert!(error.contains("none is configured"), "{error}");
    hub.stop().await;
}

#[tokio::test]
async fn other_http_errors_back_off_like_any_transport_failure() {
    let (addr, seen) = server(Gate::Status(StatusCode::SERVICE_UNAVAILABLE)).await;
    let mut server = remote("far", &url(addr), &[("X-Api-Key", "k")]);
    server.restart.max_consecutive_failures = 3;
    let hub = TestHub::start(vec![server], CALL).await;
    wait_until_within(STARTUP, &hub.registry, "far", |s| {
        s == Status::Failed && seen.keys.lock().unwrap().len() >= 3
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(hub.status("far"), Status::Failed, "never AuthBlocked");
    let error = last_error(&hub, "far");
    assert!(error.contains("503"), "{error}");
    hub.stop().await;
}

#[tokio::test]
async fn an_unreachable_remote_server_waits_and_recovers_by_itself() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let hub = TestHub::start_with(
        vec![remote("far", &url(addr), &[("X-Api-Key", "k")])],
        CALL,
        SupervisorOptions {
            reprobe_interval: Duration::from_millis(100),
            ..Default::default()
        },
    )
    .await;
    hub.wait_for("far", Status::Unreachable).await;

    let seen = serve(TcpListener::bind(addr).await.unwrap(), Gate::Open);
    hub.wait_for("far", Status::Ready).await;
    assert!(
        !seen.keys.lock().unwrap().is_empty(),
        "connected once it answered"
    );
    hub.stop().await;
}

#[tokio::test]
async fn a_redirect_to_another_origin_does_not_take_the_headers_along() {
    let (elsewhere, other) = server(Gate::Open).await;
    let (addr, _) = server(Gate::Redirect(url(elsewhere))).await;
    let mut server = remote("far", &url(addr), &[("X-Api-Key", "k")]);
    server.restart.max_consecutive_failures = 1;
    let hub = TestHub::start(vec![server], CALL).await;
    hub.wait_for("far", Status::Failed).await;
    assert_eq!(other.requests.load(Ordering::SeqCst), 0);
    let error = last_error(&hub, "far");
    assert!(error.contains("another origin"), "{error}");
    hub.stop().await;
}

#[tokio::test]
async fn the_legacy_sse_transport_says_it_cannot_run() {
    let mut server = remote("old", "http://127.0.0.1:9/sse", &[]);
    let Transport::Http(http) = server.transport else {
        unreachable!()
    };
    server.transport = Transport::Sse(http);
    // No probe: it fails before one would run.
    server.reachability = Some(hub_core::config::Reachability {
        probe: Some(hub_core::config::Probe {
            kind: hub_core::config::ProbeKind::None,
            host: None,
            port: None,
            url: None,
            timeout_ms: None,
            extra: Default::default(),
        }),
        ..Default::default()
    });
    let hub = TestHub::start(vec![server], CALL).await;
    hub.wait_for("old", Status::Failed).await;
    let error = last_error(&hub, "old");
    assert!(error.contains("legacy SSE"), "{error}");
    hub.stop().await;
}

#[tokio::test]
async fn a_bearer_token_comes_from_the_secret_store() {
    let (addr, seen) = server(Gate::Key {
        key: "Bearer t-0451",
        challenge: true,
    })
    .await;
    let mut server = remote("far", &url(addr), &[]);
    let reference = SecretRef(format!("{}/token", server.id.as_str()));
    if let Transport::Http(http) = &mut server.transport {
        http.auth = HttpAuth {
            kind: AuthKind::Bearer,
            token_ref: Some(reference.clone()),
            ..HttpAuth::default()
        };
    }
    let store = std::sync::Arc::new(MemoryStore::default());
    store.set(&reference, Secret::new("t-0451")).unwrap();
    let hub = TestHub::start_with(
        vec![server],
        CALL,
        SupervisorOptions {
            secrets: store,
            ..SupervisorOptions::default()
        },
    )
    .await;

    hub.wait_for("far", Status::Ready).await;
    assert!(
        seen.keys
            .lock()
            .unwrap()
            .iter()
            .all(|k| k == "Bearer t-0451"),
        "every request carried the token"
    );
    hub.stop().await;
}
