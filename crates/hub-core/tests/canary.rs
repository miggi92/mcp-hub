//! M3's "Done when" (ROADMAP.md): no secret value appears in anything the hub
//! produces. A canary goes in the way a user puts a credential in, through a
//! `.env` import into the file vault, and a server that leaks it on stderr and
//! in its answers is called. Then every artifact is searched for it:
//! `config.json` and its backups, the vault, `state.json`, the log, the call
//! log at `full`, the stderr buffer, what the hub's own tools tell a client,
//! the diagnostics bundle with payloads (ADR-0045), and the call log's files
//! on disk (ADR-0046). The call-log export
//! carries the same records as the call log, reshaped for the window.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use hub_core::calls::CallFilter;
use hub_core::config::{CaptureLevel, ConfigFile, ConfigPaths, ConfigStore, SecretBackend};
use hub_core::diagnostics;
use hub_core::secrets::Secret;
use hub_core::secrets_admin;
use hub_core::state::StateStore;
use hub_core::supervisor::SupervisorOptions;
use hub_core::vault::{FileVaultStore, VAULT_FILE_NAME, VaultParams};
use rmcp::serde_json::json;

const CALL: Duration = Duration::from_secs(10);

/// Everything the hub logs, at debug for the servers' stderr.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).unwrap();
        let dir =
            std::env::temp_dir().join(format!("mcp-hub-canary-{}", u64::from_le_bytes(suffix)));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every file under `dir`, with its content.
fn files(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            found.push((path, text));
        }
    }
    found
}

#[tokio::test]
async fn no_artifact_the_hub_produces_holds_a_secret_value() {
    let log = Log::default();
    let writer = log.clone();
    // Before the test hub sets up its own, which then stays out.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "info,downstream.stderr=debug,rmcp=warn",
        ))
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .init();

    // The user's side: a config with the file vault, and a .env to import.
    let config_dir = Dir::new();
    let paths = ConfigPaths::in_dir(&config_dir.0);
    let mut server = mock("sap");
    // `trace`: payloads and every raw frame, the most the log can hold.
    server.call_log.capture_level = Some(CaptureLevel::Trace);
    // And every call written to disk (ADR-0046).
    server.call_log.persist_to_disk = true;
    let mut config = ConfigStore::open(paths.clone());
    let mut file = ConfigFile {
        servers: vec![server],
        ..ConfigFile::default()
    };
    file.settings.secret_backend = SecretBackend::FileVault;
    config.save(file).unwrap();

    let vault = Arc::new(FileVaultStore::with_params(
        config_dir.0.join(VAULT_FILE_NAME),
        VaultParams::FOR_TESTS,
    ));
    // Made up at run time: literals that look like passwords would be
    // reported by secret scanners.
    let mut canary = [0u8; 12];
    getrandom::fill(&mut canary).unwrap();
    let canary: String = canary.iter().map(|b| format!("{b:02x}")).collect();
    let canary = format!("canary-{canary}");
    let mut password = [0u8; 12];
    getrandom::fill(&mut password).unwrap();
    let password: String = password.iter().map(|b| format!("{b:02x}")).collect();
    vault.create(&Secret::new(password.as_str())).unwrap();
    secrets_admin::import(
        &mut config,
        vault.as_ref(),
        "sap",
        &format!("SAP_USER=S0001\nSAP_PASSWORD={canary}\n"),
    )
    .unwrap();

    // The hub's side.
    let servers = config.config().unwrap().servers.clone();
    let hub = TestHub::start_with(
        servers,
        CALL,
        SupervisorOptions {
            secrets: vault.clone(),
            state: Arc::new(StateStore::open(&paths.state)),
            ..SupervisorOptions::default()
        },
    )
    .await;
    let call_files = config_dir.0.join("call-log");
    hub.registry.calls().open_files(&call_files).unwrap();
    let client = hub.client().await;

    // The server leaks: in its answer, which the client gets as sent, and on
    // stderr.
    let leaked = call(&client, "sap_env_leak", json!({ "name": "SAP_PASSWORD" }))
        .await
        .unwrap();
    assert_eq!(text_of(&leaked), canary, "the server did leak it");
    let id = hub.registry.find_alias("sap").unwrap();
    let tail = hub.registry.stderr(&id).unwrap();
    let deadline = tokio::time::Instant::now() + CALL;
    while !tail.last(20).iter().any(|l| l.contains("SAP_PASSWORD=")) {
        assert!(tokio::time::Instant::now() < deadline, "no stderr line");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut produced: Vec<(String, String)> = Vec::new();
    for tool in ["hub_status", "hub_list_servers"] {
        let answer = call(&client, tool, json!({})).await.unwrap();
        produced.push((tool.into(), text_of(&answer)));
    }
    let described = call(&client, "hub_describe_server", json!({ "alias": "sap" }))
        .await
        .unwrap();
    produced.push(("hub_describe_server".into(), text_of(&described)));
    produced.push(("stderr buffer".into(), tail.last(100).join("\n")));
    let calls = hub.registry.calls();
    for record in calls.list(&CallFilter::default()) {
        let full = calls.get(record.id).unwrap();
        produced.push((
            format!("call log {}", record.method),
            rmcp::serde_json::to_string(&full).unwrap(),
        ));
    }
    produced.push((
        "frame stream".into(),
        rmcp::serde_json::to_string(&calls.stream(&id)).unwrap(),
    ));

    drop(client);
    let registry = hub.registry.clone();
    hub.stop().await;
    registry.calls().flush_files();
    let on_disk: String = files(&call_files)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert!(
        on_disk.contains("sap_env_leak") && on_disk.contains("\"frames\":[{"),
        "the call went to disk with its frames"
    );

    produced.push(("log".into(), log.text()));
    // The bundle reads the file log; this one is what the hub logged.
    let logs = config_dir.0.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("mcp-hub.2026-12-14.log"), log.text()).unwrap();
    let bundle = diagnostics::bundle(
        &registry,
        &diagnostics::Sources {
            config_file: &paths.file,
            log_dir: Some(&logs),
            hub: json!({ "state": "ready" }),
            include_payloads: true,
        },
    )
    .to_string();
    assert!(
        bundle.contains("SAP_PASSWORD=[redacted]") && bundle.contains("\"frames\":[{"),
        "the bundle holds the masked log and the call's frames"
    );
    produced.push(("diagnostics bundle".into(), bundle));
    for (path, text) in files(&config_dir.0) {
        produced.push((path.display().to_string(), text));
    }

    // The search only means something if those artifacts saw the leak.
    let logged = log.text();
    assert!(
        logged.contains("SAP_PASSWORD=[redacted]"),
        "the leak reached the log, masked"
    );
    assert!(
        produced
            .iter()
            .any(|(what, text)| what.starts_with("call log tools/call")
                && text.contains("[redacted]")
                && text.contains("\"frames\":[{")),
        "the leaking call was recorded with its frames, masked"
    );
    for (what, text) in &produced {
        assert!(
            !text.contains(&canary),
            "{what} holds the secret value:\n{text}"
        );
        assert!(
            !text.contains(&password),
            "{what} holds the master password"
        );
    }
    // And the values are where they belong.
    assert!(
        produced
            .iter()
            .any(|(what, _)| what.ends_with(VAULT_FILE_NAME))
    );
}
