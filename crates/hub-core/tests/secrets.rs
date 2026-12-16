//! Secret references in a server's entry (ADR-0039): resolved from the store
//! for each start and handed to the process, or a clear failure when one is
//! not set, with no login counted.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use hub_core::config::{ConfigValue, SecretRef, ServerConfig, Transport};
use hub_core::ids::AccountId;
use hub_core::registry::Status;
use hub_core::secrets::{MemoryStore, Secret, SecretStore};
use hub_core::supervisor::SupervisorOptions;
use rmcp::serde_json::json;

const CALL: Duration = Duration::from_secs(10);

fn with_secret_env(mut config: ServerConfig, key: &str, reference: &SecretRef) -> ServerConfig {
    let Transport::Stdio(stdio) = &mut config.transport else {
        unreachable!("mocks are stdio servers")
    };
    stdio
        .env
        .insert(key.into(), ConfigValue::secret(reference.clone()));
    config
}

#[tokio::test]
async fn a_secret_reaches_the_server_s_environment() {
    let store = Arc::new(MemoryStore::default());
    let server = mock("sap");
    let reference = SecretRef(format!("{}/SAP_PASSWORD", server.id.as_str()));
    store
        .set(&reference, Secret::new("canary-7c1f-not-for-claude"))
        .unwrap();
    let server = with_secret_env(server, "SAP_PASSWORD", &reference);
    let hub = TestHub::start_with(
        vec![server],
        CALL,
        SupervisorOptions {
            secrets: store,
            ..SupervisorOptions::default()
        },
    )
    .await;
    let client = hub.client().await;

    let answer = call(
        &client,
        "sap_env_is",
        json!({ "name": "SAP_PASSWORD", "value": "canary-7c1f-not-for-claude" }),
    )
    .await
    .unwrap();
    assert_eq!(text_of(&answer), "yes");

    // How the server runs names the reference, never the value.
    let described = call(&client, "hub_describe_server", json!({ "alias": "sap" }))
        .await
        .unwrap();
    let text = text_of(&described);
    assert!(text.contains(&reference.0), "{text}");
    assert!(!text.contains("canary-7c1f"), "{text}");

    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn a_secret_that_is_not_set_fails_the_server_without_counting_a_login() {
    let server = mock("sap");
    let reference = SecretRef(format!("{}/SAP_PASSWORD", server.id.as_str()));
    let server = with_secret_env(server, "SAP_PASSWORD", &reference);
    let hub = TestHub::start(vec![server], CALL).await;

    hub.wait_for("sap", Status::Failed).await;
    let state = hub
        .registry
        .get(&hub.registry.find_alias("sap").unwrap())
        .unwrap()
        .state;
    let message = state.last_error.unwrap().message;
    assert!(
        message.contains(&format!(
            "env SAP_PASSWORD refers to the secret {:?}, which is not set",
            reference.0
        )),
        "{message}"
    );
    assert!(
        message.ends_with("enter it in the server's form in mcp-hub"),
        "{message}"
    );
    assert_eq!(state.next_retry_at, None, "not retried");
    assert_eq!(state.auth.failures, 0, "no credential was used");
    hub.stop().await;
}

#[tokio::test]
async fn a_missing_account_password_points_at_the_accounts_settings() {
    let server = mock("sap");
    let account = AccountId::generate().unwrap();
    let reference = SecretRef(format!("account/{account}/password"));
    let server = with_secret_env(server, "SAP_PASSWORD", &reference);
    let hub = TestHub::start(vec![server], CALL).await;

    hub.wait_for("sap", Status::Failed).await;
    let message = hub
        .registry
        .get(&hub.registry.find_alias("sap").unwrap())
        .unwrap()
        .state
        .last_error
        .unwrap()
        .message;
    assert!(
        message.ends_with("enter the account's password again in Settings, Accounts"),
        "{message}"
    );
    hub.stop().await;
}
