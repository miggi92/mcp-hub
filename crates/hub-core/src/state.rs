//! `state.json`: what must survive a hub restart (DATA-MODEL.md §4.1,
//! ADR-0017, ADR-0034).
//!
//! For now that is each server's login budget: how many possible login
//! failures it had since its last good start, and whether it is blocked. A
//! restart must neither reset that nor spend it, which is the whole reason it
//! is written down (an exception to ADR-0008).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::Extra;
use crate::config::store::write_atomically;
use crate::ids::ServerId;

/// The `schemaVersion` this build reads and writes.
pub const STATE_SCHEMA_VERSION: u32 = 1;

/// One server's login budget.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AuthRecord {
    /// Possible login failures since the last good start.
    pub failures: u32,
    /// `Some` while the server is blocked.
    pub blocked_since: Option<DateTime<Utc>>,
    /// Why it was blocked, for the person who has to unblock it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl AuthRecord {
    pub fn is_blocked(&self) -> bool {
        self.blocked_since.is_some()
    }

    fn is_empty(&self) -> bool {
        self.failures == 0 && self.blocked_since.is_none() && self.extra.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateFile {
    schema_version: u32,
    #[serde(default)]
    auth: BTreeMap<ServerId, AuthRecord>,
    /// The one-off notice that closing the window keeps the hub running was
    /// shown (ADR-0021).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    tray_notice_shown: bool,
    /// Autostart was offered once, whatever the answer (ADR-0021, ADR-0045).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    autostart_offered: bool,
    /// The last version whose What's new was seen, or that was installed
    /// fresh (ADR-0019).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_seen_version: Option<String>,
    /// The last version a notification announced (ADR-0062).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_notified_update: Option<String>,
    #[serde(flatten)]
    extra: Extra,
}

/// The state file and its in-memory copy. Every change is written through at
/// once: they are rare, small, and exactly the ones that must not be lost.
#[derive(Debug)]
pub struct StateStore {
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Inner {
    file: StateFile,
    /// Why the file on disk could not be read. While set, it is never
    /// overwritten, and the supervisor blocks servers with credentials.
    unreadable: Option<String>,
}

impl StateStore {
    /// No file: for tests, and for a hub that has no place to keep state.
    pub fn in_memory() -> Self {
        Self::with(None, StateFile::default(), None)
    }

    /// Read `path`. A missing file is an empty state. One that exists but
    /// cannot be read is kept as it is and reported by [`Self::unreadable`].
    pub fn open(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(bytes) => match parse(&bytes) {
                Ok(file) => Self::with(Some(path.to_owned()), file, None),
                Err(why) => {
                    let why = format!("{} could not be read: {why}", path.display());
                    tracing::error!(
                        "{why}; it is left as it is, and servers with credentials stay blocked"
                    );
                    Self::with(Some(path.to_owned()), StateFile::default(), Some(why))
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Self::with(Some(path.to_owned()), StateFile::default(), None)
            }
            Err(e) => {
                let why = format!("{} could not be read: {e}", path.display());
                tracing::error!("{why}; servers with credentials stay blocked");
                Self::with(Some(path.to_owned()), StateFile::default(), Some(why))
            }
        }
    }

    fn with(path: Option<PathBuf>, file: StateFile, unreadable: Option<String>) -> Self {
        Self {
            path,
            inner: Mutex::new(Inner { file, unreadable }),
        }
    }

    /// Why the file on disk could not be read, if it could not.
    pub fn unreadable(&self) -> Option<String> {
        self.lock().unreadable.clone()
    }

    /// A server's budget; the empty one if nothing is recorded.
    pub fn auth(&self, id: &ServerId) -> AuthRecord {
        self.lock().file.auth.get(id).cloned().unwrap_or_default()
    }

    /// Change a server's budget and write the file. An empty record is
    /// removed rather than kept.
    pub fn update_auth(&self, id: &ServerId, change: impl FnOnce(&mut AuthRecord)) -> AuthRecord {
        let mut inner = self.lock();
        let mut record = inner.file.auth.get(id).cloned().unwrap_or_default();
        change(&mut record);
        let before = inner.file.auth.get(id).cloned().unwrap_or_default();
        if record.is_empty() {
            inner.file.auth.remove(id);
        } else {
            inner.file.auth.insert(id.clone(), record.clone());
        }
        if record != before {
            self.write(&mut inner);
        }
        record
    }

    /// Drop a server's record: it left the configuration, or its credential
    /// was changed (ADR-0034).
    pub fn forget(&self, id: &ServerId) {
        let mut inner = self.lock();
        if inner.file.auth.remove(id).is_some() {
            self.write(&mut inner);
        }
    }

    /// Whether the notice that closing the window keeps the hub running was
    /// shown already (ADR-0021).
    pub fn tray_notice_shown(&self) -> bool {
        self.lock().file.tray_notice_shown
    }

    /// Remember that the notice was shown, so it never is again.
    pub fn set_tray_notice_shown(&self) {
        let mut inner = self.lock();
        if !inner.file.tray_notice_shown {
            inner.file.tray_notice_shown = true;
            self.write(&mut inner);
        }
    }

    /// Whether autostart was offered already (ADR-0045).
    pub fn autostart_offered(&self) -> bool {
        self.lock().file.autostart_offered
    }

    /// Remember that autostart was offered, so it never is again.
    pub fn set_autostart_offered(&self) {
        let mut inner = self.lock();
        if !inner.file.autostart_offered {
            inner.file.autostart_offered = true;
            self.write(&mut inner);
        }
    }

    /// The last version whose What's new was seen (ADR-0019).
    pub fn last_seen_version(&self) -> Option<String> {
        self.lock().file.last_seen_version.clone()
    }

    /// Remember `version` as seen.
    pub fn set_last_seen_version(&self, version: &str) {
        let mut inner = self.lock();
        if inner.file.last_seen_version.as_deref() != Some(version) {
            inner.file.last_seen_version = Some(version.to_owned());
            self.write(&mut inner);
        }
    }

    /// The last version a notification announced (ADR-0062).
    pub fn last_notified_update(&self) -> Option<String> {
        self.lock().file.last_notified_update.clone()
    }

    /// Remember that a notification announced `version`.
    pub fn set_last_notified_update(&self, version: &str) {
        let mut inner = self.lock();
        if inner.file.last_notified_update.as_deref() != Some(version) {
            inner.file.last_notified_update = Some(version.to_owned());
            self.write(&mut inner);
        }
    }

    fn write(&self, inner: &mut Inner) {
        let Some(path) = &self.path else {
            return;
        };
        if inner.unreadable.is_some() {
            return;
        }
        inner.file.schema_version = STATE_SCHEMA_VERSION;
        let mut bytes = match serde_json::to_vec_pretty(&inner.file) {
            Ok(bytes) => bytes,
            Err(e) => {
                tracing::error!(error = %e, "state.json could not be encoded; not written");
                return;
            }
        };
        bytes.push(b'\n');
        if let Some(dir) = path.parent()
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            tracing::error!(error = %e, "the directory for state.json could not be created");
            return;
        }
        if let Err(e) = write_atomically(path, &bytes) {
            // The block still holds for this run; only its survival of a
            // restart is at risk, and that is worth an error in the log.
            tracing::error!(path = %path.display(), error = %e, "state.json could not be written");
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn parse(bytes: &[u8]) -> Result<StateFile, String> {
    let file: StateFile = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if file.schema_version == 0 {
        return Err("it has no schemaVersion".to_owned());
    }
    if file.schema_version > STATE_SCHEMA_VERSION {
        return Err(format!(
            "it was written by a newer mcp-hub (schema version {}; this one reads up to {STATE_SCHEMA_VERSION})",
            file.schema_version
        ));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).unwrap();
        let dir = std::env::temp_dir().join(format!("mcp-hub-state-{}", u64::from_le_bytes(bytes)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn id() -> ServerId {
        ServerId::generate().unwrap()
    }

    #[test]
    fn a_missing_file_is_an_empty_state_and_is_created_on_the_first_change() {
        let path = temp_dir().join("state.json");
        let store = StateStore::open(&path);
        assert!(store.unreadable().is_none());
        let server = id();
        assert_eq!(store.auth(&server), AuthRecord::default());

        store.update_auth(&server, |r| r.failures = 1);
        let reopened = StateStore::open(&path);
        assert_eq!(reopened.auth(&server).failures, 1);
    }

    #[test]
    fn a_block_survives_a_reopen_and_unknown_keys_are_kept() {
        let path = temp_dir().join("state.json");
        let server = id();
        std::fs::write(
            &path,
            format!(
                r#"{{ "schemaVersion": 1, "lastSeenVersion": "9.9.9",
                     "auth": {{ "{}": {{ "failures": 1, "blockedSince": "2026-12-09T10:00:00Z",
                                       "reason": "wrong password", "note": "kept" }} }} }}"#,
                server
            ),
        )
        .unwrap();
        let store = StateStore::open(&path);
        assert_eq!(store.last_seen_version().as_deref(), Some("9.9.9"));
        let record = store.auth(&server);
        assert!(record.is_blocked());
        assert_eq!(record.reason.as_deref(), Some("wrong password"));

        let other = id();
        store.update_auth(&other, |r| r.failures = 1);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("lastSeenVersion"), "{text}");
        assert!(text.contains("\"note\": \"kept\""), "{text}");
    }

    #[test]
    fn the_tray_notice_is_remembered_once_shown() {
        let path = temp_dir().join("state.json");
        let store = StateStore::open(&path);
        assert!(!store.tray_notice_shown());
        store.set_tray_notice_shown();
        assert!(StateStore::open(&path).tray_notice_shown());
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("\"trayNoticeShown\": true"), "{written}");

        assert!(!store.autostart_offered());
        store.set_autostart_offered();
        let reread = StateStore::open(&path);
        assert!(reread.autostart_offered());
        assert!(reread.tray_notice_shown());
    }

    #[test]
    fn the_last_announced_update_is_remembered() {
        let path = temp_dir().join("state.json");
        let store = StateStore::open(&path);
        assert_eq!(store.last_notified_update(), None);
        store.set_last_notified_update("0.2.0");
        let reread = StateStore::open(&path);
        assert_eq!(reread.last_notified_update().as_deref(), Some("0.2.0"));
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("\"lastNotifiedUpdate\": \"0.2.0\""),
            "{written}"
        );
    }

    #[test]
    fn an_empty_record_is_removed_and_forget_drops_one() {
        let path = temp_dir().join("state.json");
        let store = StateStore::open(&path);
        let server = id();
        store.update_auth(&server, |r| r.failures = 2);
        store.update_auth(&server, |r| r.failures = 0);
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains(&server.to_string())
        );

        store.update_auth(&server, |r| r.failures = 1);
        store.forget(&server);
        assert_eq!(StateStore::open(&path).auth(&server), AuthRecord::default());
    }

    #[test]
    fn an_unreadable_file_is_reported_and_never_overwritten() {
        let path = temp_dir().join("state.json");
        std::fs::write(&path, "{ not json").unwrap();
        let store = StateStore::open(&path);
        assert!(store.unreadable().is_some());
        store.update_auth(&id(), |r| r.failures = 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");

        std::fs::write(&path, r#"{ "schemaVersion": 99 }"#).unwrap();
        assert!(
            StateStore::open(&path)
                .unreadable()
                .unwrap()
                .contains("newer mcp-hub")
        );
    }
}
