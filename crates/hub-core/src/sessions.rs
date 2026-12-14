//! The clients connected right now (ADR-0044, DATA-MODEL.md §4): one entry
//! per session on the hub's endpoint, in memory only.
//!
//! A session opens when a bridge's hello was accepted and ends when its
//! [`ClientSession`] is dropped, which is when the MCP session over that
//! connection is over. The name and version are what the client gave in
//! `initialize`: untrusted text, kept short and free of control characters.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use rmcp::model::Implementation;
use tokio::sync::watch;

/// The most characters of a name or version that are kept.
const MAX_TEXT_CHARS: usize = 120;

/// One connected client, as the UI lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedClient {
    /// This hub run's number for the session.
    pub id: u64,
    pub name: Option<String>,
    pub version: Option<String>,
    pub connected_at: DateTime<Utc>,
    /// The `tools/call`, `resources/read` and `prompts/get` requests it sent.
    pub calls: u64,
}

#[derive(Default)]
struct Open {
    next: u64,
    sessions: BTreeMap<u64, ConnectedClient>,
}

/// Every open session of this hub run.
pub struct Sessions {
    open: Mutex<Open>,
    /// Bumped when a session opens, introduces itself or ends; not per call.
    changed: watch::Sender<u64>,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            open: Mutex::new(Open::default()),
            changed: watch::channel(0).0,
        }
    }
}

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify(&self) {
        self.changed.send_modify(|generation| *generation += 1);
    }

    /// A session opens. It is listed until the returned handle is dropped.
    pub fn open(self: &Arc<Self>) -> Arc<ClientSession> {
        let id = {
            let mut open = self.lock();
            open.next += 1;
            let id = open.next;
            open.sessions.insert(
                id,
                ConnectedClient {
                    id,
                    name: None,
                    version: None,
                    connected_at: Utc::now(),
                    calls: 0,
                },
            );
            id
        };
        self.notify();
        Arc::new(ClientSession {
            id,
            sessions: self.clone(),
            introduced: AtomicBool::new(false),
        })
    }

    /// Every open session, oldest first.
    pub fn list(&self) -> Vec<ConnectedClient> {
        self.lock().sessions.values().cloned().collect()
    }

    pub fn count(&self) -> usize {
        self.lock().sessions.len()
    }

    /// Changes when the list does, except for call counts.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

/// One open session; dropping it ends the session's entry.
pub struct ClientSession {
    id: u64,
    sessions: Arc<Sessions>,
    introduced: AtomicBool,
}

impl ClientSession {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The client said who it is. Only the first introduction counts, and
    /// only it is announced.
    pub fn introduce(&self, info: &Implementation) {
        if self.introduced.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(entry) = self.sessions.lock().sessions.get_mut(&self.id) {
            entry.name = shown(&info.name);
            entry.version = shown(&info.version);
        }
        self.sessions.notify();
    }

    /// Whether it introduced itself already.
    pub fn is_introduced(&self) -> bool {
        self.introduced.load(Ordering::SeqCst)
    }

    /// It sent a call.
    pub fn count_call(&self) {
        if let Some(entry) = self.sessions.lock().sessions.get_mut(&self.id) {
            entry.calls += 1;
        }
    }
}

impl Drop for ClientSession {
    fn drop(&mut self) {
        let removed = self.sessions.lock().sessions.remove(&self.id).is_some();
        if removed {
            self.sessions.notify();
        }
    }
}

/// Untrusted text as it may be shown: no control characters, clamped, and
/// nothing at all when nothing is left.
fn shown(text: &str) -> Option<String> {
    let cleaned: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_listed_while_it_lasts() {
        let sessions = Arc::new(Sessions::default());
        let mut changes = sessions.subscribe();
        let first = sessions.open();
        let second = sessions.open();
        assert_eq!(sessions.count(), 2);
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();

        first.introduce(&Implementation::new("claude-code", "2.1.0"));
        first.introduce(&Implementation::new("someone-else", "9"));
        first.count_call();
        first.count_call();
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();

        let listed = sessions.list();
        assert_eq!(listed[0].name.as_deref(), Some("claude-code"));
        assert_eq!(listed[0].version.as_deref(), Some("2.1.0"));
        assert_eq!(listed[0].calls, 2);
        assert_eq!(listed[1].name, None);
        // Calls are not announced.
        second.count_call();
        assert!(!changes.has_changed().unwrap());

        drop(first);
        assert!(changes.has_changed().unwrap());
        assert_eq!(sessions.list().len(), 1);
        assert_eq!(sessions.list()[0].id, second.id());
    }

    #[test]
    fn untrusted_names_are_cleaned_and_clamped() {
        assert_eq!(shown("a\u{1b}[31mb\n"), Some("a[31mb".to_owned()));
        assert_eq!(shown(" \t "), None);
        assert_eq!(shown(&"x".repeat(500)).unwrap().len(), MAX_TEXT_CHARS);
    }
}
