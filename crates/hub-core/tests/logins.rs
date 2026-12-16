//! Failed logins while a server runs (ADR-0038). Servers that log in only
//! when a tool is called report a wrong password in a call's answer or on
//! stderr, sometimes after the call that caused it has ended. Either way the
//! server's `auth.failurePatterns` match, the attempt is counted, and the
//! server is stopped and blocked: no second attempt.

mod common;

use std::time::Duration;

use common::*;
use hub_core::config::{AuthPolicy, ConfigValue, LiteralValue, ServerConfig, Transport};
use hub_core::registry::Status;
use rmcp::serde_json::json;

const CALL: Duration = Duration::from_secs(10);

fn guarded(alias: &str) -> ServerConfig {
    let mut config = mock(alias);
    config.auth = Some(AuthPolicy {
        failure_patterns: vec!["(?i)logon not possible".into()],
        ..AuthPolicy::default()
    });
    with_credentials(config)
}

fn with_credentials(mut config: ServerConfig) -> ServerConfig {
    let Transport::Stdio(stdio) = &mut config.transport else {
        unreachable!("mocks are stdio servers")
    };
    stdio.env.insert(
        "MOCK_PASSWORD".into(),
        ConfigValue::Literal(LiteralValue {
            value: "wrong-on-purpose".into(),
            account: None,
            extra: Default::default(),
        }),
    );
    config
}

fn login(hub: &TestHub, alias: &str) -> (u32, Option<String>) {
    let id = hub.registry.find_alias(alias).unwrap();
    let auth = hub.registry.get(&id).unwrap().state.auth;
    (auth.failures, auth.reason)
}

#[tokio::test]
async fn a_failed_login_in_a_call_s_answer_blocks_the_server() {
    let hub = TestHub::start(vec![guarded("sap"), guarded("other")], CALL).await;
    let client = hub.client().await;

    // An ordinary tool error is not a login.
    let denied = call(&client, "sap_deny", json!({ "text": "no such document" }))
        .await
        .unwrap();
    assert!(is_error(&denied));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(hub.status("sap"), Status::Ready);

    // The client still gets the server's own answer.
    let denied = call(
        &client,
        "sap_deny",
        json!({ "text": "step 2 of 2\nLogon not possible: password rejected" }),
    )
    .await
    .unwrap();
    assert!(text_of(&denied).contains("Logon not possible"));

    hub.wait_for("sap", Status::AuthBlocked).await;
    let (failures, reason) = login(&hub, "sap");
    assert_eq!(failures, 1);
    let reason = reason.unwrap();
    assert!(reason.contains("the answer to a call"), "{reason}");
    assert!(
        reason.contains("Logon not possible: password rejected"),
        "{reason}"
    );
    assert_eq!(hub.status("other"), Status::Ready, "only that server");

    // No second attempt: the server is gone, and a call says why.
    let refused = call(&client, "sap_echo", json!({ "text": "again" })).await;
    let text = match refused {
        Ok(result) => text_of(&result),
        Err(e) => e.to_string(),
    };
    assert!(text.contains("blocked"), "{text}");
    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn a_failed_login_reported_on_stderr_after_the_call_blocks_the_server() {
    let hub = TestHub::start(vec![guarded("sap")], CALL).await;
    let client = hub.client().await;

    // Other output is not a login.
    call(&client, "sap_say", json!({ "text": "fetching cookies" }))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(hub.status("sap"), Status::Ready);

    // The call is answered first; the failure follows on stderr.
    let said = call(
        &client,
        "sap_say",
        json!({ "text": "ERROR: logon not possible after waiting for MFA", "ms": 300 }),
    )
    .await
    .unwrap();
    assert_eq!(text_of(&said), "said");
    hub.wait_for("sap", Status::AuthBlocked).await;
    let (failures, reason) = login(&hub, "sap");
    assert_eq!(failures, 1);
    let reason = reason.unwrap();
    assert!(reason.contains("its stderr"), "{reason}");
    assert!(reason.contains("after waiting for MFA"), "{reason}");
    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn without_patterns_logins_while_running_are_not_guarded_and_say_so() {
    let hub = TestHub::start(vec![with_credentials(mock("bare")), guarded("sap")], CALL).await;
    let client = hub.client().await;

    call(
        &client,
        "bare_deny",
        json!({ "text": "logon not possible" }),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        hub.status("bare"),
        Status::Ready,
        "nothing to match against"
    );

    let described = |alias: &'static str| {
        let client = &client;
        async move {
            let result = call(client, "hub_describe_server", json!({ "alias": alias }))
                .await
                .unwrap();
            let value: rmcp::serde_json::Value =
                rmcp::serde_json::from_str(&text_of(&result)).unwrap();
            value["loginsWhileRunning"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        }
    };
    assert!(described("bare").await.starts_with("not guarded"));
    assert!(described("sap").await.starts_with("guarded: 1 pattern"));
    drop(client);
    hub.stop().await;
}

/// ADR-0061: servers that use the same secret share a login block. The one
/// whose login failed is blocked and counted; the others are stopped before
/// they try the same password, without an attempt of their own.
#[tokio::test]
async fn servers_sharing_a_secret_are_blocked_together() {
    use hub_core::config::Account;
    use hub_core::ids::AccountId;
    use hub_core::secrets::{MemoryStore, Secret, SecretStore};
    use hub_core::supervisor::SupervisorOptions;
    use std::sync::Arc;

    let shared = Account::password_ref_of(&AccountId::generate().unwrap());
    let store = Arc::new(MemoryStore::default());
    store
        .set(&shared, Secret::new(format!("{:x}", std::process::id())))
        .unwrap();
    let sharing = |alias: &str| {
        let mut config = mock(alias);
        config.auth = Some(AuthPolicy {
            failure_patterns: vec!["(?i)logon not possible".into()],
            ..AuthPolicy::default()
        });
        let Transport::Stdio(stdio) = &mut config.transport else {
            unreachable!("mocks are stdio servers")
        };
        stdio
            .env
            .insert("MOCK_PASSWORD".into(), ConfigValue::secret(shared.clone()));
        config
    };
    let hub = TestHub::start_with(
        vec![sharing("notes"), sharing("apihub"), guarded("other")],
        CALL,
        SupervisorOptions {
            secrets: store,
            ..SupervisorOptions::default()
        },
    )
    .await;
    assert_eq!(hub.status("apihub"), Status::Ready);
    let client = hub.client().await;

    call(
        &client,
        "notes_deny",
        json!({ "text": "Logon not possible: password rejected" }),
    )
    .await
    .unwrap();
    hub.wait_for("notes", Status::AuthBlocked).await;
    hub.wait_for("apihub", Status::AuthBlocked).await;
    assert_eq!(login(&hub, "notes").0, 1);
    let (failures, reason) = login(&hub, "apihub");
    assert_eq!(failures, 0, "it never tried");
    let reason = reason.unwrap();
    assert!(reason.contains("blocked with notes"), "{reason}");
    assert!(reason.contains("password rejected"), "{reason}");
    assert_eq!(
        hub.status("other"),
        Status::Ready,
        "it has its own password"
    );

    // Trying one again lifts that one only: each try is one attempt.
    let apihub = hub.registry.find_alias("apihub").unwrap();
    assert!(hub.supervisor.try_again(&apihub).await);
    hub.wait_for("apihub", Status::Ready).await;
    assert_eq!(hub.status("notes"), Status::AuthBlocked);
    drop(client);
    hub.stop().await;
}
