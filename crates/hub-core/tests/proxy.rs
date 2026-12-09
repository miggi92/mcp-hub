//! End to end through the real pieces: a `mock-mcp-server` child process, the
//! proxy, the IPC listener with its hello, and an `rmcp` client on the other
//! end — everything a bridge connection exercises, minus the bridge's own
//! byte copying (tested in hub-bridge).

use std::time::{Duration, Instant};

use hub_core::downstream::{Downstream, StdioSpec};
use hub_core::hub::serve_ipc;
use hub_core::proxy::{HubProxy, ProxyOptions};
use hub_ipc::{Endpoint, Listener, Token, connect, write_hello};
use rmcp::model::{CallToolRequestParams, CallToolResult, JsonObject};
use rmcp::serde_json::{Value, json};
use rmcp::service::{RunningService, ServiceExt};
use rmcp::{RoleClient, ServiceError};
use tokio::sync::oneshot;

const MOCK: &str = env!("CARGO_BIN_EXE_mock-mcp-server");

/// Every bound on "does not hang" in these tests. Generous for slow CI, far
/// below anything a hang would produce.
const PROMPT: Duration = Duration::from_secs(10);

struct TestHub {
    endpoint: Endpoint,
    token: Token,
    stop: Option<oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<()>,
}

/// `RUST_LOG=debug cargo test -- --nocapture` shows the hub's log, including
/// the mock's stderr as the hub drained it.
fn init_logging() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
}

impl TestHub {
    async fn start(call_timeout: Duration) -> Self {
        init_logging();
        let spec = StdioSpec {
            alias: "mock".into(),
            command: MOCK.into(),
            args: vec![],
            env: vec![],
            cwd: None,
        };
        let downstream = Downstream::start(&spec).await.expect("mock starts");
        let proxy = HubProxy::new(&downstream, ProxyOptions { call_timeout })
            .await
            .expect("tools listed");

        let endpoint = unique_endpoint();
        let token = Token::generate().unwrap();
        let listener = Listener::bind(&endpoint).unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let server_token = token.clone();
        let server = tokio::spawn(async move {
            serve_ipc(listener, server_token, proxy, async {
                let _ = stopped.await;
            })
            .await;
            downstream.shutdown().await;
        });
        Self {
            endpoint,
            token,
            stop: Some(stop),
            server,
        }
    }

    async fn client(&self) -> RunningService<RoleClient, ()> {
        self.client_with_token(&self.token)
            .await
            .expect("client connects")
    }

    async fn client_with_token(
        &self,
        token: &Token,
    ) -> Result<RunningService<RoleClient, ()>, String> {
        let stream = connect(&self.endpoint).await.map_err(|e| e.to_string())?;
        let (read, mut write) = tokio::io::split(stream);
        write_hello(&mut write, "test", token)
            .await
            .map_err(|e| e.to_string())?;
        tokio::time::timeout(PROMPT, ().serve((read, write)))
            .await
            .map_err(|_| "handshake hung".to_owned())?
            .map_err(|e| e.to_string())
    }

    async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = tokio::time::timeout(PROMPT, &mut self.server).await;
    }
}

fn unique_endpoint() -> Endpoint {
    let id = Token::generate().unwrap();
    let id = &id.expose()[..12];
    #[cfg(windows)]
    return Endpoint::from_raw(format!(r"\\.\pipe\mcp-hub-it-{id}"));
    #[cfg(unix)]
    return Endpoint::from_raw(
        std::env::temp_dir()
            .join(format!("mcp-hub-it-{id}.sock"))
            .to_string_lossy()
            .into_owned(),
    );
}

fn args(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => panic!("arguments must be an object"),
    }
}

async fn call(
    client: &RunningService<RoleClient, ()>,
    name: &str,
    arguments: Value,
) -> Result<CallToolResult, ServiceError> {
    let params = CallToolRequestParams::new(name.to_owned()).with_arguments(args(arguments));
    tokio::time::timeout(PROMPT, client.peer().call_tool(params))
        .await
        .expect("the call must not hang")
}

fn text_of(result: &CallToolResult) -> String {
    rmcp::serde_json::to_value(&result.content)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_error(result: &CallToolResult) -> bool {
    result.is_error == Some(true)
}

#[tokio::test]
async fn tools_are_namespaced_and_invalid_names_are_not_exposed() {
    let hub = TestHub::start(Duration::from_secs(5)).await;
    let client = hub.client().await;

    let mut names: Vec<String> = client
        .peer()
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "mock_cancellations",
            "mock_echo",
            "mock_env_keys",
            "mock_exit",
            "mock_fail",
            "mock_sleep"
        ],
        "every valid tool under its alias, and `not valid!` nowhere"
    );

    hub.stop().await;
}

#[tokio::test]
async fn a_call_round_trips() {
    let hub = TestHub::start(Duration::from_secs(5)).await;
    let client = hub.client().await;

    let result = call(&client, "mock_echo", json!({ "text": "grüezi" }))
        .await
        .unwrap();
    assert!(!is_error(&result));
    assert_eq!(text_of(&result), "grüezi");

    hub.stop().await;
}

#[tokio::test]
async fn a_downstream_error_reaches_the_client_as_a_tool_error_naming_the_server() {
    // ADR-0028: readable by the person in front of Claude, original kept.
    let hub = TestHub::start(Duration::from_secs(5)).await;
    let client = hub.client().await;

    let result = call(&client, "mock_fail", json!({})).await.unwrap();
    assert!(is_error(&result));
    let text = text_of(&result);
    assert!(text.starts_with("[mock] "), "{text}");
    assert!(text.contains("mock failure on purpose"), "{text}");

    hub.stop().await;
}

#[tokio::test]
async fn a_slow_call_times_out_with_a_clear_error_and_the_server_stays_usable() {
    let hub = TestHub::start(Duration::from_millis(300)).await;
    let client = hub.client().await;

    let started = Instant::now();
    let result = call(&client, "mock_sleep", json!({ "ms": 30_000 }))
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );
    assert!(is_error(&result));
    let text = text_of(&result);
    assert!(text.contains("[mock]") && text.contains("300 ms"), "{text}");

    // The hub did not just stop waiting: it told the server to stop working.
    // notifications/cancelled is fire-and-forget, so give it a moment.
    let deadline = Instant::now() + PROMPT;
    loop {
        let count = call(&client, "mock_cancellations", json!({}))
            .await
            .unwrap();
        if text_of(&count) == "1" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the downstream never saw the cancellation"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // And the server stays usable after it.
    let result = call(&client, "mock_echo", json!({ "text": "still here" }))
        .await
        .unwrap();
    assert_eq!(text_of(&result), "still here");

    hub.stop().await;
}

#[tokio::test]
async fn a_downstream_crash_mid_call_is_a_clean_error_not_a_hang() {
    // The M1 done-criterion, against a process that really exits.
    let hub = TestHub::start(Duration::from_secs(60)).await;
    let client = hub.client().await;

    let result = call(&client, "mock_exit", json!({})).await.unwrap();
    assert!(is_error(&result));
    let text = text_of(&result);
    assert!(
        text.starts_with("[mock] ") && text.contains("closed"),
        "{text}"
    );

    // And every call after it fails just as clearly, and just as fast.
    let result = call(&client, "mock_echo", json!({ "text": "anyone?" }))
        .await
        .unwrap();
    assert!(is_error(&result));
    assert!(text_of(&result).starts_with("[mock] "));

    hub.stop().await;
}

#[tokio::test]
async fn an_unknown_tool_is_a_protocol_error() {
    // Nothing was routed, so this one stays a JSON-RPC error (ADR-0028).
    let hub = TestHub::start(Duration::from_secs(5)).await;
    let client = hub.client().await;

    let err = call(&client, "mock_nope", json!({})).await.unwrap_err();
    assert!(matches!(err, ServiceError::McpError(_)), "{err}");

    hub.stop().await;
}

#[tokio::test]
async fn a_wrong_token_gets_no_session() {
    let hub = TestHub::start(Duration::from_secs(5)).await;
    let wrong = Token::generate().unwrap();

    let refused = hub.client_with_token(&wrong).await;
    assert!(
        refused.is_err(),
        "a connection with the wrong token must not get a session"
    );

    // The refusal did not take the listener down for everyone else.
    let client = hub.client().await;
    let result = call(&client, "mock_echo", json!({ "text": "ok" }))
        .await
        .unwrap();
    assert_eq!(text_of(&result), "ok");

    hub.stop().await;
}

#[tokio::test]
async fn the_child_gets_a_minimal_environment() {
    // BACKEND.md §5. `cargo test` runs with dozens of CARGO_* variables set;
    // a pass-through would hand them all to the child.
    let hub = TestHub::start(Duration::from_secs(5)).await;
    let client = hub.client().await;

    let result = call(&client, "mock_env_keys", json!({})).await.unwrap();
    let keys = text_of(&result);
    assert!(
        keys.lines().all(|k| !k.starts_with("CARGO")),
        "the hub's environment leaked into the child:\n{keys}"
    );
    assert!(keys.lines().any(|k| k.eq_ignore_ascii_case("PATH")));

    hub.stop().await;
}

#[tokio::test]
async fn two_clients_share_one_downstream() {
    let hub = TestHub::start(Duration::from_secs(5)).await;
    let a = hub.client().await;
    let b = hub.client().await;

    let (ra, rb) = tokio::join!(
        call(&a, "mock_echo", json!({ "text": "a" })),
        call(&b, "mock_echo", json!({ "text": "b" }))
    );
    assert_eq!(text_of(&ra.unwrap()), "a");
    assert_eq!(text_of(&rb.unwrap()), "b");

    hub.stop().await;
}
