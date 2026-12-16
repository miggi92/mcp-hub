//! Probing before anything authenticates (ADR-0016) and the login budget
//! (ADR-0017, ADR-0034): a wrong password costs exactly one attempt, across a
//! hub restart; an unknown failure of a server with credentials costs two; only
//! a change to the credential lifts a block; an unreachable server waits
//! without touching its credential and recovers by itself.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use hub_core::config::{
    AuthPolicy, ConfigValue, LiteralValue, Probe, ProbeKind, Reachability, ServerConfig, Transport,
};
use hub_core::probe::{ProbeTarget, probe};
use hub_core::registry::Status;
use hub_core::state::StateStore;
use hub_core::supervisor::SupervisorOptions;
use rmcp::serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const CALL: Duration = Duration::from_secs(10);

fn temp_dir() -> PathBuf {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).unwrap();
    let dir = std::env::temp_dir().join(format!("mcp-hub-budget-{}", u64::from_le_bytes(bytes)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn starts(counter: &Path) -> usize {
    std::fs::read_to_string(counter)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

/// A mock that counts its starts in `counter`, with `extra` flags, a
/// password in its environment, and quick retries.
fn counted(alias: &str, counter: &Path, extra: &[&str]) -> ServerConfig {
    let counter = counter.to_str().unwrap();
    let mut args = vec!["--count-starts", counter];
    args.extend_from_slice(extra);
    let mut config = mock_with_args(alias, &args);
    set_env(&mut config, "MOCK_PASSWORD", "wrong");
    config
}

fn set_env(config: &mut ServerConfig, key: &str, value: &str) {
    let Transport::Stdio(stdio) = &mut config.transport else {
        unreachable!("mocks are stdio servers")
    };
    stdio.env.insert(
        key.into(),
        ConfigValue::Literal(LiteralValue {
            value: value.into(),
            account: None,
            extra: Default::default(),
        }),
    );
}

fn with_patterns(mut config: ServerConfig) -> ServerConfig {
    config.auth = Some(AuthPolicy {
        failure_patterns: vec!["(?i)logon not possible".into()],
        lockout_after_attempts: Some(3),
        ..AuthPolicy::default()
    });
    config
}

fn options(state: &Path) -> SupervisorOptions {
    SupervisorOptions {
        state: Arc::new(StateStore::open(state)),
        reprobe_interval: Duration::from_millis(100),
        ..SupervisorOptions::default()
    }
}

fn json_of(result: &rmcp::model::CallToolResult) -> Value {
    rmcp::serde_json::from_str(&text_of(result)).expect("hub tools answer with JSON")
}

fn probe_at(kind: ProbeKind, host: &str, port: Option<u16>, url: Option<&str>) -> Reachability {
    Reachability {
        probe: Some(Probe {
            kind,
            host: Some(host.into()),
            port,
            url: url.map(Into::into),
            timeout_ms: Some(2000),
            extra: Default::default(),
        }),
        hint: Some("Reachable only over the test VPN.".into()),
        extra: Default::default(),
    }
}

/// A port nothing listens on right now.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn a_wrong_password_costs_exactly_one_attempt_across_a_hub_restart() {
    let dir = temp_dir();
    let (counter, state) = (dir.join("starts"), dir.join("state.json"));
    let server = with_patterns(counted("sap", &counter, &["--reject-credentials"]));

    let hub = TestHub::start_with(vec![server.clone()], CALL, options(&state)).await;
    hub.wait_for("sap", Status::AuthBlocked).await;
    assert_eq!(starts(&counter), 1, "one login, then blocked");

    let client = hub.client().await;
    let status = json_of(&call(&client, "hub_status", json!({})).await.unwrap());
    let login = &status["servers"][0]["login"];
    assert_eq!(login["failedAttempts"], 1);
    assert_eq!(login["accountLocksAfter"], 3);
    assert!(
        login["reason"]
            .as_str()
            .unwrap()
            .contains("logon not possible"),
        "{login}"
    );
    let refused = call(&client, "sap_echo", json!({ "text": "hi" }))
        .await
        .unwrap();
    assert!(is_error(&refused));
    assert!(
        text_of(&refused).contains("is blocked"),
        "{}",
        text_of(&refused)
    );
    drop(client);
    hub.stop().await;

    // A new hub run reads the block back and does not try again.
    let hub = TestHub::start_with(vec![server], CALL, options(&state)).await;
    assert_eq!(hub.status("sap"), Status::AuthBlocked);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(starts(&counter), 1, "a hub restart spends no attempt");
    hub.stop().await;
}

#[tokio::test]
async fn an_unknown_failure_with_credentials_is_tried_twice_then_blocked() {
    let dir = temp_dir();
    let counter = dir.join("starts");
    let server = counted("unsure", &counter, &["--fail-start"]);

    let hub = TestHub::start_with(vec![server], CALL, options(&dir.join("state.json"))).await;
    hub.wait_for("unsure", Status::AuthBlocked).await;
    assert_eq!(starts(&counter), 2, "one retry, then blocked");
    let view = hub
        .registry
        .get(&hub.registry.find_alias("unsure").unwrap())
        .unwrap();
    let reason = view.state.auth.reason.unwrap();
    assert!(reason.contains("cannot tell"), "{reason}");
    hub.stop().await;
}

#[tokio::test]
async fn an_unknown_failure_without_credentials_backs_off_as_before() {
    let dir = temp_dir();
    let counter = dir.join("starts");
    let mut server = mock_with_args(
        "plain",
        &["--count-starts", counter.to_str().unwrap(), "--fail-start"],
    );
    server.restart.max_consecutive_failures = 3;

    let hub = TestHub::start_with(vec![server], CALL, options(&dir.join("state.json"))).await;
    wait_until_within(STARTUP, &hub.registry, "plain", |s| {
        s == Status::Failed && starts(&counter) == 3
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(hub.status("plain"), Status::Failed, "never AuthBlocked");
    assert_eq!(starts(&counter), 3);
    hub.stop().await;
}

#[tokio::test]
async fn only_a_change_to_the_credential_lifts_a_block() {
    let dir = temp_dir();
    let (counter, state) = (dir.join("starts"), dir.join("state.json"));
    let server = with_patterns(counted("sap", &counter, &["--reject-credentials"]));
    let hub = TestHub::start_with(vec![server.clone()], CALL, options(&state)).await;
    hub.wait_for("sap", Status::AuthBlocked).await;
    let id = server.id.clone();

    // Not by the model.
    let client = hub.client().await;
    let refused = call(&client, "hub_reconnect", json!({ "alias": "sap" }))
        .await
        .unwrap();
    assert!(is_error(&refused));
    assert!(
        text_of(&refused).contains("fix the credentials"),
        "{}",
        text_of(&refused)
    );
    assert!(!hub.supervisor.restart(&id).await);

    // Not by disabling and enabling.
    let mut off = server.clone();
    off.enabled = false;
    hub.supervisor.apply(vec![off]).await;
    assert_eq!(hub.status("sap"), Status::Disabled);
    hub.supervisor.apply(vec![server.clone()]).await;
    assert_eq!(hub.status("sap"), Status::AuthBlocked);
    assert_eq!(starts(&counter), 1);

    // Not by an edit that leaves the credential as it was (ADR-0057).
    let mut moved = server.clone();
    if let hub_core::config::Transport::Stdio(stdio) = &mut moved.transport {
        stdio.cwd = Some(dir.clone());
    }
    hub.supervisor.apply(vec![moved]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(hub.status("sap"), Status::AuthBlocked);
    assert_eq!(starts(&counter), 1);

    // By a new password.
    let mut fixed = with_patterns(counted("sap", &counter, &[]));
    fixed.id = id.clone();
    set_env(&mut fixed, "MOCK_PASSWORD", "right");
    hub.supervisor.apply(vec![fixed]).await;
    hub.wait_for("sap", Status::Ready).await;
    assert_eq!(starts(&counter), 2);
    assert!(
        !std::fs::read_to_string(&state)
            .unwrap_or_default()
            .contains(&id.to_string()),
        "the record is gone once the credential changed"
    );
    hub.stop().await;
}

/// The UI's "try again" (FRONTEND.md §4): one more attempt, on purpose, and
/// a block again if the credential is still wrong.
#[tokio::test]
async fn try_again_spends_exactly_one_attempt() {
    let dir = temp_dir();
    let (counter, state) = (dir.join("starts"), dir.join("state.json"));
    let server = with_patterns(counted("sap", &counter, &["--reject-credentials"]));
    let hub = TestHub::start_with(vec![server.clone()], CALL, options(&state)).await;
    hub.wait_for("sap", Status::AuthBlocked).await;
    assert_eq!(starts(&counter), 1);

    assert!(hub.supervisor.try_again(&server.id).await);
    hub.wait_for("sap", Status::AuthBlocked).await;
    assert_eq!(starts(&counter), 2, "one attempt, not a retry loop");

    // Nothing to try again for a server that is not blocked.
    let other = mock("other");
    hub.supervisor
        .apply(vec![server.clone(), other.clone()])
        .await;
    hub.wait_for("other", Status::Ready).await;
    assert!(!hub.supervisor.try_again(&other.id).await);
    hub.stop().await;
}

#[tokio::test]
async fn an_unreadable_state_file_blocks_servers_with_credentials_and_is_left_alone() {
    let dir = temp_dir();
    let state = dir.join("state.json");
    std::fs::write(&state, "{ not json").unwrap();
    let counter = dir.join("starts");
    let with_password = counted("secret", &counter, &[]);
    let without = mock("open");

    let hub = TestHub::start_with(vec![with_password, without], CALL, options(&state)).await;
    assert_eq!(hub.status("secret"), Status::AuthBlocked);
    hub.wait_for("open", Status::Ready).await;
    assert_eq!(
        starts(&counter),
        0,
        "no attempt while earlier ones are unknown"
    );
    let view = hub
        .registry
        .get(&hub.registry.find_alias("secret").unwrap())
        .unwrap();
    assert!(view.state.auth.reason.unwrap().contains("state.json"));
    assert_eq!(std::fs::read_to_string(&state).unwrap(), "{ not json");
    hub.stop().await;
}

#[tokio::test]
async fn an_unreachable_server_waits_without_its_credential_and_recovers_by_itself() {
    let dir = temp_dir();
    let counter = dir.join("starts");
    let port = free_port();
    let mut server = counted("vpn", &counter, &[]);
    server.reachability = Some(probe_at(ProbeKind::Tcp, "127.0.0.1", Some(port), None));

    let hub = TestHub::start_with(vec![server], CALL, options(&dir.join("state.json"))).await;
    hub.wait_for("vpn", Status::Unreachable).await;
    assert_eq!(starts(&counter), 0, "not started, so no credential used");

    let client = hub.client().await;
    let status = json_of(&call(&client, "hub_status", json!({})).await.unwrap());
    let probe = &status["servers"][0]["probe"];
    assert_eq!(probe["reachable"], false);
    assert_eq!(probe["target"], format!("tcp 127.0.0.1:{port}"));
    assert_eq!(probe["hint"], "Reachable only over the test VPN.");
    let refused = call(&client, "vpn_echo", json!({ "text": "hi" }))
        .await
        .unwrap();
    let text = text_of(&refused);
    assert!(text.contains("is not reachable from here"), "{text}");
    assert!(text.contains("test VPN"), "{text}");

    // The VPN comes back.
    let _listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    hub.wait_for("vpn", Status::Ready).await;
    assert_eq!(starts(&counter), 1);
    hub.stop().await;
}

#[tokio::test]
async fn an_http_probe_sends_a_bare_head_and_takes_401_as_reachable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0u8; 1024];
        let n = socket.read(&mut request).await.unwrap();
        socket
            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        String::from_utf8_lossy(&request[..n]).into_owned()
    });

    let url = format!("http://127.0.0.1:{port}/mcp?x=1");
    let target = ProbeTarget::Http {
        url: url::Url::parse(&url).unwrap(),
    };
    probe(&target, Duration::from_secs(5))
        .await
        .expect("a 401 proves the host is there");
    let request = seen.await.unwrap();
    // The root, never the configured path or query (ADR-0057).
    assert!(request.starts_with("HEAD / HTTP/1.1\r\n"), "{request}");
    assert!(
        !request.to_ascii_lowercase().contains("authorization"),
        "{request}"
    );
    assert!(
        !request.to_ascii_lowercase().contains("cookie"),
        "{request}"
    );
}

#[tokio::test]
async fn a_tls_probe_accepts_a_certificate_it_would_not_trust_but_not_plain_tcp() {
    use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio_rustls::rustls::{ServerConfig as TlsServerConfig, crypto};

    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        certified.signing_key.serialize_der(),
    ));
    #[allow(deprecated)] // the test's own TLS server; see probe.rs
    let provider = Arc::new(crypto::ring::default_provider());
    let config = TlsServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        if let Ok(mut tls) = acceptor.accept(socket).await {
            let _ = tls.shutdown().await;
        }
    });
    let target = ProbeTarget::Tls {
        host: "localhost".into(),
        port,
    };
    probe(&target, Duration::from_secs(5))
        .await
        .expect("a self-signed certificate still proves reachability");

    let plain = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = plain.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = plain.accept().await.unwrap();
        let _ = socket.write_all(b"SSH-2.0-OpenSSH_9.6\r\n").await;
    });
    let target = ProbeTarget::Tls {
        host: "localhost".into(),
        port,
    };
    let why = probe(&target, Duration::from_secs(5)).await.unwrap_err();
    assert!(why.contains("not with TLS"), "{why}");
}
