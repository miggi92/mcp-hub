//! The in-memory set of configured servers and their live state (BACKEND.md §2
//! `registry`, DATA-MODEL.md §4).
//!
//! It is the only place that knows the current truth. The supervisor writes
//! to it; the aggregator and, later, the UI derive from it, never from the
//! file. Every state change is broadcast as a [`RegistryEvent`].

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use rmcp::model::{Implementation, Tool};
use rmcp::{Peer, RoleClient};
use tokio::sync::{Notify, broadcast};

use crate::config::ServerConfig;
use crate::ids::ServerId;
use crate::naming::{exposed_name, is_valid_tool_name};

/// DATA-MODEL.md §4. Not every state is reachable yet: probing and
/// `Unreachable` arrive with the reachability probe, the auth states with the
/// failure classification and the secret store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    Disabled,
    Stopped,
    Probing,
    Unreachable,
    Starting,
    Ready,
    Degraded,
    Failed,
    NeedsAuth,
    AuthBlocked,
    NeedsUnlock,
    Stopping,
}

impl Status {
    /// Whether calls are routed to the server in this state. `Degraded` still
    /// is: one missed ping is not a reason to refuse work.
    pub fn serves(self) -> bool {
        matches!(self, Self::Ready | Self::Degraded)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Stopped => "stopped",
            Self::Probing => "probing",
            Self::Unreachable => "unreachable",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
            Self::NeedsAuth => "needs authentication",
            Self::AuthBlocked => "blocked after a failed login",
            Self::NeedsUnlock => "waiting for the secret store to be unlocked",
            Self::Stopping => "stopping",
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The last error, kept verbatim (ARCHITECTURE.md §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorRecord {
    pub message: String,
    pub at: DateTime<Utc>,
}

/// DATA-MODEL.md §4, as far as this milestone fills it in.
#[derive(Debug, Clone)]
pub struct ServerState {
    pub status: Status,
    pub since: Instant,
    pub server_info: Option<Implementation>,
    pub protocol_version: Option<String>,
    pub tool_count: usize,
    pub consecutive_failures: u32,
    pub next_retry_at: Option<Instant>,
    pub last_error: Option<ErrorRecord>,
}

impl ServerState {
    fn initial(config: &ServerConfig) -> Self {
        Self {
            status: if config.enabled {
                Status::Stopped
            } else {
                Status::Disabled
            },
            since: Instant::now(),
            server_info: None,
            protocol_version: None,
            tool_count: 0,
            consecutive_failures: 0,
            next_retry_at: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryEvent {
    /// A server moved to `status`.
    State { id: ServerId, status: Status },
}

/// What a running server offers, built once per start. Calls are routed
/// through it; when the server stops, the registry drops it.
pub struct Session {
    alias: String,
    peer: Peer<RoleClient>,
    /// Exposed under `{alias}_{name}`.
    tools: Vec<Tool>,
    /// Exposed name → original name. Routing never re-splits a name: an
    /// original may contain underscores of its own (ADR-0007).
    routes: HashMap<String, String>,
    in_flight: InFlight,
}

impl Session {
    /// The exposed view of what the server listed. Untrusted input: a name
    /// outside the protocol's character set is skipped, never "repaired" into
    /// a name the server did not offer.
    pub fn new(alias: &str, peer: Peer<RoleClient>, discovered: Vec<Tool>) -> Self {
        let mut tools = Vec::with_capacity(discovered.len());
        let mut routes = HashMap::with_capacity(discovered.len());
        for mut tool in discovered {
            let original = tool.name.to_string();
            if !is_valid_tool_name(&original) {
                tracing::warn!(alias = %alias, name = ?original, "tool skipped: name outside the protocol's character set");
                continue;
            }
            let exposed = exposed_name(alias, &original);
            if routes.contains_key(&exposed) {
                tracing::warn!(alias = %alias, name = %original, "tool skipped: reported twice");
                continue;
            }
            tool.name = exposed.clone().into();
            routes.insert(exposed, original);
            tools.push(tool);
        }
        Self {
            alias: alias.to_owned(),
            peer,
            tools,
            routes,
            in_flight: InFlight::default(),
        }
    }

    pub fn alias(&self) -> &str {
        &self.alias
    }

    pub fn peer(&self) -> &Peer<RoleClient> {
        &self.peer
    }

    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }

    pub fn original_name(&self, exposed: &str) -> Option<&str> {
        self.routes.get(exposed).map(String::as_str)
    }

    /// Count a call as running until the guard is dropped.
    pub fn begin_call(&self) -> CallGuard {
        self.in_flight.begin()
    }

    pub fn calls_in_flight(&self) -> usize {
        self.in_flight.count()
    }

    /// Wait until no call is running, or `grace` has passed. True if idle.
    pub async fn drain(&self, grace: Duration) -> bool {
        self.in_flight.wait_idle(grace).await
    }
}

#[derive(Default, Clone)]
struct InFlight(Arc<InFlightInner>);

#[derive(Default)]
struct InFlightInner {
    count: AtomicUsize,
    idle: Notify,
}

impl InFlight {
    fn begin(&self) -> CallGuard {
        self.0.count.fetch_add(1, Ordering::SeqCst);
        CallGuard(self.clone())
    }

    fn count(&self) -> usize {
        self.0.count.load(Ordering::SeqCst)
    }

    async fn wait_idle(&self, grace: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            let notified = self.0.idle.notified();
            if self.count() == 0 {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.count() == 0;
            }
        }
    }
}

/// Marks one call as running; dropping it ends the call.
pub struct CallGuard(InFlight);

impl Drop for CallGuard {
    fn drop(&mut self) {
        if self.0.0.count.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.0.idle.notify_waiters();
        }
    }
}

struct Entry {
    config: ServerConfig,
    state: ServerState,
    session: Option<Arc<Session>>,
}

/// A server as seen from outside: its configuration and a copy of its state.
#[derive(Debug, Clone)]
pub struct ServerView {
    pub config: ServerConfig,
    pub state: ServerState,
}

pub struct Registry {
    servers: RwLock<BTreeMap<ServerId, Entry>>,
    events: broadcast::Sender<RegistryEvent>,
}

/// Enough for a UI that falls behind for a moment; a slower receiver gets
/// `Lagged` and re-reads the registry.
const EVENT_BUFFER: usize = 256;

impl Registry {
    pub fn new(servers: impl IntoIterator<Item = ServerConfig>) -> Arc<Self> {
        let servers = servers
            .into_iter()
            .map(|config| {
                let state = ServerState::initial(&config);
                (
                    config.id.clone(),
                    Entry {
                        config,
                        state,
                        session: None,
                    },
                )
            })
            .collect();
        Arc::new(Self {
            servers: RwLock::new(servers),
            events: broadcast::channel(EVENT_BUFFER).0,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RegistryEvent> {
        self.events.subscribe()
    }

    /// Every server, ordered by alias.
    pub fn snapshot(&self) -> Vec<ServerView> {
        let mut views: Vec<ServerView> = self
            .read()
            .values()
            .map(|e| ServerView {
                config: e.config.clone(),
                state: e.state.clone(),
            })
            .collect();
        views.sort_by(|a, b| a.config.alias.cmp(&b.config.alias));
        views
    }

    pub fn get(&self, id: &ServerId) -> Option<ServerView> {
        self.read().get(id).map(|e| ServerView {
            config: e.config.clone(),
            state: e.state.clone(),
        })
    }

    pub fn find_alias(&self, alias: &str) -> Option<ServerId> {
        self.read()
            .values()
            .find(|e| e.config.alias == alias)
            .map(|e| e.config.id.clone())
    }

    pub fn session(&self, id: &ServerId) -> Option<Arc<Session>> {
        self.read().get(id).and_then(|e| e.session.clone())
    }

    /// The sessions of every server that serves calls, ordered by alias.
    pub fn serving(&self) -> Vec<Arc<Session>> {
        let mut sessions: Vec<Arc<Session>> = self
            .read()
            .values()
            .filter(|e| e.state.status.serves())
            .filter_map(|e| e.session.clone())
            .collect();
        sessions.sort_by(|a, b| a.alias().cmp(b.alias()));
        sessions
    }

    /// Move a server to `status`, let `update` adjust the rest, and announce
    /// the change. Unknown ids are ignored: the server was removed meanwhile.
    pub(crate) fn transition(
        &self,
        id: &ServerId,
        status: Status,
        update: impl FnOnce(&mut ServerState),
    ) {
        {
            let mut servers = self.write();
            let Some(entry) = servers.get_mut(id) else {
                return;
            };
            let before = entry.state.status;
            entry.state.status = status;
            if before != status {
                entry.state.since = Instant::now();
            }
            if !status.serves() {
                entry.session = None;
            }
            update(&mut entry.state);
            tracing::info!(
                alias = %entry.config.alias,
                from = %before,
                to = %status,
                error = entry.state.last_error.as_ref().map(|e| e.message.as_str()),
                "server state"
            );
        }
        let _ = self.events.send(RegistryEvent::State {
            id: id.clone(),
            status,
        });
    }

    /// A started server: its session is what calls are routed through.
    pub(crate) fn ready(&self, id: &ServerId, session: Arc<Session>, info: ReadyInfo) {
        {
            let mut servers = self.write();
            let Some(entry) = servers.get_mut(id) else {
                return;
            };
            entry.state.tool_count = session.tools().len();
            entry.state.server_info = info.server_info;
            entry.state.protocol_version = info.protocol_version;
            entry.session = Some(session);
        }
        self.transition(id, Status::Ready, |s| {
            s.consecutive_failures = 0;
            s.next_retry_at = None;
        });
    }

    /// A call failed in a way that says something about the server: a
    /// `Ready` server becomes `Degraded` until its next answered ping.
    pub(crate) fn degrade(&self, id: &ServerId) {
        let ready = self
            .read()
            .get(id)
            .is_some_and(|e| e.state.status == Status::Ready);
        if ready {
            self.transition(id, Status::Degraded, |_| {});
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<ServerId, Entry>> {
        // A panic while holding the lock leaves plain data behind; keep going.
        self.servers.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<ServerId, Entry>> {
        self.servers.write().unwrap_or_else(|e| e.into_inner())
    }
}

/// What the handshake told about a server.
#[derive(Debug, Clone, Default)]
pub(crate) struct ReadyInfo {
    pub server_info: Option<Implementation>,
    pub protocol_version: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn drain_waits_for_running_calls() {
        let in_flight = InFlight::default();
        assert!(in_flight.wait_idle(Duration::ZERO).await);

        let guard = in_flight.begin();
        assert!(!in_flight.wait_idle(Duration::from_millis(20)).await);

        let waiter = {
            let in_flight = in_flight.clone();
            tokio::spawn(async move { in_flight.wait_idle(Duration::from_secs(5)).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(guard);
        assert!(waiter.await.unwrap());
        assert_eq!(in_flight.count(), 0);
    }
}
