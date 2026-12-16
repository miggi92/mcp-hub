//! What `mcp-hub-secrets` does to `config.json` and the store (ADR-0039),
//! against a real config directory and an in-memory store.

mod common;

use std::path::PathBuf;

use common::*;
use hub_core::config::{
    ConfigFile, ConfigPaths, ConfigStore, ConfigValue, SecretBackend, SecretRef, Transport,
};
use hub_core::secrets::{MemoryStore, Secret, SecretStore};
use hub_core::secrets_admin::{self, AdminError, Outcome, reference_for};

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).unwrap();
        let dir =
            std::env::temp_dir().join(format!("mcp-hub-admin-test-{}", u64::from_le_bytes(suffix)));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A config directory holding one mock server, `sap`, with a literal
    /// user name in its environment.
    fn config(&self) -> ConfigStore {
        let mut server = mock("sap");
        let Transport::Stdio(stdio) = &mut server.transport else {
            unreachable!()
        };
        stdio
            .env
            .insert("SAP_USER".into(), ConfigValue::literal("S0001"));
        let mut store = ConfigStore::open(ConfigPaths::in_dir(&self.0));
        store
            .save(ConfigFile {
                servers: vec![server],
                ..ConfigFile::default()
            })
            .unwrap();
        store
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.0.join("config.json")).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A value made up at run time: a literal that looks like a password would
/// be reported by secret scanners.
fn made_up() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).unwrap();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn env_of(config: &ConfigStore, name: &str) -> Option<ConfigValue> {
    let server = &config.config().unwrap().servers[0];
    let Transport::Stdio(stdio) = &server.transport else {
        unreachable!()
    };
    stdio.env.get(name).cloned()
}

#[test]
fn import_moves_every_value_out_of_the_file_and_points_at_the_store() {
    let dir = Dir::new();
    let mut config = dir.config();
    let store = MemoryStore::default();
    let id = config.config().unwrap().servers[0].id.clone();
    let value = made_up();
    let env_file = format!("SAP_USER=S0001\nSAP_PASSWORD={value}\n");

    let outcomes = secrets_admin::import(&mut config, &store, "sap", &env_file).unwrap();
    assert_eq!(
        outcomes,
        vec![
            ("SAP_USER".into(), Outcome::MovedFromFile),
            ("SAP_PASSWORD".into(), Outcome::Added),
        ]
    );
    let written = dir.file();
    assert!(!written.contains(&value), "{written}");
    assert!(!written.contains("S0001"), "{written}");
    assert_eq!(
        store
            .get(&reference_for(&id, "SAP_PASSWORD"))
            .unwrap()
            .expose(),
        value
    );
    let Some(ConfigValue::Secret(secret)) = env_of(&config, "SAP_PASSWORD") else {
        panic!("not a reference");
    };
    assert_eq!(secret.reference, reference_for(&id, "SAP_PASSWORD"));
    assert_eq!(secret.revision, None);

    // The same values again change nothing, not even the file.
    let before = dir.file();
    let again = secrets_admin::import(&mut config, &store, "sap", &env_file).unwrap();
    assert!(again.iter().all(|(_, o)| *o == Outcome::Unchanged));
    assert_eq!(dir.file(), before);
}

#[test]
fn a_new_value_raises_the_revision_so_the_entry_changes() {
    let dir = Dir::new();
    let mut config = dir.config();
    let store = MemoryStore::default();
    let set = |config: &mut ConfigStore, value: &str| {
        secrets_admin::set(
            config,
            &store,
            "sap",
            vec![("SAP_PASSWORD".into(), Secret::new(value))],
        )
        .unwrap()
    };
    set(&mut config, "first-value");
    let before = config.config().unwrap().servers[0].transport.clone();

    assert_eq!(
        set(&mut config, "second-value"),
        vec![("SAP_PASSWORD".into(), Outcome::Updated)]
    );
    let Some(ConfigValue::Secret(secret)) = env_of(&config, "SAP_PASSWORD") else {
        panic!("not a reference");
    };
    assert_eq!(secret.revision, Some(2));
    // A changed transport is what restarts the server and lifts a login
    // block in a running hub (ADR-0034).
    assert_ne!(config.config().unwrap().servers[0].transport, before);

    set(&mut config, "third-value");
    let Some(ConfigValue::Secret(secret)) = env_of(&config, "SAP_PASSWORD") else {
        panic!("not a reference");
    };
    assert_eq!(secret.revision, Some(3));
}

#[test]
fn nothing_is_written_when_a_name_or_value_is_refused() {
    let dir = Dir::new();
    let mut config = dir.config();
    let store = MemoryStore::default();
    let before = dir.file();
    let error = secrets_admin::set(
        &mut config,
        &store,
        "sap",
        vec![
            ("GOOD".into(), Secret::new("value-1")),
            ("BAD NAME".into(), Secret::new("value-2")),
        ],
    )
    .unwrap_err();
    assert!(matches!(error, AdminError::BadName { .. }), "{error}");
    let error = secrets_admin::import(&mut config, &store, "sap", "A=1\nB=\n").unwrap_err();
    assert!(matches!(error, AdminError::EmptyValue(_)), "{error}");
    let error = secrets_admin::set(&mut config, &store, "nope", vec![]).unwrap_err();
    assert!(matches!(error, AdminError::UnknownAlias { .. }));
    assert_eq!(
        error.to_string(),
        "there is no server called \"nope\" in config.json; its servers are sap"
    );
    assert_eq!(dir.file(), before);
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn list_shows_references_and_whether_each_is_set() {
    let dir = Dir::new();
    let mut config = dir.config();
    let store = MemoryStore::default();
    secrets_admin::import(&mut config, &store, "sap", "TOKEN=t-0451\nOTHER=o-1\n").unwrap();
    let id = config.config().unwrap().servers[0].id.clone();
    store.remove(&reference_for(&id, "OTHER")).unwrap();
    let orphan = SecretRef("01J00000000000000000000000/OLD".into());
    store.set(&orphan, Secret::new("old-value")).unwrap();

    let listing = secrets_admin::list(&config, &store, None).unwrap();
    let shown: Vec<(&str, bool)> = listing
        .entries
        .iter()
        .map(|l| (l.place.as_str(), l.set))
        .collect();
    assert_eq!(shown, vec![("env OTHER", false), ("env TOKEN", true)]);
    assert_eq!(listing.orphans, vec![orphan]);
    assert!(
        secrets_admin::list(&config, &store, Some("sap"))
            .unwrap()
            .orphans
            .is_empty()
    );
}

#[test]
fn remove_takes_the_entry_and_the_value() {
    let dir = Dir::new();
    let mut config = dir.config();
    let store = MemoryStore::default();
    secrets_admin::import(&mut config, &store, "sap", "TOKEN=t-0451\n").unwrap();

    let removed = secrets_admin::remove(&mut config, &store, "sap", "TOKEN").unwrap();
    assert!(removed.entry);
    assert_eq!(env_of(&config, "TOKEN"), None);
    assert!(store.list().unwrap().is_empty());
    assert!(matches!(
        secrets_admin::remove(&mut config, &store, "sap", "TOKEN"),
        Err(AdminError::NotThere(_))
    ));
    assert!(matches!(
        secrets_admin::remove(&mut config, &store, "sap", "SAP_USER"),
        Err(AdminError::NotASecret(_))
    ));
}

#[test]
fn migrate_moves_the_secrets_and_then_switches_the_backend() {
    let dir = Dir::new();
    let mut config = dir.config();
    let keychain = MemoryStore::default();
    let vault = MemoryStore::default();
    secrets_admin::import(&mut config, &keychain, "sap", "TOKEN=t-0451\n").unwrap();

    let moved =
        secrets_admin::migrate(&mut config, &keychain, &vault, SecretBackend::FileVault).unwrap();
    assert_eq!(moved.len(), 1);
    assert!(keychain.list().unwrap().is_empty());
    assert_eq!(
        config.config().unwrap().settings.secret_backend,
        SecretBackend::FileVault
    );
    assert!(matches!(
        secrets_admin::migrate(&mut config, &vault, &keychain, SecretBackend::FileVault),
        Err(AdminError::SameBackend(_))
    ));
}

/// ADR-0061: a value that comes from an account is changed on the account,
/// so every server that uses it restarts; the CLI refuses it. The account's
/// password is its own, not an orphan, even while no server uses it.
#[test]
fn a_value_from_an_account_is_not_set_from_the_terminal() {
    let dir = Dir::new();
    let mut config = dir.config();
    let store = MemoryStore::default();
    let mut file = config.config().unwrap().clone();
    let id = hub_core::accounts::create(
        &mut file,
        &store,
        hub_core::accounts::NewAccount {
            name: "SAP account".into(),
            kind: Some("sap-id".into()),
            user: "S0001".into(),
            password: Secret::new(made_up()),
        },
    )
    .unwrap();
    let account = file.account(&id).unwrap().clone();
    let Transport::Stdio(stdio) = &mut file.servers[0].transport else {
        unreachable!()
    };
    stdio.env.insert(
        "SAP_PASSWORD".into(),
        hub_core::accounts::linked_value(&account, hub_core::accounts::AccountField::Password),
    );
    config.save(file).unwrap();
    let before = dir.file();

    let refused = secrets_admin::set(
        &mut config,
        &store,
        "sap",
        vec![("SAP_PASSWORD".into(), Secret::new(made_up()))],
    );
    match refused {
        Err(e @ AdminError::FromAccount { .. }) => {
            assert!(e.to_string().contains("SAP account"), "{e}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(dir.file(), before);

    let listing = secrets_admin::list(&config, &store, None).unwrap();
    assert!(listing.orphans.is_empty(), "{:?}", listing.orphans);
}
