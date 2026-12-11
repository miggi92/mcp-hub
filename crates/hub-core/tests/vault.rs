//! The file vault as the hub's store (ADR-0005, ADR-0039, ARCHITECTURE.md
//! §3.1): while it is locked, a server that needs a secret waits in
//! `NeedsUnlock`, with nothing counted against it, and starts once the vault
//! is unlocked. Servers without secrets do not wait.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use hub_core::config::{ConfigValue, SecretRef, ServerConfig, Transport};
use hub_core::registry::Status;
use hub_core::secrets::{Secret, SecretStore, StoreStatus};
use hub_core::supervisor::SupervisorOptions;
use hub_core::vault::{FileVaultStore, VAULT_FILE_NAME, VaultParams};
use rmcp::serde_json::json;

const CALL: Duration = Duration::from_secs(10);
const CANARY: &str = "canary-6d0e-not-for-claude";

/// A master password made up for each test: nothing to find in the source.
fn master_password() -> String {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).unwrap();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).unwrap();
        let dir =
            std::env::temp_dir().join(format!("mcp-hub-vault-test-{}", u64::from_le_bytes(suffix)));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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
async fn a_server_waits_for_a_locked_vault_and_starts_once_it_is_unlocked() {
    let dir = Dir::new();
    let vault = Arc::new(FileVaultStore::with_params(
        dir.0.join(VAULT_FILE_NAME),
        VaultParams::FOR_TESTS,
    ));
    let password = master_password();
    vault.create(&Secret::new(password.as_str())).unwrap();
    let server = mock("sap");
    let reference = SecretRef(format!("{}/SAP_PASSWORD", server.id.as_str()));
    vault.set(&reference, Secret::new(CANARY)).unwrap();
    vault.lock();
    let server = with_secret_env(server, "SAP_PASSWORD", &reference);

    let hub = TestHub::start_with(
        vec![server, mock("plain")],
        CALL,
        SupervisorOptions {
            secrets: vault.clone(),
            ..SupervisorOptions::default()
        },
    )
    .await;
    hub.wait_for("sap", Status::NeedsUnlock).await;
    hub.wait_for("plain", Status::Ready).await;
    let id = hub.registry.find_alias("sap").unwrap();
    let state = hub.registry.get(&id).unwrap().state;
    assert_eq!(state.consecutive_failures, 0);
    assert_eq!(state.auth.failures, 0, "no credential was used");
    assert_eq!(state.last_error, None, "waiting is not a failure");

    // A wrong password leaves it waiting.
    assert!(vault.unlock(&Secret::new("wrong")).is_err());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(hub.status("sap"), Status::NeedsUnlock);

    vault.unlock(&Secret::new(password.as_str())).unwrap();
    assert_eq!(vault.status(), StoreStatus::Unlocked);
    hub.wait_for("sap", Status::Ready).await;

    let client = hub.client().await;
    let answer = call(
        &client,
        "sap_env_is",
        json!({ "name": "SAP_PASSWORD", "value": CANARY }),
    )
    .await
    .unwrap();
    assert_eq!(text_of(&answer), "yes");

    drop(client);
    hub.stop().await;
}

#[tokio::test]
async fn a_server_waiting_for_the_vault_stops_when_asked() {
    let dir = Dir::new();
    let vault = Arc::new(FileVaultStore::with_params(
        dir.0.join(VAULT_FILE_NAME),
        VaultParams::FOR_TESTS,
    ));
    let password = master_password();
    vault.create(&Secret::new(password.as_str())).unwrap();
    vault.lock();
    let server = mock("sap");
    let reference = SecretRef(format!("{}/TOKEN", server.id.as_str()));
    let server = with_secret_env(server, "TOKEN", &reference);

    let hub = TestHub::start_with(
        vec![server],
        CALL,
        SupervisorOptions {
            secrets: vault,
            ..SupervisorOptions::default()
        },
    )
    .await;
    hub.wait_for("sap", Status::NeedsUnlock).await;
    hub.stop().await;
}

#[test]
fn secrets_migrate_into_the_vault_and_back() {
    use hub_core::secrets::{MemoryStore, migrate};
    let dir = Dir::new();
    let vault = FileVaultStore::with_params(dir.0.join(VAULT_FILE_NAME), VaultParams::FOR_TESTS);
    let password = master_password();
    vault.create(&Secret::new(password.as_str())).unwrap();
    let keychain = MemoryStore::default();
    let refs: Vec<SecretRef> = ["a/TOKEN", "b/PASSWORD"]
        .iter()
        .map(|r| SecretRef((*r).into()))
        .collect();
    for r in &refs {
        keychain
            .set(r, Secret::new(format!("value of {}", r.0)))
            .unwrap();
    }

    assert_eq!(migrate(&keychain, &vault).unwrap(), refs);
    assert!(keychain.list().unwrap().is_empty());
    let on_disk = std::fs::read_to_string(vault.path()).unwrap();
    assert!(!on_disk.contains("value of"), "{on_disk}");

    // A locked vault gives nothing up, and nothing moves.
    vault.lock();
    let error = migrate(&vault, &keychain).unwrap_err();
    assert!(error.moved.is_empty());
    assert_eq!(vault.list().unwrap(), refs);

    vault.unlock(&Secret::new(password.as_str())).unwrap();
    assert_eq!(migrate(&vault, &keychain).unwrap(), refs);
    assert_eq!(
        keychain.get(&refs[1]).unwrap().expose(),
        "value of b/PASSWORD"
    );
    assert!(vault.list().unwrap().is_empty());
}
