//! Calls made by hand (ADR-0015, ADR-0043): the path a client's call takes,
//! recorded with `origin: manual`; arguments checked against the tool's
//! schema before anything is sent; a cancel that reaches the server; and
//! resources, prompts and a ping addressed by the server's own names.

mod common;

use std::time::Duration;

use common::*;
use hub_core::calls::{CallFilter, CallKind, Origin, Outcome};
use hub_core::manual::NotSent;
use hub_core::proxy::Failure;
use rmcp::serde_json::json;

const CALL: Duration = Duration::from_secs(10);

fn never() -> std::future::Pending<()> {
    std::future::pending()
}

#[tokio::test]
async fn a_manual_call_takes_the_client_path_and_is_recorded_as_manual() {
    let hub = TestHub::single(CALL).await;
    let id = hub.registry.find_alias("mock").unwrap();

    let answer = hub
        .proxy
        .manual_tool(&id, "echo", args(json!({ "text": "by hand" })), never())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(text_of(&answer), "by hand");

    let records = hub.registry.calls().list(&CallFilter::default());
    assert_eq!(records.len(), 1, "{records:#?}");
    let record = hub.registry.calls().get(records[0].id).unwrap();
    assert_eq!(record.origin, Origin::Manual);
    assert_eq!(record.kind, CallKind::ToolCall);
    assert_eq!(record.target.as_deref(), Some("mock_echo"));
    assert_eq!(record.original_target.as_deref(), Some("echo"));
    assert_eq!(record.outcome, Outcome::Ok);

    // A tool error is an answer, not a failure.
    let failed = hub
        .proxy
        .manual_tool(&id, "fail", args(json!({})), never())
        .await
        .unwrap();
    assert!(matches!(failed, Err(Failure::Server(_))), "{failed:?}");
    hub.stop().await;
}

#[tokio::test]
async fn arguments_that_do_not_fit_are_not_sent() {
    let hub = TestHub::single(CALL).await;
    let id = hub.registry.find_alias("mock").unwrap();

    let refused = hub
        .proxy
        .manual_tool(&id, "echo", args(json!({ "text": 42 })), never())
        .await;
    let Err(NotSent::Invalid(issues)) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(issues[0].to_string(), "text: must be string, not a number");
    let missing = hub
        .proxy
        .manual_tool(&id, "echo", args(json!({})), never())
        .await;
    assert!(matches!(missing, Err(NotSent::Invalid(_))), "{missing:?}");
    assert!(
        hub.registry.calls().list(&CallFilter::default()).is_empty(),
        "nothing reached the server"
    );

    let unknown = hub
        .proxy
        .manual_tool(&id, "no such tool", args(json!({})), never())
        .await;
    assert!(matches!(unknown, Err(NotSent::NoTarget)), "{unknown:?}");
    let nobody = hub
        .proxy
        .manual_ping(&hub_core::ids::ServerId::generate().unwrap(), never())
        .await;
    assert!(matches!(nobody, Err(NotSent::NoServer)), "{nobody:?}");
    hub.stop().await;
}

#[tokio::test]
async fn a_cancelled_manual_call_is_cancelled_at_the_server() {
    let hub = TestHub::single(CALL).await;
    let id = hub.registry.find_alias("mock").unwrap();

    let cancelled = hub
        .proxy
        .manual_tool(
            &id,
            "sleep",
            args(json!({ "ms": 5000 })),
            tokio::time::sleep(Duration::from_millis(300)),
        )
        .await
        .unwrap();
    assert!(
        matches!(cancelled, Err(Failure::Cancelled)),
        "{cancelled:?}"
    );
    let record = &hub.registry.calls().list(&CallFilter::default())[0];
    assert_eq!(record.outcome, Outcome::Cancelled);

    // The server saw the cancel.
    let mut seen = String::new();
    for _ in 0..50 {
        let counted = hub
            .proxy
            .manual_tool(&id, "cancellations", args(json!({})), never())
            .await
            .unwrap()
            .unwrap();
        seen = text_of(&counted);
        if seen == "1" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(seen, "1");
    hub.stop().await;
}

#[tokio::test]
async fn resources_prompts_and_pings_go_by_the_server_s_own_names() {
    let hub = TestHub::single(CALL).await;
    let id = hub.registry.find_alias("mock").unwrap();

    let read = hub
        .proxy
        .manual_read(&id, "mock://echo/hello", never())
        .await
        .unwrap()
        .unwrap();
    let text = rmcp::serde_json::to_value(&read.contents[0]).unwrap();
    assert_eq!(text["text"], "hello");
    assert_eq!(
        text["uri"], "mcphub://mock/mock://echo/hello",
        "pointed at the hub"
    );

    let prompt = hub
        .proxy
        .manual_prompt(&id, "greet", args(json!({ "name": "Ada" })), never())
        .await
        .unwrap()
        .unwrap();
    assert!(!prompt.messages.is_empty());

    let pong = hub.proxy.manual_ping(&id, never()).await.unwrap();
    assert!(pong.is_ok(), "{pong:?}");

    let kinds: Vec<(CallKind, Origin)> = hub
        .registry
        .calls()
        .list(&CallFilter::default())
        .into_iter()
        .map(|r| (r.kind, r.origin))
        .collect();
    assert_eq!(
        kinds,
        [
            (CallKind::ResourceRead, Origin::Manual),
            (CallKind::PromptGet, Origin::Manual),
            (CallKind::Ping, Origin::Manual),
        ]
    );
    hub.stop().await;
}
