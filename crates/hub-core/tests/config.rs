//! `config.json` on a real disk: load, forward compatibility, refusal to
//! overwrite a broken file, atomic saves and backups (BACKEND.md §2,
//! DATA-MODEL.md §2 and §8).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use chrono::Utc;
use hub_core::config::*;
use serde_json::{Value, json};

const V1_FULL: &str = include_str!("fixtures/config/v1-full.json");
const V1_MINIMAL: &str = include_str!("fixtures/config/v1-minimal.json");

/// A version-1 fixture as this version writes it: version 2 changed nothing
/// in a file without accounts (ADR-0061).
fn current(v1: &str) -> String {
    let text = v1.replacen("\"schemaVersion\": 1", "\"schemaVersion\": 2", 1);
    assert_ne!(text, v1, "the fixture names its version");
    text
}

fn full() -> String {
    current(V1_FULL)
}

fn minimal() -> String {
    current(V1_MINIMAL)
}

/// A fresh directory per test, removed when the test ends.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mcp-hub-config-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn paths(&self) -> ConfigPaths {
        ConfigPaths::in_dir(&self.0)
    }

    fn with_file(contents: impl AsRef<[u8]>) -> (Self, ConfigPaths) {
        let dir = Self::new();
        let paths = dir.paths();
        fs::write(&paths.file, contents).unwrap();
        (dir, paths)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|r| {
            r.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// Every key and value in `expected` appears in `actual`, at the same place.
/// `actual` may hold more: defaults written out for omitted fields.
fn assert_contains(actual: &Value, expected: &Value, at: &str) {
    match (actual, expected) {
        (Value::Object(a), Value::Object(e)) => {
            for (k, ev) in e {
                let av = a
                    .get(k)
                    .unwrap_or_else(|| panic!("{at}.{k} was dropped on save"));
                assert_contains(av, ev, &format!("{at}.{k}"));
            }
        }
        (Value::Array(a), Value::Array(e)) => {
            assert_eq!(a.len(), e.len(), "{at} changed length");
            for (i, (av, ev)) in a.iter().zip(e).enumerate() {
                assert_contains(av, ev, &format!("{at}[{i}]"));
            }
        }
        _ => assert_eq!(actual, expected, "{at} changed"),
    }
}

fn load_err(contents: &str) -> LoadError {
    let (_dir, paths) = Dir::with_file(contents);
    load(&paths).expect_err("the file should not load")
}

#[test]
fn a_missing_file_gives_the_defaults_and_writes_nothing() {
    let dir = Dir::new();
    let loaded = load(&dir.paths()).unwrap();
    assert_eq!(loaded.source, LoadSource::Missing);
    assert_eq!(loaded.config, ConfigFile::default());
    assert_eq!(loaded.config.catalog_sources[0].url, OFFICIAL_CATALOG_URL);
    assert!(files_in(&dir.0).is_empty());
}

#[test]
fn the_spec_example_loads() {
    let (_dir, paths) = Dir::with_file(full());
    let c = load(&paths).unwrap().config;
    assert_eq!(c.servers.len(), 2);
    let sap = c.server_by_alias("sap-dev").unwrap();
    let Transport::Stdio(t) = &sap.transport else {
        panic!("sap-dev is a stdio server")
    };
    assert_eq!(t.command, "npx");
    assert!(matches!(t.env["SAP_PASSWORD"], ConfigValue::Secret(_)));
    assert_eq!(
        sap.reachability
            .as_ref()
            .unwrap()
            .probe
            .as_ref()
            .unwrap()
            .port,
        Some(44300)
    );
    let docs = c.server_by_alias("docs").unwrap();
    let Transport::Http(h) = &docs.transport else {
        panic!("docs is an http server")
    };
    assert_eq!(h.auth.kind, AuthKind::Oauth);
}

#[test]
fn omitted_fields_take_the_spec_defaults() {
    let (_dir, paths) = Dir::with_file(minimal());
    let c = load(&paths).unwrap().config;
    assert_eq!(c.settings, Settings::default());
    assert_eq!(c.catalog_sources[0].id, "official");
    let s = &c.servers[0];
    assert!(s.enabled);
    assert_eq!(s.start_policy, StartPolicy::Eager);
    assert_eq!(s.health.ping_interval_seconds, 30);
    assert_eq!(s.restart.max_auth_failures, 1);
    assert_eq!(
        s.limits.call_timeout_ms, None,
        "null means: use the global default"
    );
    assert_eq!(s.call_log.capture_level, None);
    assert!(
        s.reachability.is_none(),
        "null means: infer from the transport"
    );
}

/// DATA-MODEL.md §2: an older app must not delete what a newer one added.
#[test]
fn unknown_keys_survive_a_save_at_every_level() {
    let (_dir, paths) = Dir::with_file(full());
    let original: Value = serde_json::from_str(&full()).unwrap();
    let mut store = ConfigStore::open(paths.clone());
    let config = store.config().unwrap().clone();
    store.save(config).unwrap();

    let written = read_json(&paths.file);
    assert_contains(&written, &original, "$");
    // Spot-check the deep ones by name, so a failure reads plainly.
    assert_eq!(written["fromTheFuture"], json!({ "topLevel": true }));
    assert_eq!(written["settings"]["theme"], "dark");
    assert_eq!(written["settings"]["endpoint"]["bindIpv6"], false);
    assert_eq!(written["catalogSources"][0]["pinnedKey"], "ed25519:abc");
    let sap = &written["servers"][0];
    assert_eq!(sap["pinned"], true);
    assert_eq!(sap["transport"]["shimHint"], "npx-cli");
    assert_eq!(sap["transport"]["env"]["SAP_URL"]["note"], "kept");
    assert_eq!(sap["restart"]["jitter"], "full");
    assert_eq!(sap["reachability"]["probe"]["sni"], "sap-dev");
    assert_eq!(sap["capabilityFilter"]["tools"]["mode"], "glob");
    assert_eq!(sap["origin"]["renderedAt"], "2026-12-08T10:00:00Z");
    assert_eq!(
        written["servers"][1]["transport"]["auth"]["resource"],
        "https://mcp.example.com"
    );

    // And it reads back to the same model.
    assert_eq!(load(&paths).unwrap().config, *store.config().unwrap());
}

#[test]
fn a_byte_order_mark_is_accepted() {
    let mut bytes = b"\xEF\xBB\xBF".to_vec();
    bytes.extend_from_slice(minimal().as_bytes());
    let (_dir, paths) = Dir::with_file(bytes);
    assert_eq!(load(&paths).unwrap().config.servers.len(), 1);
}

#[test]
fn broken_json_names_the_line() {
    let e = load_err("{\n  \"schemaVersion\": 1,\n  \"servers\": [\n}\n");
    assert!(matches!(e, LoadError::Syntax { .. }), "{e}");
    assert!(e.to_string().contains("line 4"), "{e}");
}

#[test]
fn a_file_without_a_version_is_not_guessed_at() {
    assert!(matches!(
        load_err("{ \"servers\": [] }"),
        LoadError::NoVersion { .. }
    ));
}

#[test]
fn a_newer_schema_is_a_hard_stop() {
    let e = load_err("{ \"schemaVersion\": 3, \"servers\": [] }");
    assert!(
        matches!(
            e,
            LoadError::TooNew {
                found: 3,
                supported: 2,
                ..
            }
        ),
        "{e}"
    );
    assert!(e.to_string().contains("newer mcp-hub"), "{e}");
}

/// DATA-MODEL.md §8: a new enum value is breaking, so it is refused, with the
/// path to it, rather than guessed at.
#[test]
fn an_unknown_transport_type_names_the_server() {
    let text = minimal().replace("\"type\": \"stdio\"", "\"type\": \"websocket\"");
    let e = load_err(&text);
    let LoadError::Shape { at, message, .. } = &e else {
        panic!("expected a shape error, got {e}")
    };
    assert!(at.starts_with("servers[0]"), "{at}");
    assert!(message.contains("websocket"), "{message}");
}

#[test]
fn a_wrong_type_names_the_field() {
    let text = minimal().replace("\"command\": \"node\"", "\"command\": 42");
    let LoadError::Shape { at, .. } = load_err(&text) else {
        panic!("expected a shape error")
    };
    assert!(at.starts_with("servers[0].transport"), "{at}");
}

#[test]
fn validation_issues_carry_their_paths() {
    let text = minimal().replace("\"alias\": \"everything\"", "\"alias\": \"hub\"");
    let LoadError::Invalid { issues, .. } = load_err(&text) else {
        panic!("expected validation issues")
    };
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].path, "servers[0].alias");
}

#[test]
fn a_file_that_fails_to_load_is_never_overwritten() {
    let broken = "{ \"schemaVersion\": 1, \"servers\": [ { \"alias\": \"half\" ";
    let (_dir, paths) = Dir::with_file(broken);
    let mut store = ConfigStore::open(paths.clone());
    assert!(store.config().is_none());
    assert!(store.load_error().is_some());

    let e = store.save(ConfigFile::default()).unwrap_err();
    assert!(matches!(e, SaveError::LoadFailed(_)), "{e}");
    assert_eq!(fs::read_to_string(&paths.file).unwrap(), broken);
    assert!(!paths.backups.exists());

    // Once the user fixes it, a reload brings the store back.
    fs::write(&paths.file, minimal()).unwrap();
    assert!(store.reload().is_none());
    assert_eq!(store.config().unwrap().servers.len(), 1);
}

#[test]
fn a_newer_file_is_never_overwritten_either() {
    let newer = "{ \"schemaVersion\": 9, \"servers\": [] }";
    let (_dir, paths) = Dir::with_file(newer);
    let mut store = ConfigStore::open(paths.clone());
    assert!(store.save(ConfigFile::default()).is_err());
    assert_eq!(fs::read_to_string(&paths.file).unwrap(), newer);
}

#[test]
fn an_invalid_config_is_not_saved() {
    let (_dir, paths) = Dir::with_file(minimal());
    let mut store = ConfigStore::open(paths.clone());
    let mut config = store.config().unwrap().clone();
    config.servers[0].alias = "Not Valid".into();
    let SaveError::Invalid { issues } = store.save(config).unwrap_err() else {
        panic!("expected validation issues")
    };
    assert_eq!(issues[0].path, "servers[0].alias");
    assert_eq!(fs::read_to_string(&paths.file).unwrap(), minimal());
    // The store still holds what it had.
    assert_eq!(store.config().unwrap().servers[0].alias, "everything");
}

#[test]
fn saving_backs_up_the_previous_file_and_leaves_no_temp_file() {
    let (dir, paths) = Dir::with_file(minimal());
    let mut store = ConfigStore::open(paths.clone());
    let mut config = store.config().unwrap().clone();
    config.servers[0].enabled = false;
    let saved = store.save(config).unwrap();

    let backup = saved.backup.expect("the previous file was backed up");
    assert_eq!(fs::read_to_string(&backup).unwrap(), minimal());
    assert_eq!(read_json(&paths.file)["servers"][0]["enabled"], false);
    assert_eq!(files_in(&dir.0), ["config.backups", "config.json"]);
}

#[test]
fn the_first_save_has_nothing_to_back_up() {
    let dir = Dir::new();
    let mut store = ConfigStore::open(dir.paths());
    assert_eq!(store.source(), Some(&LoadSource::Missing));
    let saved = store.save(ConfigFile::default()).unwrap();
    assert_eq!(saved.backup, None);
    assert_eq!(load(&dir.paths()).unwrap().source, LoadSource::File);
}

#[test]
fn only_the_last_ten_backups_are_kept() {
    let (_dir, paths) = Dir::with_file(minimal());
    let mut store = ConfigStore::open(paths.clone());
    for i in 0..(BACKUPS_KEPT + 3) {
        let mut config = store.config().unwrap().clone();
        config.servers[0].description = Some(format!("save {i}"));
        store.save(config).unwrap();
    }
    let backups = files_in(&paths.backups);
    assert_eq!(backups.len(), BACKUPS_KEPT, "{backups:?}");
    // The newest backup holds the second-to-last save.
    let newest = paths.backups.join(backups.last().unwrap());
    assert_eq!(
        read_json(&newest)["servers"][0]["description"],
        format!("save {}", BACKUPS_KEPT + 1)
    );
}

#[test]
fn a_new_server_round_trips() {
    let dir = Dir::new();
    let mut store = ConfigStore::open(dir.paths());
    let mut config = ConfigFile::default();
    let server = ServerConfig::new(
        "everything",
        Transport::Stdio(StdioTransport {
            command: "node".into(),
            args: vec!["index.js".into()],
            cwd: None,
            env: [("LOG".to_string(), ConfigValue::literal("1"))].into(),
            extra: Extra::new(),
        }),
        Utc::now(),
    )
    .unwrap();
    config.servers.push(server.clone());
    store.save(config).unwrap();

    let loaded = load(&dir.paths()).unwrap().config;
    assert_eq!(loaded.servers, vec![server]);
}

/// DATA-MODEL.md §8: a version-1 file is backed up, migrated and read; its
/// servers are as they were (ADR-0061).
#[test]
fn a_version_1_file_is_backed_up_and_read_as_version_2() {
    let (_dir, paths) = Dir::with_file(V1_FULL);
    let loaded = load(&paths).unwrap();
    let LoadSource::Migrated { from: 1, backup } = &loaded.source else {
        panic!("{:?}", loaded.source)
    };
    assert_eq!(fs::read_to_string(backup).unwrap(), V1_FULL);
    assert_eq!(loaded.config.schema_version, 2);
    let current = load(&Dir::with_file(full()).1).unwrap().config;
    assert_eq!(loaded.config.servers, current.servers);
}

/// ADR-0062: notifications are on unless the file turns one off; a key this
/// version does not know survives a save.
#[test]
fn notifications_default_to_on_and_keep_what_they_do_not_know() {
    let text = minimal().replacen(
        "\"servers\"",
        "\"settings\": { \"notifications\": { \"loginBlocked\": false, \"sound\": \"chime\" } },\n  \"servers\"",
        1,
    );
    let (_dir, paths) = Dir::with_file(&text);
    let mut store = ConfigStore::open(paths.clone());
    let config = store.config().unwrap().clone();
    let notifications = &config.settings.notifications;
    assert!(!notifications.login_blocked);
    assert!(notifications.sign_in_needed && notifications.update_available);
    assert!(ConfigFile::default().settings.notifications.login_blocked);

    store.save(config).unwrap();
    let saved = read_json(&paths.file);
    assert_eq!(saved["settings"]["notifications"]["sound"], "chime");
    assert_eq!(saved["settings"]["notifications"]["loginBlocked"], false);
}
