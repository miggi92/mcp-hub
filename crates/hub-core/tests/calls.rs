//! The call log through the hub (ADR-0014, ADR-0036): one record per client
//! call at `summary` without content; payloads at `full`, cut at
//! `maxPayloadBytes`; outcomes kept apart; the hub's own requests only at
//! `trace`; a per-server level that changes without a restart; and bounds
//! that hold when a server floods the hub with oversized results.

mod common;

use std::time::Duration;

use common::*;
use hub_core::calls::{CallFilter, CallKind, Origin, Outcome};
use hub_core::config::{CallLogSettings, CaptureLevel};
use hub_core::registry::Status;
use rmcp::serde_json::json;

const CALL: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_client_call_is_one_record_without_content_by_default() {
    let hub = TestHub::single(CALL).await;
    let client = hub.client().await;
    let echoed = call(&client, "mock_echo", json!({ "text": "row 42" }))
        .await
        .unwrap();
    assert_eq!(text_of(&echoed), "row 42");

    let records = hub.registry.calls().list(&CallFilter::default());
    assert_eq!(
        records.len(),
        1,
        "no pings, lists or handshake: {records:#?}"
    );
    let record = hub.registry.calls().get(records[0].id).unwrap();
    assert_eq!(record.alias, "mock");
    assert_eq!(record.kind, CallKind::ToolCall);
    assert_eq!(record.method, "tools/call");
    assert_eq!(record.target.as_deref(), Some("mock_echo"));
    assert_eq!(record.original_target.as_deref(), Some("echo"));
    assert!(matches!(record.origin, Origin::Client { .. }));
    assert_eq!(record.outcome, Outcome::Ok);
    assert!(record.duration_ms.is_some());
    assert!(record.request_bytes > 0 && record.response_bytes > 0);
    assert_eq!(record.request, None, "summary keeps no content");
    assert_eq!(record.response, None);
    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn a_server_s_level_changes_without_a_restart_and_full_keeps_the_payloads() {
    let hub = TestHub::single(CALL).await;
    let client = hub.client().await;
    let session = hub
        .registry
        .session(&hub.registry.find_alias("mock").unwrap());

    let mut config = hub
        .registry
        .get(&hub.registry.find_alias("mock").unwrap())
        .unwrap()
        .config;
    config.call_log.capture_level = Some(CaptureLevel::Full);
    hub.supervisor.apply(vec![config]).await;
    assert_eq!(hub.status("mock"), Status::Ready);
    let same = hub
        .registry
        .session(&hub.registry.find_alias("mock").unwrap());
    assert!(
        session
            .zip(same)
            .is_some_and(|(a, b)| std::sync::Arc::ptr_eq(&a, &b)),
        "the server kept running"
    );

    call(&client, "mock_echo", json!({ "text": "kept" }))
        .await
        .unwrap();
    let id = hub.registry.calls().list(&CallFilter::default())[0].id;
    let record = hub.registry.calls().get(id).unwrap();
    let request = record.request.unwrap();
    assert_eq!(request.json["name"], "echo", "as sent to the server");
    assert_eq!(request.json["arguments"]["text"], "kept");
    assert_eq!(request.truncated_bytes, 0);
    let response = record.response.unwrap();
    assert_eq!(response.json["content"][0]["text"], "kept");
    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn failures_keep_their_outcome() {
    let mut server = mock("mock");
    server.limits.call_timeout_ms = Some(300);
    let hub = TestHub::start(vec![server], CALL).await;
    let client = hub.client().await;

    call(&client, "mock_fail", json!({})).await.unwrap();
    call(&client, "mock_sleep", json!({ "ms": 3000 }))
        .await
        .unwrap();

    let records = hub.registry.calls().list(&CallFilter::default());
    let outcomes: Vec<Outcome> = records.iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, [Outcome::ProtocolError, Outcome::Timeout]);
    let error = records[0].error.as_ref().unwrap();
    assert!(
        error.message.contains("mock failure on purpose"),
        "{error:?}"
    );
    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn the_hub_s_own_requests_are_recorded_only_at_trace() {
    let mut server = mock("mock");
    server.call_log.capture_level = Some(CaptureLevel::Trace);
    let hub = TestHub::start(vec![server], CALL).await;
    // One health check at least.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let records = hub.registry.calls().list(&CallFilter::default());
    let methods: Vec<&str> = records.iter().map(|r| r.method.as_str()).collect();
    for wanted in [
        "initialize",
        "tools/list",
        "resources/list",
        "prompts/list",
        "ping",
    ] {
        assert!(methods.contains(&wanted), "{wanted} in {methods:?}");
    }
    assert!(records.iter().all(|r| r.origin == Origin::Hub));
    let listed = records.iter().find(|r| r.method == "tools/list").unwrap();
    let full = hub.registry.calls().get(listed.id).unwrap();
    assert!(
        full.response.unwrap().json.is_array(),
        "trace keeps content"
    );
    hub.stop().await;
}

#[tokio::test]
async fn a_flood_of_oversized_results_stays_within_the_bounds() {
    let hub = TestHub::single(CALL).await;
    let calls = hub.registry.calls();
    calls.configure(CallLogSettings {
        default_capture_level: CaptureLevel::Full,
        max_entries_per_server: 500,
        max_bytes_per_server: 1024 * 1024,
        max_bytes_total: 1024 * 1024,
        max_payload_bytes: 64 * 1024,
        max_pinned_per_server: 2,
        ..CallLogSettings::default()
    });
    let client = hub.client().await;

    // Some ordinary history, one of it pinned.
    for i in 0..5 {
        call(
            &client,
            "mock_echo",
            json!({ "text": format!("small {i}") }),
        )
        .await
        .unwrap();
    }
    let history = calls.list(&CallFilter::default());
    calls.pin(history[0].id, true).unwrap();

    // One result far over every cap must not push the history out.
    let huge = "z".repeat(4 * 1024 * 1024);
    call(&client, "mock_echo", json!({ "text": huge }))
        .await
        .unwrap();
    let after = calls.list(&CallFilter::default());
    for old in &history {
        assert!(after.iter().any(|r| r.id == old.id), "history kept");
    }
    let big = calls.get(after.last().unwrap().id).unwrap();
    let response = big.response.unwrap();
    assert!(response.truncated_bytes > 4_000_000, "cut, and says so");
    assert!(big.response_bytes > 4 * 1024 * 1024);

    // A flood: memory stays under the caps; the pinned record stays.
    let large = "y".repeat(200 * 1024);
    for _ in 0..40 {
        call(&client, "mock_echo", json!({ "text": large }))
            .await
            .unwrap();
        assert!(calls.total_bytes() <= 1024 * 1024);
    }
    let after = calls.list(&CallFilter::default());
    assert!(after.iter().any(|r| r.id == history[0].id && r.pinned));
    assert!(
        !after.iter().any(|r| r.id == history[1].id),
        "oldest evicted"
    );
    calls.pin(after[1].id, true).unwrap();
    assert!(calls.pin(after[2].id, true).is_err(), "maxPinnedPerServer");

    // At summary nothing is kept, however large.
    calls.set_default_level(CaptureLevel::Summary);
    call(&client, "mock_echo", json!({ "text": large }))
        .await
        .unwrap();
    let last = calls.list(&CallFilter::default()).pop().unwrap();
    let last = calls.get(last.id).unwrap();
    assert_eq!((last.request, last.response), (None, None));
    assert!(last.response_bytes > 200 * 1024);
    drop(client);
    hub.stop().await;
}
