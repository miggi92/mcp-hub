//! The keychain backend against the operating system's real store
//! (ADR-0039). It writes to the user's keychain, so it runs only in CI or
//! when `MCP_HUB_KEYCHAIN_TEST` is set, under a test service name, and
//! removes what it wrote. On Linux it runs only when asked: CI runners have
//! no Secret Service daemon.

use hub_core::config::SecretRef;
use hub_core::secrets::{KeychainStore, Secret, SecretError, SecretStore, StoreStatus};

fn wanted() -> bool {
    let asked = std::env::var_os("MCP_HUB_KEYCHAIN_TEST").is_some();
    asked || (std::env::var_os("CI").is_some() && !cfg!(target_os = "linux"))
}

#[test]
fn the_keychain_sets_lists_reads_and_removes_a_secret() {
    if !wanted() {
        eprintln!("skipped: set MCP_HUB_KEYCHAIN_TEST=1 to write to this machine's keychain");
        return;
    }
    let suffix = format!(
        "{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    );
    let dir = std::env::temp_dir().join(format!("mcp-hub-keychain-{suffix}"));
    let store = KeychainStore::open(
        "de.miggi92.mcp-hub.test",
        dir.join(hub_core::secrets::INDEX_FILE_NAME),
    );
    assert_eq!(store.status(), StoreStatus::Unlocked, "{store:?}");

    let reference = SecretRef(format!("srv_test{suffix}/TOKEN"));
    assert!(matches!(store.get(&reference), Err(SecretError::NotSet(_))));
    store.set(&reference, Secret::new("v-1")).unwrap();
    store.set(&reference, Secret::new("v-2")).unwrap();
    assert_eq!(store.get(&reference).unwrap().expose(), "v-2");
    assert_eq!(store.list().unwrap(), std::slice::from_ref(&reference));
    let index = std::fs::read_to_string(dir.join(hub_core::secrets::INDEX_FILE_NAME)).unwrap();
    assert!(
        index.contains(&reference.0) && !index.contains("v-2"),
        "{index}"
    );

    store.remove(&reference).unwrap();
    store.remove(&reference).unwrap();
    assert!(matches!(store.get(&reference), Err(SecretError::NotSet(_))));
    assert!(store.list().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}
