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
