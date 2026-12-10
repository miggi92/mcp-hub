//! The secret store (ADR-0005, ADR-0039, BACKEND.md §6).
//!
//! `config.json` holds a [`SecretRef`]; the value lives here. A value is a
//! [`Secret`]: it never prints, and its memory is wiped when it is dropped.
//! Values are resolved as late as possible (when a server starts) and dropped
//! right after use.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::config::SecretRef;

/// A secret value. No `Debug` or `Display` reveals it, and it is zeroed on
/// drop. Read it with [`Secret::expose`] at the one place that needs it.
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The value itself: pass it on, never log or store it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Whether the store can hand out values now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreStatus {
    Unlocked,
    /// The file vault waits for its master password.
    Locked,
    /// The backend cannot be reached at all.
    Unavailable,
}

/// What went wrong. No variant carries a secret value.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("the secret {:?} is not set", .0.0)]
    NotSet(SecretRef),
    #[error("the secret store is locked")]
    Locked,
    #[error("the secret store cannot be reached: {0}")]
    Unavailable(String),
    #[error("the secret store failed: {0}")]
    Store(String),
    #[error("the master password is wrong")]
    WrongPassword,
    #[error("there is no vault at {} yet", .0.display())]
    NoVault(PathBuf),
}

pub trait SecretStore: Send + Sync + fmt::Debug {
    fn status(&self) -> StoreStatus;
    fn get(&self, reference: &SecretRef) -> Result<Secret, SecretError>;
    fn set(&self, reference: &SecretRef, value: Secret) -> Result<(), SecretError>;
    /// Removing a reference that is not set is not an error.
    fn remove(&self, reference: &SecretRef) -> Result<(), SecretError>;
    /// References only, never values.
    fn list(&self) -> Result<Vec<SecretRef>, SecretError>;

    /// Open a locked store with its master password. A store without a lock
    /// is always open. Slow by design for the file vault: call it off the
    /// async runtime.
    fn unlock(&self, _password: &Secret) -> Result<(), SecretError> {
        Ok(())
    }

    /// Forget the key. Nothing to do for a store without a lock.
    fn lock(&self) {}

    /// Changes of [`SecretStore::status`], for a store whose status can
    /// change while the hub runs; `None` for one whose cannot.
    fn watch_status(&self) -> Option<watch::Receiver<StoreStatus>> {
        None
    }
}

/// A migration that stopped part-way: what moved, and why the rest did not.
#[derive(Debug, thiserror::Error)]
#[error("{} secret(s) moved, then {:?} failed: {error}", .moved.len(), .failed.0)]
pub struct MigrationError {
    pub moved: Vec<SecretRef>,
    pub failed: SecretRef,
    pub error: SecretError,
}

/// Move every secret from `from` to `to`, one at a time: each is written,
/// read back and compared before it is removed from `from` (BACKEND.md §6).
/// Both stores must be unlocked. A value `to` already holds under the same
/// reference is replaced; a reference `from` lists but holds no value for is
/// skipped. Returns the references moved. Slow for the file vault: call it
/// off the async runtime.
pub fn migrate(
    from: &dyn SecretStore,
    to: &dyn SecretStore,
) -> Result<Vec<SecretRef>, MigrationError> {
    let mut moved = Vec::new();
    let refs = from.list().map_err(|error| MigrationError {
        moved: Vec::new(),
        failed: SecretRef(String::new()),
        error,
    })?;
    for reference in refs {
        let step = || -> Result<bool, SecretError> {
            let value = match from.get(&reference) {
                Ok(value) => value,
                Err(SecretError::NotSet(_)) => return Ok(false),
                Err(e) => return Err(e),
            };
            to.set(&reference, Secret::new(value.expose()))?;
            if to.get(&reference)?.expose() != value.expose() {
                return Err(SecretError::Store(
                    "the value read back from the target differs; the source keeps it".into(),
                ));
            }
            from.remove(&reference)?;
            Ok(true)
        };
        match step() {
            Ok(true) => moved.push(reference),
            Ok(false) => {}
            Err(error) => {
                return Err(MigrationError {
                    moved,
                    failed: reference,
                    error,
                });
            }
        }
    }
    Ok(moved)
}

/// Secrets held in memory only: for tests, and for a hub run without a store.
#[derive(Debug, Default)]
pub struct MemoryStore {
    entries: Mutex<BTreeMap<SecretRef, Secret>>,
}

impl MemoryStore {
    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<SecretRef, Secret>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SecretStore for MemoryStore {
    fn status(&self) -> StoreStatus {
        StoreStatus::Unlocked
    }

    fn get(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        self.entries()
            .get(reference)
            .map(|secret| Secret::new(secret.expose()))
            .ok_or_else(|| SecretError::NotSet(reference.clone()))
    }

    fn set(&self, reference: &SecretRef, value: Secret) -> Result<(), SecretError> {
        self.entries().insert(reference.clone(), value);
        Ok(())
    }

    fn remove(&self, reference: &SecretRef) -> Result<(), SecretError> {
        self.entries().remove(reference);
        Ok(())
    }

    fn list(&self) -> Result<Vec<SecretRef>, SecretError> {
        Ok(self.entries().keys().cloned().collect())
    }
}

/// The index file next to `config.json` (DATA-MODEL.md §1).
pub const INDEX_FILE_NAME: &str = "secrets.index.json";

/// `secrets.index.json`: the references the keychain backend has stored.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    schema_version: u32,
    refs: Vec<SecretRef>,
}

/// The operating system's keychain, through `keyring-core` (ADR-0039). Each
/// secret is one entry; the references are listed in an index file, because
/// the native stores have no common way to enumerate.
pub struct KeychainStore {
    store: Option<Arc<keyring_core::CredentialStore>>,
    /// Why the native store could not be opened, if it could not.
    unavailable: Option<String>,
    service: String,
    index: PathBuf,
    /// Serialises index updates within this process.
    index_lock: Mutex<()>,
}

impl fmt::Debug for KeychainStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeychainStore")
            .field("service", &self.service)
            .field("index", &self.index)
            .field("unavailable", &self.unavailable)
            .finish_non_exhaustive()
    }
}

impl KeychainStore {
    /// The platform's keychain under `service`, with its index at `index`.
    /// A keychain that cannot be opened gives a store whose status is
    /// [`StoreStatus::Unavailable`], not an error: servers that need no
    /// secret still run.
    pub fn open(service: impl Into<String>, index: impl Into<PathBuf>) -> Self {
        let (store, unavailable) = match native_store() {
            Ok(store) => (Some(store), None),
            Err(e) => (None, Some(e)),
        };
        Self {
            store,
            unavailable,
            service: service.into(),
            index: index.into(),
            index_lock: Mutex::new(()),
        }
    }

    /// The hub's own keychain: its app identifier as the service, the index
    /// in `config_dir`.
    pub fn for_hub(config_dir: &Path) -> Self {
        Self::open(hub_ipc::APP_IDENTIFIER, config_dir.join(INDEX_FILE_NAME))
    }

    fn entry(&self, reference: &SecretRef) -> Result<keyring_core::Entry, SecretError> {
        let Some(store) = &self.store else {
            return Err(SecretError::Unavailable(
                self.unavailable.clone().unwrap_or_default(),
            ));
        };
        let target = format!("{}:{}", self.service, reference.0);
        let modifiers = entry_modifiers(&target);
        keyring_core::Entry::new_in_store_with_modifiers(
            store,
            &self.service,
            &reference.0,
            &modifiers,
        )
        .map_err(store_error)
    }

    fn read_index(&self) -> Result<Index, SecretError> {
        match std::fs::read(&self.index) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                SecretError::Store(format!("{} is not valid: {e}", self.index.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Index::default()),
            Err(e) => Err(SecretError::Store(format!(
                "cannot read {}: {e}",
                self.index.display()
            ))),
        }
    }

    fn update_index(&self, change: impl FnOnce(&mut Vec<SecretRef>)) -> Result<(), SecretError> {
        let _guard = self
            .index_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut index = self.read_index()?;
        change(&mut index.refs);
        index.refs.sort();
        index.refs.dedup();
        index.schema_version = 1;
        let mut bytes =
            serde_json::to_vec_pretty(&index).map_err(|e| SecretError::Store(e.to_string()))?;
        bytes.push(b'\n');
        if let Some(dir) = self.index.parent() {
            std::fs::create_dir_all(dir).map_err(|e| SecretError::Store(e.to_string()))?;
        }
        crate::config::store::write_atomically(&self.index, &bytes)
            .map_err(|e| SecretError::Store(format!("cannot write {}: {e}", self.index.display())))
    }
}

impl SecretStore for KeychainStore {
    fn status(&self) -> StoreStatus {
        if self.store.is_some() {
            StoreStatus::Unlocked
        } else {
            StoreStatus::Unavailable
        }
    }

    fn get(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        match self.entry(reference)?.get_password() {
            Ok(value) => Ok(Secret::new(value)),
            Err(keyring_core::Error::NoEntry) => Err(SecretError::NotSet(reference.clone())),
            Err(e) => Err(store_error(e)),
        }
    }

    fn set(&self, reference: &SecretRef, value: Secret) -> Result<(), SecretError> {
        self.entry(reference)?
            .set_password(value.expose())
            .map_err(store_error)?;
        self.update_index(|refs| refs.push(reference.clone()))
    }

    fn remove(&self, reference: &SecretRef) -> Result<(), SecretError> {
        match self.entry(reference)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => {}
            Err(e) => return Err(store_error(e)),
        }
        self.update_index(|refs| refs.retain(|r| r != reference))
    }

    fn list(&self) -> Result<Vec<SecretRef>, SecretError> {
        Ok(self.read_index()?.refs)
    }
}

/// A keyring error as a [`SecretError`], without the raw bytes some variants
/// carry: those may be the secret.
fn store_error(error: keyring_core::Error) -> SecretError {
    use keyring_core::Error as E;
    match error {
        E::NoStorageAccess(e) => SecretError::Unavailable(e.to_string()),
        E::PlatformFailure(e) => SecretError::Store(e.to_string()),
        E::BadEncoding(_) => SecretError::Store("the stored value is not valid UTF-8".into()),
        E::BadDataFormat(_, _) => SecretError::Store("the stored value is malformed".into()),
        E::Ambiguous(items) => SecretError::Store(format!(
            "{} keychain entries match this reference",
            items.len()
        )),
        other => SecretError::Store(other.to_string()),
    }
}

#[cfg(windows)]
fn native_store() -> Result<Arc<keyring_core::CredentialStore>, String> {
    let store = windows_native_keyring_store::Store::new().map_err(|e| e.to_string())?;
    Ok(store)
}

#[cfg(target_os = "macos")]
fn native_store() -> Result<Arc<keyring_core::CredentialStore>, String> {
    let store = apple_native_keyring_store::keychain::Store::new().map_err(|e| e.to_string())?;
    Ok(store)
}

#[cfg(target_os = "linux")]
fn native_store() -> Result<Arc<keyring_core::CredentialStore>, String> {
    let store = zbus_secret_service_keyring_store::Store::new().map_err(|e| e.to_string())?;
    Ok(store)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn native_store() -> Result<Arc<keyring_core::CredentialStore>, String> {
    Err("this platform has no supported keychain".into())
}

/// On Windows: a readable target name, and this computer only (ADR-0039).
#[cfg(windows)]
fn entry_modifiers(target: &str) -> std::collections::HashMap<&str, &str> {
    std::collections::HashMap::from([("target", target), ("persistence", "Local")])
}

#[cfg(not(windows))]
fn entry_modifiers(_target: &str) -> std::collections::HashMap<&'static str, &'static str> {
    std::collections::HashMap::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_never_prints_its_value() {
        let secret = Secret::new("hunter2");
        assert_eq!(format!("{secret:?}"), "Secret(..)");
        assert_eq!(secret.expose(), "hunter2");
    }

    #[test]
    fn the_memory_store_sets_gets_lists_and_removes() {
        let store = MemoryStore::default();
        let r = SecretRef("srv_1/TOKEN".into());
        assert!(matches!(store.get(&r), Err(SecretError::NotSet(_))));
        store.set(&r, Secret::new("v1")).unwrap();
        assert_eq!(store.get(&r).unwrap().expose(), "v1");
        assert_eq!(store.list().unwrap(), std::slice::from_ref(&r));
        store.remove(&r).unwrap();
        store.remove(&r).unwrap();
        assert!(store.list().unwrap().is_empty());
    }

    /// A store that refuses to take one reference.
    #[derive(Debug, Default)]
    struct Refusing {
        inner: MemoryStore,
        refuse: String,
    }

    impl SecretStore for Refusing {
        fn status(&self) -> StoreStatus {
            StoreStatus::Unlocked
        }
        fn get(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
            self.inner.get(reference)
        }
        fn set(&self, reference: &SecretRef, value: Secret) -> Result<(), SecretError> {
            if reference.0 == self.refuse {
                return Err(SecretError::Store("disk full".into()));
            }
            self.inner.set(reference, value)
        }
        fn remove(&self, reference: &SecretRef) -> Result<(), SecretError> {
            self.inner.remove(reference)
        }
        fn list(&self) -> Result<Vec<SecretRef>, SecretError> {
            self.inner.list()
        }
    }

    #[test]
    fn migration_moves_each_secret_and_keeps_what_did_not_move() {
        let r = |name: &str| SecretRef(format!("srv/{name}"));
        let from = MemoryStore::default();
        for name in ["A", "B", "C"] {
            from.set(&r(name), Secret::new(format!("value-{name}")))
                .unwrap();
        }
        let to = Refusing {
            refuse: "srv/B".into(),
            ..Refusing::default()
        };
        let error = migrate(&from, &to).unwrap_err();
        assert_eq!(error.moved, vec![r("A")]);
        assert_eq!(error.failed, r("B"));
        assert!(!error.to_string().contains("value-"), "{error}");
        assert_eq!(from.list().unwrap(), vec![r("B"), r("C")], "the rest stays");
        assert_eq!(to.get(&r("A")).unwrap().expose(), "value-A");

        let to = MemoryStore::default();
        assert_eq!(migrate(&from, &to).unwrap(), vec![r("B"), r("C")]);
        assert!(from.list().unwrap().is_empty());
        assert_eq!(to.get(&r("C")).unwrap().expose(), "value-C");
    }

    #[test]
    fn a_not_set_error_names_the_reference_only() {
        let e = SecretError::NotSet(SecretRef("srv_1/TOKEN".into()));
        assert_eq!(e.to_string(), "the secret \"srv_1/TOKEN\" is not set");
    }
}
