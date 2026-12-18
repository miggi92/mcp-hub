//! The hub's MCP surface against one real `mock-mcp-server`: naming,
//! routing, errors, timeouts and the IPC hello. Several servers at once and
//! their lifecycle are in `supervisor.rs`.

mod common;

use std::time::{Duration, Instant};

use common::*;
use hub_core::registry::Status;
use hub_ipc::Token;
use rmcp::ServiceError;
use rmcp::serde_json::json;

#[tokio::test]
async fn tools_are_namespaced_and_invalid_names_are_not_exposed() {
    let hub = TestHub::single(Duration::from_secs(5)).await;
    let client = hub.client().await;

    assert_eq!(
        tool_names(&client).await,
        [
            "hub_describe_server",
            "hub_list_servers",
            "hub_reconnect",
            "hub_search_catalog",
            "hub_status",
            "mock_cancellations",
            "mock_deny",
            "mock_echo",
            "mock_env_is",
            "mock_env_keys",
            "mock_env_leak",
            "mock_exit",
            "mock_fail",
            "mock_grow",
            "mock_link",
            "mock_say",
            "mock_sleep",
            "mock_stall"
        ],
        "the hub's own tools, every valid tool under its alias, and `not valid!` nowhere"
    );

    hub.stop().await;
}

#[tokio::test]
async fn a_call_round_trips() {
    let hub = TestHub::single(Duration::from_secs(5)).await;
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
    let hub = TestHub::single(Duration::from_secs(5)).await;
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
    let hub = TestHub::single(Duration::from_millis(300)).await;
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
    let mut config = mock("mock");
    // Slow enough a restart that the call right after the crash finds the
    // server down. The backoff is drawn from [0, ceiling] (full jitter), so
    // the ceiling is far out: with 2 s, one run in a hundred drew a few
    // milliseconds and found the server starting again.
    config.restart.initial_backoff_ms = 600_000;
    config.restart.max_backoff_ms = 600_000;
    let hub = TestHub::start(vec![config], Duration::from_secs(60)).await;
    let client = hub.client().await;

    let result = call(&client, "mock_exit", json!({})).await.unwrap();
    assert!(is_error(&result));
    let text = text_of(&result);
    assert!(
        text.starts_with("[mock] ") && text.contains("closed"),
        "{text}"
    );

    // While it is down, calls fail just as clearly, and just as fast, and
    // say what happened.
    hub.wait_for("mock", Status::Failed).await;
    let result = call(&client, "mock_echo", json!({ "text": "anyone?" }))
        .await
        .unwrap();
    assert!(is_error(&result));
    let text = text_of(&result);
    assert!(text.starts_with("[mock] is not running"), "{text}");
    assert!(text.contains("retried automatically"), "{text}");

    hub.stop().await;
}

#[tokio::test]
async fn an_unknown_tool_is_a_protocol_error() {
    // Nothing was routed, so this one stays a JSON-RPC error (ADR-0028).
    let hub = TestHub::single(Duration::from_secs(5)).await;
    let client = hub.client().await;

    let err = call(&client, "mock_nope", json!({})).await.unwrap_err();
    assert!(matches!(err, ServiceError::McpError(_)), "{err}");

    hub.stop().await;
}

#[tokio::test]
async fn a_wrong_token_gets_no_session() {
    let hub = TestHub::single(Duration::from_secs(5)).await;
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
    let hub = TestHub::single(Duration::from_secs(5)).await;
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
    let hub = TestHub::single(Duration::from_secs(5)).await;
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
