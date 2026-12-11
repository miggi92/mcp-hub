//! The file vault (ADR-0005, ADR-0039, BACKEND.md §6): `secrets.vault`, for
//! when no native keychain is available or the user wants the secrets in one
//! portable file.
//!
//! A master password is turned into a 32-byte key with Argon2id, whose
//! parameters and salt sit in the file's header. Each entry is sealed with
//! AES-256-GCM under a fresh nonce, with its reference as associated data, so
//! an entry cannot be moved to another reference unnoticed. A sealed check
//! value tells a wrong password from a damaged file. References are stored in
//! the clear: they are safe to show, and listing works while the vault is
//! locked.
//!
//! The file is read again for every operation, so a change made by another
//! process (`mcp-hub-secrets`) is seen at once, and rewritten atomically on
//! every change. The key is held, zeroized on drop, only while unlocked.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::config::SecretRef;
use crate::config::store::write_atomically;
use crate::secrets::{Secret, SecretError, SecretStore, StoreStatus};

/// The vault file next to `config.json` (DATA-MODEL.md §1).
pub const VAULT_FILE_NAME: &str = "secrets.vault";

const SCHEMA_VERSION: u32 = 1;
const ALGORITHM: &str = "argon2id";
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const SALT_LEN: usize = 16;
const CHECK_PLAINTEXT: &[u8] = b"mcp-hub vault check";
const CHECK_AAD: &[u8] = b"check";

/// The most a vault's header may ask of the key derivation. A file that asks
/// for more is refused instead of tying up the machine.
const MAX_MEMORY_KIB: u32 = 1024 * 1024;
const MAX_ITERATIONS: u32 = 16;
const MAX_PARALLELISM: u32 = 16;

/// The cost of deriving the key, for a new vault. An existing vault keeps the
/// parameters in its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl VaultParams {
    /// RFC 9106's second recommendation: 64 MiB, 3 passes, 4 lanes. Each
    /// guess at the password costs that much.
    pub const DEFAULT: Self = Self {
        memory_kib: 64 * 1024,
        iterations: 3,
        parallelism: 4,
    };

    /// As cheap as Argon2id allows: for tests only.
    pub const FOR_TESTS: Self = Self {
        memory_kib: 8,
        iterations: 1,
        parallelism: 1,
    };
}

impl Default for VaultParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VaultFile {
    schema_version: u32,
    kdf: Kdf,
    /// [`CHECK_PLAINTEXT`], sealed: opens only with the right key.
    check: Sealed,
    /// By reference.
    entries: BTreeMap<String, Sealed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kdf {
    algorithm: String,
    version: u32,
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
    /// Base64.
    salt: String,
}

/// A nonce and the ciphertext with its tag, both base64.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Sealed {
    nonce: String,
    ciphertext: String,
}

struct Unlocked {
    key: Zeroizing<[u8; KEY_LEN]>,
    /// The header the key was derived for. A file whose header changed (the
    /// vault was recreated) needs the password again.
    kdf: Kdf,
}

/// The file vault. Starts locked; [`SecretStore::unlock`] opens it,
/// [`FileVaultStore::create`] makes a new one.
pub struct FileVaultStore {
    path: PathBuf,
    params: VaultParams,
    unlocked: Mutex<Option<Unlocked>>,
    /// Serialises read-modify-write within this process.
    writing: Mutex<()>,
    status: watch::Sender<StoreStatus>,
}

impl fmt::Debug for FileVaultStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileVaultStore")
            .field("path", &self.path)
            .field("status", &*self.status.borrow())
            .finish_non_exhaustive()
    }
}

impl FileVaultStore {
    /// The vault at `path`, locked.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self::with_params(path, VaultParams::DEFAULT)
    }

    /// The vault at `path`, locked; `params` apply if it is created.
    pub fn with_params(path: impl Into<PathBuf>, params: VaultParams) -> Self {
        Self {
            path: path.into(),
            params,
            unlocked: Mutex::new(None),
            writing: Mutex::new(()),
            status: watch::channel(StoreStatus::Locked).0,
        }
    }

    /// The hub's own vault, in `config_dir`.
    pub fn for_hub(config_dir: &Path) -> Self {
        Self::open(config_dir.join(VAULT_FILE_NAME))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the vault file exists yet.
    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// Make a new, empty vault with `password` and leave it unlocked. Refuses
    /// to replace one that exists. Slow by design: call it off the async
    /// runtime.
    pub fn create(&self, password: &Secret) -> Result<(), SecretError> {
        let _writing = self.writing();
        if self.exists() {
            return Err(SecretError::Store(format!(
                "a vault already exists at {}",
                self.path.display()
            )));
        }
        if password.expose().is_empty() {
            return Err(SecretError::Store(
                "the master password must not be empty".into(),
            ));
        }
        let mut salt = [0u8; SALT_LEN];
        random(&mut salt)?;
        let kdf = Kdf {
            algorithm: ALGORITHM.into(),
            version: Version::V0x13 as u32,
            memory_kib: self.params.memory_kib,
            iterations: self.params.iterations,
            parallelism: self.params.parallelism,
            salt: BASE64.encode(salt),
        };
        let key = derive(password, &kdf)?;
        let file = VaultFile {
            schema_version: SCHEMA_VERSION,
            check: seal(&key, CHECK_PLAINTEXT, CHECK_AAD)?,
            kdf: kdf.clone(),
            entries: BTreeMap::new(),
        };
        self.write(&file)?;
        self.set_unlocked(Some(Unlocked { key, kdf }));
        Ok(())
    }

    fn writing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.writing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Option<Unlocked>> {
        self.unlocked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_unlocked(&self, unlocked: Option<Unlocked>) {
        let status = if unlocked.is_some() {
            StoreStatus::Unlocked
        } else {
            StoreStatus::Locked
        };
        *self.state() = unlocked;
        self.status.send_replace(status);
    }

    /// The file as it is now; `None` if there is none.
    fn read(&self) -> Result<Option<VaultFile>, SecretError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(SecretError::Store(format!(
                    "cannot read {}: {e}",
                    self.path.display()
                )));
            }
        };
        let file: VaultFile = serde_json::from_slice(&bytes).map_err(|e| {
            SecretError::Store(format!("{} is not a valid vault: {e}", self.path.display()))
        })?;
        if file.schema_version != SCHEMA_VERSION {
            return Err(SecretError::Store(format!(
                "{} has schema version {}, and this hub reads version {SCHEMA_VERSION}",
                self.path.display(),
                file.schema_version
            )));
        }
        Ok(Some(file))
    }

    fn write(&self, file: &VaultFile) -> Result<(), SecretError> {
        let bytes = serde_json::to_vec_pretty(file)
            .map_err(|e| SecretError::Store(format!("cannot encode the vault: {e}")))?;
        write_atomically(&self.path, &bytes)
            .map_err(|e| SecretError::Store(format!("cannot write {}: {e}", self.path.display())))
    }

    /// The key for `file`, if unlocked for it. A vault that was replaced
    /// since it was unlocked locks again.
    fn key_for(&self, file: &VaultFile) -> Result<Zeroizing<[u8; KEY_LEN]>, SecretError> {
        let mut state = self.state();
        match &*state {
            Some(unlocked) if unlocked.kdf == file.kdf => Ok(unlocked.key.clone()),
            Some(_) => {
                *state = None;
                drop(state);
                self.status.send_replace(StoreStatus::Locked);
                Err(SecretError::Locked)
            }
            None => Err(SecretError::Locked),
        }
    }

    fn existing(&self) -> Result<VaultFile, SecretError> {
        self.read()?
            .ok_or_else(|| SecretError::NoVault(self.path.clone()))
    }
}

impl SecretStore for FileVaultStore {
    fn status(&self) -> StoreStatus {
        *self.status.borrow()
    }

    fn get(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        let Some(file) = self.read()? else {
            return match self.status() {
                StoreStatus::Unlocked => Err(SecretError::NotSet(reference.clone())),
                _ => Err(SecretError::Locked),
            };
        };
        let key = self.key_for(&file)?;
        let sealed = file
            .entries
            .get(&reference.0)
            .ok_or_else(|| SecretError::NotSet(reference.clone()))?;
        let plain = open(&key, sealed, &entry_aad(reference)).map_err(|()| {
            SecretError::Store(format!(
                "the entry for {:?} cannot be decrypted; {} may be damaged",
                reference.0,
                self.path.display()
            ))
        })?;
        let text = std::str::from_utf8(&plain).map_err(|_| {
            SecretError::Store(format!("the entry for {:?} is not text", reference.0))
        })?;
        Ok(Secret::new(text))
    }

    fn set(&self, reference: &SecretRef, value: Secret) -> Result<(), SecretError> {
        let _writing = self.writing();
        let mut file = self.existing()?;
        let key = self.key_for(&file)?;
        let sealed = seal(&key, value.expose().as_bytes(), &entry_aad(reference))?;
        file.entries.insert(reference.0.clone(), sealed);
        self.write(&file)
    }

    fn remove(&self, reference: &SecretRef) -> Result<(), SecretError> {
        let _writing = self.writing();
        let Some(mut file) = self.read()? else {
            return Ok(());
        };
        self.key_for(&file)?;
        if file.entries.remove(&reference.0).is_some() {
            self.write(&file)?;
        }
        Ok(())
    }

    fn list(&self) -> Result<Vec<SecretRef>, SecretError> {
        Ok(self
            .read()?
            .map(|file| file.entries.into_keys().map(SecretRef).collect())
            .unwrap_or_default())
    }

    fn unlock(&self, password: &Secret) -> Result<(), SecretError> {
        let file = self.existing()?;
        check_kdf(&file.kdf, &self.path)?;
        let key = derive(password, &file.kdf)?;
        if open(&key, &file.check, CHECK_AAD).is_err() {
            return Err(SecretError::WrongPassword);
        }
        self.set_unlocked(Some(Unlocked { key, kdf: file.kdf }));
        Ok(())
    }

    fn lock(&self) {
        self.set_unlocked(None);
    }

    fn watch_status(&self) -> Option<watch::Receiver<StoreStatus>> {
        Some(self.status.subscribe())
    }
}

/// An entry's associated data: its reference, so it opens only there.
fn entry_aad(reference: &SecretRef) -> Vec<u8> {
    let mut aad = b"entry:".to_vec();
    aad.extend_from_slice(reference.0.as_bytes());
    aad
}

/// Refuse a header this hub did not write, or one that asks too much.
fn check_kdf(kdf: &Kdf, path: &Path) -> Result<(), SecretError> {
    let refuse = |what: String| {
        Err(SecretError::Store(format!(
            "{} cannot be opened: {what}",
            path.display()
        )))
    };
    if kdf.algorithm != ALGORITHM || kdf.version != Version::V0x13 as u32 {
        return refuse(format!(
            "it uses {} version {}, not {ALGORITHM} version 19",
            kdf.algorithm, kdf.version
        ));
    }
    if kdf.memory_kib > MAX_MEMORY_KIB
        || kdf.iterations > MAX_ITERATIONS
        || kdf.parallelism > MAX_PARALLELISM
    {
        return refuse(format!(
            "its key derivation asks for {} KiB, {} passes and {} lanes, more than this hub allows",
            kdf.memory_kib, kdf.iterations, kdf.parallelism
        ));
    }
    Ok(())
}

fn derive(password: &Secret, kdf: &Kdf) -> Result<Zeroizing<[u8; KEY_LEN]>, SecretError> {
    let salt = BASE64
        .decode(&kdf.salt)
        .map_err(|_| SecretError::Store("the vault's salt is not valid base64".into()))?;
    let params = Params::new(
        kdf.memory_kib,
        kdf.iterations,
        kdf.parallelism,
        Some(KEY_LEN),
    )
    .map_err(|e| SecretError::Store(format!("the vault's key parameters are invalid: {e}")))?;
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.expose().as_bytes(), &salt, key.as_mut())
        .map_err(|e| SecretError::Store(format!("the key could not be derived: {e}")))?;
    Ok(key)
}

fn seal(key: &[u8; KEY_LEN], plain: &[u8], aad: &[u8]) -> Result<Sealed, SecretError> {
    let mut nonce = [0u8; NONCE_LEN];
    random(&mut nonce)?;
    let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key));
    let ciphertext = cipher
        .encrypt(&Nonce::from(nonce), Payload { msg: plain, aad })
        .map_err(|_| SecretError::Store("encryption failed".into()))?;
    Ok(Sealed {
        nonce: BASE64.encode(nonce),
        ciphertext: BASE64.encode(ciphertext),
    })
}

/// The plaintext, or `Err` for a wrong key or a damaged entry alike.
fn open(key: &[u8; KEY_LEN], sealed: &Sealed, aad: &[u8]) -> Result<Zeroizing<Vec<u8>>, ()> {
    let nonce: [u8; NONCE_LEN] = BASE64
        .decode(&sealed.nonce)
        .ok()
        .and_then(|n| n.try_into().ok())
        .ok_or(())?;
    let ciphertext = BASE64.decode(&sealed.ciphertext).map_err(|_| ())?;
    let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key));
    cipher
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &ciphertext,
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| ())
}

fn random(buf: &mut [u8]) -> Result<(), SecretError> {
    getrandom::fill(buf).map_err(|e| SecretError::Store(format!("no randomness: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let mut suffix = [0u8; 8];
            getrandom::fill(&mut suffix).unwrap();
            let dir = std::env::temp_dir().join(format!(
                "mcp-hub-vault-{name}-{}",
                u64::from_le_bytes(suffix)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn vault(&self) -> FileVaultStore {
            FileVaultStore::with_params(self.0.join(VAULT_FILE_NAME), VaultParams::FOR_TESTS)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn r(name: &str) -> SecretRef {
        SecretRef(format!("srv/{name}"))
    }

    #[test]
    fn a_new_vault_keeps_secrets_encrypted_and_reopens_with_its_password() {
        let dir = Dir::new("roundtrip");
        let vault = dir.vault();
        assert_eq!(vault.status(), StoreStatus::Locked);
        assert!(matches!(
            vault.unlock(&Secret::new("pw")),
            Err(SecretError::NoVault(_))
        ));
        vault.create(&Secret::new("correct horse")).unwrap();
        assert_eq!(vault.status(), StoreStatus::Unlocked);
        vault
            .set(&r("SAP_PASSWORD"), Secret::new("canary-3f1a"))
            .unwrap();

        let bytes = std::fs::read_to_string(vault.path()).unwrap();
        assert!(!bytes.contains("canary-3f1a"), "{bytes}");
        assert!(
            bytes.contains("srv/SAP_PASSWORD"),
            "references are in the clear"
        );

        // Another process opens the same file.
        let other = dir.vault();
        assert_eq!(
            other.list().unwrap(),
            vec![r("SAP_PASSWORD")],
            "listed while locked"
        );
        assert!(matches!(
            other.get(&r("SAP_PASSWORD")),
            Err(SecretError::Locked)
        ));
        assert!(matches!(
            other.unlock(&Secret::new("wrong")),
            Err(SecretError::WrongPassword)
        ));
        assert_eq!(other.status(), StoreStatus::Locked);
        other.unlock(&Secret::new("correct horse")).unwrap();
        assert_eq!(
            other.get(&r("SAP_PASSWORD")).unwrap().expose(),
            "canary-3f1a"
        );
        assert!(matches!(other.get(&r("NOPE")), Err(SecretError::NotSet(_))));

        // What one writes, the other sees.
        other.set(&r("TOKEN"), Secret::new("t-0451")).unwrap();
        assert_eq!(vault.get(&r("TOKEN")).unwrap().expose(), "t-0451");
        other.remove(&r("TOKEN")).unwrap();
        other.remove(&r("TOKEN")).unwrap();
        assert_eq!(vault.list().unwrap(), vec![r("SAP_PASSWORD")]);

        vault.lock();
        assert!(matches!(
            vault.get(&r("SAP_PASSWORD")),
            Err(SecretError::Locked)
        ));
        assert!(matches!(
            vault.set(&r("X"), Secret::new("y")),
            Err(SecretError::Locked)
        ));
    }

    #[test]
    fn an_entry_moved_to_another_reference_does_not_open() {
        let dir = Dir::new("swap");
        let vault = dir.vault();
        vault.create(&Secret::new("pw-1234")).unwrap();
        vault.set(&r("A"), Secret::new("value-a")).unwrap();
        let mut file = vault.read().unwrap().unwrap();
        let a = file.entries["srv/A"].clone();
        file.entries.insert("srv/B".into(), a);
        vault.write(&file).unwrap();
        assert!(matches!(vault.get(&r("B")), Err(SecretError::Store(_))));
    }

    #[test]
    fn a_vault_is_not_replaced_and_a_recreated_one_locks_again() {
        let dir = Dir::new("recreate");
        let vault = dir.vault();
        vault.create(&Secret::new("first-pw")).unwrap();
        assert!(vault.create(&Secret::new("second")).is_err());

        std::fs::remove_file(vault.path()).unwrap();
        let other = dir.vault();
        other.create(&Secret::new("second-pw")).unwrap();
        assert!(matches!(vault.get(&r("A")), Err(SecretError::Locked)));
        assert_eq!(vault.status(), StoreStatus::Locked);
    }

    #[test]
    fn a_header_that_asks_too_much_is_refused() {
        let dir = Dir::new("greedy");
        let vault = dir.vault();
        vault.create(&Secret::new("pw-1234")).unwrap();
        let mut file = vault.read().unwrap().unwrap();
        file.kdf.memory_kib = MAX_MEMORY_KIB + 1;
        vault.write(&file).unwrap();
        let other = dir.vault();
        let error = other.unlock(&Secret::new("pw-1234")).unwrap_err();
        assert!(
            error.to_string().contains("more than this hub allows"),
            "{error}"
        );
    }

    #[test]
    fn status_changes_are_announced() {
        let dir = Dir::new("watch");
        let vault = dir.vault();
        let mut status = vault.watch_status().unwrap();
        assert_eq!(*status.borrow_and_update(), StoreStatus::Locked);
        vault.create(&Secret::new("pw-1234")).unwrap();
        assert!(status.has_changed().unwrap());
        assert_eq!(*status.borrow_and_update(), StoreStatus::Unlocked);
        vault.lock();
        assert_eq!(*status.borrow_and_update(), StoreStatus::Locked);
    }
}
