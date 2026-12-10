//! Redaction at capture (ADR-0039): what a server's run must not show is
//! masked before its stderr, its calls or its login failures are kept, so
//! neither `hub_describe_server` nor the call log nor `state.json` can hand it
//! to a client.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use hub_core::calls::CallFilter;
use hub_core::config::{AuthPolicy, CaptureLevel, ConfigValue, SecretRef, ServerConfig, Transport};
use hub_core::registry::Status;
use hub_core::secrets::{MemoryStore, Secret, SecretStore};
use hub_core::supervisor::SupervisorOptions;
use rmcp::serde_json::json;

const CALL: Duration = Duration::from_secs(10);
const CANARY: &str = "canary-9e2d-not-for-claude";
const LITERAL: &str = "literal-5b8a-in-the-file";

/// A mock with one secret from the store and one literal credential.
async fn hub_with_credentials(mut config: ServerConfig) -> TestHub {
    let store = Arc::new(MemoryStore::default());
    let reference = SecretRef(format!("{}/SAP_PASSWORD", config.id.as_str()));
    store.set(&reference, Secret::new(CANARY)).unwrap();
    let Transport::Stdio(stdio) = &mut config.transport else {
        unreachable!("mocks are stdio servers")
    };
    stdio
        .env
        .insert("SAP_PASSWORD".into(), ConfigValue::secret(reference));
    stdio
        .env
        .insert("OTHER_TOKEN".into(), ConfigValue::literal(LITERAL));
    TestHub::start_with(
        vec![config],
        CALL,
        SupervisorOptions {
            secrets: store,
            ..SupervisorOptions::default()
        },
    )
    .await
}

#[tokio::test]
async fn a_server_that_echoes_its_credentials_on_stderr_cannot_show_them() {
    let hub = hub_with_credentials(mock("sap")).await;
    let client = hub.client().await;

    call(
        &client,
        "sap_say",
        json!({ "text": format!("logging in with {CANARY} and {LITERAL}") }),
    )
    .await
    .unwrap();
    let id = hub.registry.find_alias("sap").unwrap();
    let tail = hub.registry.stderr(&id).unwrap();
    let deadline = tokio::time::Instant::now() + CALL;
    let line = loop {
        if let Some(line) = tail.last(10).into_iter().find(|l| l.contains("logging in")) {
            break line;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the line never came"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(line, "logging in with [redacted] and [redacted]");

    let described = call(&client, "hub_describe_server", json!({ "alias": "sap" }))
        .await
        .unwrap();
    let text = text_of(&described);
    assert!(text.contains("logging in with [redacted]"), "{text}");
    assert!(!text.contains(CANARY), "{text}");
    assert!(!text.contains(LITERAL), "{text}");

    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn the_call_log_keeps_payloads_masked() {
    let mut config = mock("sap");
    config.call_log.capture_level = Some(CaptureLevel::Full);
    let hub = hub_with_credentials(config).await;
    let client = hub.client().await;

    let answer = call(
        &client,
        "sap_echo",
        json!({ "text": format!("{CANARY} / {LITERAL}") }),
    )
    .await
    .unwrap();
    // The client gets the server's answer as it was: masking is for what
    // the hub keeps.
    assert!(text_of(&answer).contains(CANARY));

    let calls = hub.registry.calls();
    let echo = calls
        .list(&CallFilter::default())
        .into_iter()
        .find(|r| r.target.as_deref() == Some("sap_echo"))
        .expect("the call is recorded");
    let record = calls.get(echo.id).unwrap();
    let kept = serde_json::to_string(&record).unwrap();
    assert!(!kept.contains(CANARY), "{kept}");
    assert!(!kept.contains(LITERAL), "{kept}");
    assert_eq!(record.request.unwrap().redactions, 2);
    assert_eq!(record.response.unwrap().redactions, 2);

    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn a_login_failure_is_kept_without_the_credential_it_quotes() {
    let mut config = mock("sap");
    config.auth = Some(AuthPolicy {
        failure_patterns: vec!["(?i)logon not possible".into()],
        ..AuthPolicy::default()
    });
    let hub = hub_with_credentials(config).await;
    let client = hub.client().await;

    call(
        &client,
        "sap_deny",
        json!({ "text": format!("Logon not possible: {CANARY} was rejected") }),
    )
    .await
    .unwrap();
    hub.wait_for("sap", Status::AuthBlocked).await;

    let id = hub.registry.find_alias("sap").unwrap();
    let state = hub.registry.get(&id).unwrap().state;
    let reason = state.auth.reason.unwrap();
    assert!(
        reason.contains("Logon not possible: [redacted] was rejected"),
        "{reason}"
    );
    let shown = state.last_error.unwrap().message;
    assert!(!shown.contains(CANARY), "{shown}");

    drop(client);
    hub.stop().await;
}
