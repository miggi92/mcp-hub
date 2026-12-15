//! Several servers at once and their lifecycle (ARCHITECTURE.md §4, BACKEND.md
//! §2 `supervisor`): start policies, restart with backoff, giving up, health
//! checks, and draining calls on shutdown (ADR-0022) — against real
//! `mock-mcp-server` processes.

mod common;

use std::time::{Duration, Instant};

use common::*;
use hub_core::config::{
    AuthKind, ConfigValue, HttpAuth, HttpTransport, SecretRef, StartPolicy, Transport,
};
use hub_core::registry::{RegistryEvent, Status};
use rmcp::ServiceError;
use rmcp::serde_json::json;
use tokio::sync::broadcast;

/// Wait for `alias` to reach `wanted` as an event, so a state that lasts only
/// a moment is not missed by polling.
async fn expect_event(
    hub: &TestHub,
    events: &mut broadcast::Receiver<RegistryEvent>,
    alias: &str,
    wanted: Status,
) {
    let id = hub.registry.find_alias(alias).unwrap();
    // A restart spawns a process, so allow for a slow one.
    let deadline = tokio::time::Instant::now() + STARTUP;
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Ok(Ok(RegistryEvent::State { id: got, status })) if got == id && status == wanted => {
                return;
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => panic!("event stream broke: {e}"),
            Err(_) => panic!(
                "{alias} never became {wanted:?}; now {:?}",
                hub.status(alias)
            ),
        }
    }
}

#[tokio::test]
async fn three_servers_run_side_by_side() {
    let hub = TestHub::start(
        vec![mock("alpha"), mock("beta"), mock("gamma")],
        Duration::from_secs(5),
    )
    .await;
    for alias in ["alpha", "beta", "gamma"] {
        assert_eq!(hub.status(alias), Status::Ready);
    }
    let client = hub.client().await;

    let names = tool_names(&client).await;
    for alias in ["alpha", "beta", "gamma"] {
        assert!(names.contains(&format!("{alias}_echo")), "{names:?}");
    }
    let theirs = names.iter().filter(|n| !n.starts_with("hub_")).count();
    assert_eq!(theirs, 3 * 13, "{names:?}");

    let (a, b, c) = tokio::join!(
        call(&client, "alpha_echo", json!({ "text": "a" })),
        call(&client, "beta_echo", json!({ "text": "b" })),
        call(&client, "gamma_echo", json!({ "text": "c" })),
    );
    assert_eq!(text_of(&a.unwrap()), "a");
    assert_eq!(text_of(&b.unwrap()), "b");
    assert_eq!(text_of(&c.unwrap()), "c");

    hub.stop().await;
}

#[tokio::test]
async fn a_crash_restarts_with_backoff_and_leaves_the_others_alone() {
    let hub = TestHub::start(
        vec![mock("alpha"), mock("beta"), mock("gamma")],
        Duration::from_secs(5),
    )
    .await;
    let client = hub.client().await;
    let mut events = hub.registry.subscribe();

    let result = call(&client, "beta_exit", json!({})).await.unwrap();
    assert!(is_error(&result));

    expect_event(&hub, &mut events, "beta", Status::Failed).await;
    expect_event(&hub, &mut events, "beta", Status::Ready).await;

    // Only beta moved.
    let alpha = hub.registry.find_alias("alpha").unwrap();
    let gamma = hub.registry.find_alias("gamma").unwrap();
    while let Ok(RegistryEvent::State { id, status }) = events.try_recv() {
        assert!(id != alpha && id != gamma, "{id} went {status:?}");
    }
    for alias in ["alpha", "gamma"] {
        assert_eq!(hub.status(alias), Status::Ready);
    }

    // The restarted server works, and remembers why it went down.
    let result = call(&client, "beta_echo", json!({ "text": "back" }))
        .await
        .unwrap();
    assert_eq!(text_of(&result), "back");
    let state = hub
        .registry
        .get(&hub.registry.find_alias("beta").unwrap())
        .unwrap()
        .state;
    assert_eq!(state.consecutive_failures, 0);
    assert!(
        state.last_error.unwrap().message.contains("closed"),
        "the crash is kept as the last error"
    );

    hub.stop().await;
}

#[tokio::test]
async fn a_server_that_never_starts_gives_up_after_its_limit() {
    let mut broken = mock_with_args("broken", &["--fail-start"]);
    broken.restart.max_consecutive_failures = 3;
    let hub = TestHub::start(vec![broken, mock("fine")], Duration::from_secs(5)).await;
    let id = hub.registry.find_alias("broken").unwrap();

    let deadline = Instant::now() + STARTUP;
    let state = loop {
        let state = hub.registry.get(&id).unwrap().state;
        if state.status == Status::Failed && state.next_retry_at.is_none() {
            break state;
        }
        assert!(Instant::now() < deadline, "still retrying: {state:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(state.consecutive_failures, 3);
    assert!(state.last_error.is_some());
    assert_eq!(hub.status("fine"), Status::Ready);

    // It stays given up.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(hub.registry.get(&id).unwrap().state.consecutive_failures, 3);

    hub.stop().await;
}

#[tokio::test]
async fn a_server_that_stops_answering_fails_its_health_checks_and_restarts() {
    let hub = TestHub::start(
        vec![mock("stuck"), mock("fine")],
        Duration::from_millis(300),
    )
    .await;
    let client = hub.client().await;
    let mut events = hub.registry.subscribe();

    // The call itself times out; the process stays alive but silent.
    let result = call(&client, "stuck_stall", json!({})).await.unwrap();
    assert!(is_error(&result));

    expect_event(&hub, &mut events, "stuck", Status::Failed).await;
    let state = hub
        .registry
        .get(&hub.registry.find_alias("stuck").unwrap())
        .unwrap()
        .state;
    let error = state.last_error.unwrap().message;
    assert!(error.contains("health checks"), "{error}");

    expect_event(&hub, &mut events, "stuck", Status::Ready).await;
    assert_eq!(hub.status("fine"), Status::Ready);

    hub.stop().await;
}

#[tokio::test]
async fn lazy_servers_start_when_a_client_connects() {
    let mut lazy = mock("later");
    lazy.start_policy = StartPolicy::Lazy;
    let hub = TestHub::start(vec![lazy, mock("now")], Duration::from_secs(5)).await;
    assert_eq!(hub.status("now"), Status::Ready);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(hub.status("later"), Status::Stopped, "no client yet");

    let client = hub.client().await;
    hub.wait_for("later", Status::Ready).await;
    let result = call(&client, "later_echo", json!({ "text": "hi" }))
        .await
        .unwrap();
    assert_eq!(text_of(&result), "hi");

    hub.stop().await;
}

#[tokio::test]
async fn manual_and_disabled_servers_are_not_started() {
    let mut manual = mock("manual");
    manual.start_policy = StartPolicy::Manual;
    let mut disabled = mock("off");
    disabled.enabled = false;
    let hub = TestHub::start(vec![manual, disabled, mock("on")], Duration::from_secs(5)).await;
    let client = hub.client().await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(hub.status("manual"), Status::Stopped);
    assert_eq!(hub.status("off"), Status::Disabled);
    let names = tool_names(&client).await;
    assert!(
        names
            .iter()
            .all(|n| n.starts_with("on_") || n.starts_with("hub_")),
        "{names:?}"
    );

    // A server that is configured but not running says so.
    let result = call(&client, "manual_echo", json!({ "text": "x" }))
        .await
        .unwrap();
    assert!(is_error(&result));
    assert!(
        text_of(&result).starts_with("[manual] is not running"),
        "{}",
        text_of(&result)
    );
    // An alias nobody configured cannot be routed at all.
    let err = call(&client, "nobody_echo", json!({})).await.unwrap_err();
    assert!(matches!(err, ServiceError::McpError(_)), "{err}");

    hub.stop().await;
}

#[tokio::test]
async fn shutdown_lets_a_running_call_finish() {
    // ADR-0022: a hub shutdown drains for drainGraceMs before cancelling.
    let mut hub = TestHub::single(Duration::from_secs(10)).await;
    let client = hub.client().await;

    let pending = tokio::spawn(async move {
        let result = call(&client, "mock_sleep", json!({ "ms": 600 })).await;
        (client, result)
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    hub.request_stop();

    let (_client, result) = pending.await.unwrap();
    let result = result.expect("the call is answered, not dropped");
    assert!(!is_error(&result), "{}", text_of(&result));
    assert_eq!(text_of(&result), "slept 600 ms");

    hub.stopped().await;
    assert_eq!(hub.status("mock"), Status::Stopped);
}

#[tokio::test]
async fn shutdown_cancels_what_outlasts_the_grace_without_hanging() {
    let mut config = mock("mock");
    config.limits.drain_grace_ms = 100;
    let mut hub = TestHub::start(vec![config], Duration::from_secs(60)).await;
    let client = hub.client().await;

    let pending =
        tokio::spawn(async move { call(&client, "mock_sleep", json!({ "ms": 30_000 })).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let started = Instant::now();
    hub.request_stop();
    hub.stopped().await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );

    // Answered with an error or cut off with the connection — never a hang,
    // never a success.
    if let Ok(result) = pending.await.unwrap() {
        assert!(is_error(&result), "{}", text_of(&result));
    }
}

#[tokio::test]
async fn an_entry_that_cannot_run_fails_once_with_the_reason() {
    let mut secret = mock("secret");
    if let Transport::Stdio(stdio) = &mut secret.transport {
        stdio.env.insert(
            "TOKEN".into(),
            ConfigValue::secret(SecretRef("x/token".into())),
        );
    }
    let mut remote = mock("remote");
    remote.transport = Transport::Http(HttpTransport {
        url: "https://mcp.example.com/mcp".into(),
        headers: Default::default(),
        auth: HttpAuth {
            kind: AuthKind::Bearer,
            token_ref: Some(SecretRef("x/bearer".into())),
            ..HttpAuth::default()
        },
        extra: Default::default(),
    });
    let mut oauth = remote.clone();
    oauth.alias = "oauth".into();
    oauth.id = hub_core::ids::ServerId::generate().unwrap();
    if let Transport::Http(http) = &mut oauth.transport {
        http.auth.kind = AuthKind::Oauth;
    }
    let hub = TestHub::start(vec![secret, remote, oauth], Duration::from_secs(5)).await;

    for (alias, needle) in [
        (
            "secret",
            "env TOKEN refers to the secret \"x/token\", which is not set",
        ),
        (
            "remote",
            "auth.tokenRef refers to the secret \"x/bearer\", which is not set",
        ),
    ] {
        let state = hub
            .registry
            .get(&hub.registry.find_alias(alias).unwrap())
            .unwrap()
            .state;
        assert_eq!(state.status, Status::Failed);
        assert_eq!(state.next_retry_at, None, "{alias} must not be retried");
        let message = state.last_error.unwrap().message;
        assert!(message.contains(needle), "{alias}: {message}");
    }

    // One that signs in with OAuth and has no sign-in waits for the person,
    // without contacting the server (ADR-0055).
    let state = hub
        .registry
        .get(&hub.registry.find_alias("oauth").unwrap())
        .unwrap()
        .state;
    assert_eq!(state.status, Status::NeedsAuth);
    assert_eq!(state.next_retry_at, None);
    assert_eq!(state.consecutive_failures, 0);
    let message = state.last_error.unwrap().message;
    assert!(message.contains("nobody has signed in yet"), "{message}");

    hub.stop().await;
}
