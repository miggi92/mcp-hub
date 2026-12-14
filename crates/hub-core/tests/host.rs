//! The hub as the app starts it (ARCHITECTURE.md §3.1): from a config
//! directory to serving, and back.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::*;
use hub_core::config::{ConfigFile, ConfigPaths, ConfigStore};
use hub_core::host::{Host, HostOptions, HubState, StartError};
use hub_core::registry::Status;
use hub_core::secrets::MemoryStore;
use hub_ipc::RuntimeDescriptor;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).unwrap();
        let dir = std::env::temp_dir().join(format!("mcp-hub-host-{}", u64::from_le_bytes(suffix)));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn a_host_serves_its_config_holds_the_endpoint_and_cleans_up() {
    init_logging();
    let dir = Dir::new();
    let paths = ConfigPaths::in_dir(&dir.0.join("config"));
    std::fs::create_dir_all(dir.0.join("config")).unwrap();
    ConfigStore::open(paths.clone())
        .save(ConfigFile {
            servers: vec![mock("one")],
            ..ConfigFile::default()
        })
        .unwrap();
    let options = HostOptions {
        paths,
        endpoint: unique_endpoint(),
        runtime_dir: dir.0.join("runtime"),
        work_root: Some(dir.0.join("work")),
        secrets: Some(Arc::new(MemoryStore::default())),
    };
    std::fs::create_dir_all(&options.runtime_dir).unwrap();

    let host = Host::start(options.clone()).await.unwrap();
    let descriptor = RuntimeDescriptor::read_from(&options.runtime_dir).unwrap();
    assert_eq!(descriptor.pid, std::process::id());
    assert_eq!(&descriptor.endpoint, host.endpoint());

    let id = host.registry().find_alias("one").unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while host.registry().get(&id).unwrap().state.status != Status::Ready {
        assert!(tokio::time::Instant::now() < deadline, "never ready");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let summary = host.summary();
    assert_eq!(summary.state, HubState::Ready);
    assert_eq!((summary.servers, summary.serving), (1, 1));

    // Switching it off and on goes through config.json and applies at once.
    host.set_enabled(&id, false).await.unwrap();
    assert_eq!(
        host.registry().get(&id).unwrap().state.status,
        Status::Disabled
    );
    let written = ConfigStore::open(options.paths.clone());
    assert!(!written.config().unwrap().servers[0].enabled);
    host.set_enabled(&id, true).await.unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while host.registry().get(&id).unwrap().state.status != Status::Ready {
        assert!(tokio::time::Instant::now() < deadline, "never ready again");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // The bind is the single-instance lock (ADR-0026).
    match Host::start(options.clone()).await {
        Err(StartError::AlreadyRunning(endpoint)) => assert_eq!(&endpoint, host.endpoint()),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("a second hub started"),
    }

    let registry = host.registry().clone();
    host.shutdown().await;
    assert!(RuntimeDescriptor::read_from(&options.runtime_dir).is_err());
    assert!(!registry.get(&id).unwrap().state.status.serves());

    // The endpoint is free again.
    Host::start(options).await.unwrap().shutdown().await;
}

/// Made up at run time: a literal that looks like a password would be
/// reported by secret scanners.
fn made_up() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).unwrap();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn servers_added_edited_and_removed_from_the_app_run_at_once() {
    use hub_core::config::{ConfigValue, StartPolicy, Transport};
    use hub_core::secrets::{Secret, SecretStore};
    use hub_core::secrets_admin::reference_for;
    use hub_core::server_admin::{Draft, DraftTransport, DraftValue, EditError, NewValue};

    init_logging();
    let dir = Dir::new();
    let paths = ConfigPaths::in_dir(&dir.0.join("config"));
    ConfigStore::open(paths.clone())
        .save(ConfigFile::default())
        .unwrap();
    let store = Arc::new(MemoryStore::default());
    let options = HostOptions {
        paths: paths.clone(),
        endpoint: unique_endpoint(),
        runtime_dir: dir.0.join("runtime"),
        work_root: Some(dir.0.join("work")),
        secrets: Some(store.clone()),
    };
    std::fs::create_dir_all(&options.runtime_dir).unwrap();
    let host = Host::start(options).await.unwrap();

    let token = made_up();
    let draft = |alias: &str, value: NewValue| Draft {
        alias: alias.into(),
        display_name: Some("Mock".into()),
        description: None,
        enabled: true,
        start_policy: StartPolicy::Eager,
        transport: DraftTransport::Stdio {
            command: MOCK.into(),
            args: vec![],
            cwd: None,
        },
        values: vec![DraftValue {
            name: "MOCK_TOKEN".into(),
            value,
        }],
        hint: None,
    };
    let ready = |id| {
        let registry = host.registry().clone();
        async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            while registry.get(&id).unwrap().state.status != Status::Ready {
                assert!(tokio::time::Instant::now() < deadline, "never ready");
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
    };

    // Added: the value goes to the store, the file holds a reference, and the
    // server starts without waiting for the file watcher.
    let id = host
        .add_server(draft("mock", NewValue::Secret(Secret::new(token.as_str()))))
        .await
        .unwrap();
    ready(id.clone()).await;
    let reference = reference_for(&id, "MOCK_TOKEN");
    assert_eq!(store.get(&reference).unwrap().expose(), token);
    let on_disk = std::fs::read_to_string(&paths.file).unwrap();
    assert!(!on_disk.contains(&token));

    // A second server under the same alias is refused, with the field named.
    match host
        .add_server(draft("mock", NewValue::Literal("x".into())))
        .await
    {
        Err(EditError::Invalid(issues)) => assert_eq!(issues[0].path, "alias"),
        other => panic!("{other:?}"),
    }

    // Renamed, the value kept as it was.
    host.update_server(&id, draft("renamed", NewValue::Keep))
        .await
        .unwrap();
    assert_eq!(host.registry().find_alias("renamed"), Some(id.clone()));
    let config = ConfigStore::open(paths.clone()).config().unwrap().clone();
    let Transport::Stdio(stdio) = &config.servers[0].transport else {
        unreachable!()
    };
    assert!(matches!(&stdio.env["MOCK_TOKEN"], ConfigValue::Secret(s) if s.reference == reference));
    let shown = host.shown_values(&id).unwrap();
    assert!(shown[0].secret && shown[0].set);

    // Removed with its secrets.
    host.remove_server(&id, true).await.unwrap();
    assert!(host.registry().get(&id).is_none());
    assert!(store.list().unwrap().is_empty());
    host.shutdown().await;
}

#[tokio::test]
async fn settings_say_what_waits_for_a_restart_and_secrets_move_to_the_vault() {
    use hub_core::config::{CaptureLevel, SecretBackend};
    use hub_core::host::MigrateError;
    use hub_core::secrets::{Secret, SecretStore};
    use hub_core::secrets_admin::reference_for;
    use hub_core::vault::FileVaultStore;

    init_logging();
    let dir = Dir::new();
    let config_dir = dir.0.join("config");
    let paths = ConfigPaths::in_dir(&config_dir);
    let server = mock("one");
    let reference = reference_for(&server.id, "TOKEN");
    ConfigStore::open(paths.clone())
        .save(ConfigFile {
            servers: vec![server],
            ..ConfigFile::default()
        })
        .unwrap();
    let store = Arc::new(MemoryStore::default());
    let value = made_up();
    store.set(&reference, Secret::new(value.as_str())).unwrap();
    let options = HostOptions {
        paths: paths.clone(),
        endpoint: unique_endpoint(),
        runtime_dir: dir.0.join("runtime"),
        work_root: Some(dir.0.join("work")),
        secrets: Some(store),
    };
    std::fs::create_dir_all(&options.runtime_dir).unwrap();
    let host = Host::start(options).await.unwrap();

    // The call log follows at once; a probe timeout waits for a restart.
    let waiting = host
        .update_settings(|s| s.call_log.default_capture_level = CaptureLevel::Full)
        .await
        .unwrap();
    assert!(!waiting);
    let waiting = host
        .update_settings(|s| s.reachability.probe_timeout_ms = 5000)
        .await
        .unwrap();
    assert!(waiting);
    assert!(host.settings().unwrap().1);
    assert!(
        host.update_settings(|s| s.default_call_timeout_ms = 0)
            .await
            .is_err()
    );

    // Without a password nothing moves; with one, a vault is created.
    assert!(matches!(
        host.migrate_secrets(SecretBackend::FileVault, None),
        Err(MigrateError::NeedsPassword)
    ));
    let password = Secret::new(made_up().as_str());
    let migrated = host
        .migrate_secrets(SecretBackend::FileVault, Some(&password))
        .unwrap();
    assert_eq!(migrated.moved, 1);
    let (settings, waiting) = host.settings().unwrap();
    assert_eq!(settings.secret_backend, SecretBackend::FileVault);
    assert!(waiting);
    let vault = FileVaultStore::for_hub(&config_dir);
    vault.unlock(&password).unwrap();
    assert_eq!(vault.get(&reference).unwrap().expose(), value);
    host.shutdown().await;
}

#[tokio::test]
async fn the_sap_template_installs_three_times_each_with_its_own_password() {
    use hub_core::catalog::{Catalog, OFFICIAL};
    use hub_core::config::{ConfigValue, StartPolicy, Transport};
    use hub_core::secrets::SecretStore;
    use hub_core::server_admin::EditError;

    init_logging();
    let dir = Dir::new();
    let paths = ConfigPaths::in_dir(&dir.0.join("config"));
    ConfigStore::open(paths.clone())
        .save(ConfigFile::default())
        .unwrap();
    let store = Arc::new(MemoryStore::default());
    let options = HostOptions {
        paths: paths.clone(),
        endpoint: unique_endpoint(),
        runtime_dir: dir.0.join("runtime"),
        work_root: Some(dir.0.join("work")),
        secrets: Some(store.clone()),
    };
    std::fs::create_dir_all(&options.runtime_dir).unwrap();
    let host = Host::start(options).await.unwrap();
    let entry = Catalog::bundled().find(OFFICIAL, "sap-abap-adt").unwrap();
    let values = |system: &str, password: &str| {
        serde_json::json!({
            "systemId": system,
            "host": format!("https://sap-{}.example.com:44300", system.to_lowercase()),
            "username": "DEVELOPER",
            "password": password,
        })
        .as_object()
        .unwrap()
        .clone()
    };

    let mut installed = Vec::new();
    for system in ["DEV", "QAS", "PRD"] {
        let password = made_up();
        let preview = host
            .preview_entry(entry, &values(system, &password))
            .unwrap();
        assert!(preview.issues.is_empty(), "{:?}", preview.issues);
        let id = host
            .instantiate(entry, &values(system, &password))
            .await
            .unwrap();
        installed.push((id, password));
    }

    let on_disk = std::fs::read_to_string(&paths.file).unwrap();
    let file = ConfigStore::open(paths.clone()).config().unwrap().clone();
    for ((id, password), alias) in installed.iter().zip(["sap-dev", "sap-qas", "sap-prd"]) {
        assert!(
            !on_disk.contains(password.as_str()),
            "no password in config.json"
        );
        let server = file.servers.iter().find(|s| &s.id == id).unwrap();
        assert_eq!(server.alias, alias);
        assert_eq!(server.start_policy, StartPolicy::Lazy);
        assert_eq!(
            server.auth.as_ref().unwrap().lockout_after_attempts,
            Some(3)
        );
        assert!(server.reachability.as_ref().unwrap().probe.is_some());
        let origin = server.origin.as_ref().unwrap();
        assert_eq!(
            (origin.template_id.as_str(), origin.source_id.as_str()),
            ("sap-abap-adt", OFFICIAL)
        );
        assert!(!origin.parameters.contains_key("password"));
        let Transport::Stdio(stdio) = &server.transport else {
            panic!("stdio")
        };
        let ConfigValue::Secret(secret) = &stdio.env["SAP_PASSWORD"] else {
            panic!("a reference")
        };
        assert_eq!(
            store.get(&secret.reference).unwrap().expose(),
            password.as_str()
        );
    }

    // The same system again: refused, with the next free alias named.
    let again = values("DEV", &made_up());
    let preview = host.preview_entry(entry, &again).unwrap();
    assert_eq!(preview.free_alias.as_deref(), Some("sap-dev-2"));
    assert_eq!(preview.issues.len(), 1, "{:?}", preview.issues);
    match host.instantiate(entry, &again).await {
        Err(EditError::Invalid(issues)) => assert!(issues[0].message.contains("sap-dev-2")),
        other => panic!("{other:?}"),
    }
    let mut renamed = again.clone();
    renamed.insert("alias".into(), "sap-dev-2".into());
    host.instantiate(entry, &renamed).await.unwrap();
    host.shutdown().await;
}
