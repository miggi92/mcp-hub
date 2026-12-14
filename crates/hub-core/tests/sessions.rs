//! The clients connected right now (ADR-0044): a bridge connection is listed
//! with the name its client gave, its calls are counted, and it leaves the
//! list when it closes. A call made by hand is not a client.

mod common;

use std::time::Duration;

use common::*;
use rmcp::serde_json::json;

const CALL: Duration = Duration::from_secs(10);

async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

#[tokio::test]
async fn a_connected_client_is_listed_counted_and_forgotten() {
    let hub = TestHub::single(CALL).await;
    let sessions = hub.registry.sessions().clone();
    let changes = sessions.subscribe();
    assert_eq!(sessions.count(), 0);

    let client = hub.client().await;
    until("the client introduced itself", || {
        sessions.list().first().is_some_and(|c| c.name.is_some())
    })
    .await;
    assert!(changes.has_changed().unwrap());
    let listed = sessions.list();
    assert_eq!(listed.len(), 1);
    let expected = rmcp::model::Implementation::from_build_env();
    assert_eq!(listed[0].name.as_deref(), Some(expected.name.as_str()));
    assert_eq!(
        listed[0].version.as_deref(),
        Some(expected.version.as_str())
    );

    call(&client, "mock_echo", json!({ "text": "one" }))
        .await
        .unwrap();
    call(&client, "mock_echo", json!({ "text": "two" }))
        .await
        .unwrap();
    // Listing is not a call.
    tool_names(&client).await;
    assert_eq!(sessions.list()[0].calls, 2);

    // A call made by hand belongs to no session.
    let id = hub.registry.find_alias("mock").unwrap();
    hub.proxy
        .manual_tool(&id, "echo", args(json!({ "text": "by hand" })), async {
            std::future::pending::<()>().await
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sessions.list()[0].calls, 2);

    client.cancel().await.unwrap();
    until("the session ended", || sessions.count() == 0).await;
    hub.stop().await;
}

#[tokio::test]
async fn two_clients_are_two_sessions() {
    let hub = TestHub::single(CALL).await;
    let sessions = hub.registry.sessions().clone();
    let first = hub.client().await;
    let second = hub.client().await;
    until("both are listed", || sessions.count() == 2).await;

    call(&second, "mock_echo", json!({ "text": "x" }))
        .await
        .unwrap();
    let listed = sessions.list();
    assert_eq!(listed[0].calls, 0);
    assert_eq!(listed[1].calls, 1);
    assert_ne!(listed[0].id, listed[1].id);

    first.cancel().await.unwrap();
    until("one is left", || sessions.count() == 1).await;
    assert_eq!(sessions.list()[0].calls, 1);
    second.cancel().await.unwrap();
    hub.stop().await;
}
