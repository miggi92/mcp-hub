//! The in-memory set of configured servers and their live state (BACKEND.md §2
//! `registry`, DATA-MODEL.md §4).
//!
//! It is the only place that knows the current truth. The supervisor writes
//! to it; the aggregator and, later, the UI derive from it, never from the
//! file. Every change is broadcast as a [`RegistryEvent`].

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use rmcp::model::{Implementation, Prompt, Resource, ResourceTemplate, Tool};
use rmcp::{Peer, RoleClient};
use tokio::sync::{Notify, broadcast};

use crate::auth::LoginWatch;
use crate::calls::CallLog;
use crate::config::ServerConfig;
use crate::ids::ServerId;
use crate::naming::{exposed_name, exposed_uri, is_valid_name, is_valid_uri};
use crate::sessions::Sessions;
use crate::state::AuthRecord;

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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    pub counts: Counts,
    pub consecutive_failures: u32,
    pub next_retry_at: Option<Instant>,
    pub last_error: Option<ErrorRecord>,
    /// The last reachability probe, if one ran (ADR-0016).
    pub last_probe: Option<ProbeRecord>,
    pub next_probe_at: Option<Instant>,
    /// Mirrored from `state.json` (ADR-0034).
    pub auth: AuthRecord,
    /// A sign-in with OAuth is under way: the browser has the address, and
    /// the hub waits for its answer (ADR-0055).
    pub signing_in: bool,
}

/// One probe's outcome, for the dashboard and `hub_status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRecord {
    /// What was probed, safe to show (no credentials, query or fragment).
    pub target: String,
    /// How long it took, or why it failed.
    pub outcome: Result<Duration, String>,
    pub at: DateTime<Utc>,
}

impl ServerState {
    pub(crate) fn initial(config: &ServerConfig) -> Self {
        Self {
            status: if config.enabled {
                Status::Stopped
            } else {
                Status::Disabled
            },
            since: Instant::now(),
            server_info: None,
            protocol_version: None,
            counts: Counts::default(),
            consecutive_failures: 0,
            next_retry_at: None,
            last_error: None,
            last_probe: None,
            next_probe_at: None,
            auth: AuthRecord::default(),
            signing_in: false,
        }
    }
}

/// How much a running server exposes, after the hub's own checks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub tools: usize,
    pub resources: usize,
    pub resource_templates: usize,
    pub prompts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryEvent {
    /// A server moved to `status`.
    State { id: ServerId, status: Status },
    /// What a running server lists changed: it said so with `list_changed`.
    Listed { id: ServerId },
    /// A server was added, or its configuration changed.
    Configured { id: ServerId },
    /// A server was removed from the configuration.
    Removed { id: ServerId },
}

/// Everything a server listed, as it listed it. The supervisor keeps it, so a
/// change to one kind lists only that kind again.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub tools: Vec<Tool>,
    pub resources: Vec<Resource>,
    pub resource_templates: Vec<ResourceTemplate>,
    pub prompts: Vec<Prompt>,
}

/// What a running server offers, built once per start and again when it
/// announces a change. Calls are routed through it; when the server stops,
/// the registry drops it.
pub struct Session {
    alias: String,
    peer: Peer<RoleClient>,
    /// Exposed under `{alias}_{name}`.
    tools: Vec<Tool>,
    /// Exposed name → original name. Routing never re-splits a name: an
    /// original may contain underscores of its own (ADR-0007).
    tool_routes: HashMap<String, String>,
    /// Exposed under `{alias}_{name}`, routed like tools.
    prompts: Vec<Prompt>,
    prompt_routes: HashMap<String, String>,
    /// Exposed under `mcphub://{alias}/{uri}`; a read is routed by that
    /// prefix, not by a map (ADR-0033).
    resources: Vec<Resource>,
    resource_templates: Vec<ResourceTemplate>,
    in_flight: InFlight,
    /// Failed logins after the start, for this run (ADR-0038).
    login: Arc<LoginWatch>,
}

impl Session {
    /// The exposed view of what the server listed. Untrusted input: a name or
    /// URI the hub will not republish is skipped, never "repaired" into one
    /// the server did not offer.
    pub fn new(alias: &str, peer: Peer<RoleClient>, catalog: Catalog) -> Self {
        let (tools, tool_routes) = expose_named(
            alias,
            "tool",
            catalog.tools,
            |t| t.name.to_string(),
            |t, name| t.name = name.into(),
        );
        let (prompts, prompt_routes) = expose_named(
            alias,
            "prompt",
            catalog.prompts,
            |p| p.name.clone(),
            |p, name| p.name = name,
        );
        let resources = expose_uris(alias, "resource", catalog.resources, |r| &mut r.uri);
        let resource_templates = expose_uris(
            alias,
            "resource template",
            catalog.resource_templates,
            |t| &mut t.uri_template,
        );
        Self {
            alias: alias.to_owned(),
            peer,
            tools,
            tool_routes,
            prompts,
            prompt_routes,
            resources,
            resource_templates,
            in_flight: InFlight::default(),
            login: Arc::default(),
        }
    }

    /// Watch this run for failed logins with `login` (ADR-0038).
    #[must_use]
    pub fn watching(mut self, login: Arc<LoginWatch>) -> Self {
        self.login = login;
        self
    }

    /// What watches this run for failed logins.
    pub fn login(&self) -> &LoginWatch {
        &self.login
    }

    /// The same connection with a new catalog, after the server announced a
    /// change. Calls running on the old view keep counting: they are still in
    /// flight on the same connection.
    pub fn with_catalog(&self, catalog: Catalog) -> Self {
        let mut session = Self::new(&self.alias, self.peer.clone(), catalog);
        session.in_flight = self.in_flight.clone();
        session.login = self.login.clone();
        session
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

    pub fn prompts(&self) -> &[Prompt] {
        &self.prompts
    }

    pub fn resources(&self) -> &[Resource] {
        &self.resources
    }

    pub fn resource_templates(&self) -> &[ResourceTemplate] {
        &self.resource_templates
    }

    pub fn counts(&self) -> Counts {
        Counts {
            tools: self.tools.len(),
            resources: self.resources.len(),
            resource_templates: self.resource_templates.len(),
            prompts: self.prompts.len(),
        }
    }

    /// The server's own name for an exposed tool name.
    pub fn original_tool(&self, exposed: &str) -> Option<&str> {
        self.tool_routes.get(exposed).map(String::as_str)
    }

    /// The server's own name for an exposed prompt name.
    pub fn original_prompt(&self, exposed: &str) -> Option<&str> {
        self.prompt_routes.get(exposed).map(String::as_str)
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

/// Republish named entries under `{alias}_{name}`: entries whose name is
/// outside the protocol's set, or that repeat one already seen, are skipped.
fn expose_named<T>(
    alias: &str,
    kind: &str,
    discovered: Vec<T>,
    name: impl Fn(&T) -> String,
    rename: impl Fn(&mut T, String),
) -> (Vec<T>, HashMap<String, String>) {
    let mut exposed_items = Vec::with_capacity(discovered.len());
    let mut routes = HashMap::with_capacity(discovered.len());
    for mut item in discovered {
        let original = name(&item);
        if !is_valid_name(&original) {
            tracing::warn!(alias = %alias, name = ?original, "{kind} skipped: name outside the protocol's character set");
            continue;
        }
        let exposed = exposed_name(alias, &original);
        if routes.contains_key(&exposed) {
            tracing::warn!(alias = %alias, name = %original, "{kind} skipped: reported twice");
            continue;
        }
        rename(&mut item, exposed.clone());
        routes.insert(exposed, original);
        exposed_items.push(item);
    }
    (exposed_items, routes)
}

/// Republish entries identified by a URI under `mcphub://{alias}/{uri}`:
/// entries whose URI the hub will not republish, or that repeat one already
/// seen, are skipped.
fn expose_uris<T>(
    alias: &str,
    kind: &str,
    discovered: Vec<T>,
    uri: impl Fn(&mut T) -> &mut String,
) -> Vec<T> {
    let mut seen = std::collections::HashSet::with_capacity(discovered.len());
    let mut exposed_items = Vec::with_capacity(discovered.len());
    for mut item in discovered {
        let field = uri(&mut item);
        if !is_valid_uri(field) {
            tracing::warn!(alias = %alias, uri = ?field, "{kind} skipped: URI with control characters");
            continue;
        }
        if !seen.insert(field.clone()) {
            tracing::warn!(alias = %alias, uri = %field, "{kind} skipped: reported twice");
            continue;
        }
        *field = exposed_uri(alias, field);
        exposed_items.push(item);
    }
    exposed_items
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
    stderr: Arc<StderrTail>,
}

impl Entry {
    fn new(config: ServerConfig) -> Self {
        Self {
            state: ServerState::initial(&config),
            config,
            session: None,
            stderr: Arc::new(StderrTail::default()),
        }
    }
}

/// A server's capture level in the call log, and whether its calls go to
/// disk (ADR-0014, ADR-0046).
fn follow_call_log(calls: &CallLog, config: &ServerConfig) {
    calls.set_override(&config.id, config.call_log.capture_level);
    calls.set_disk(&config.id, Some(&config.call_log));
}

/// The last lines a server wrote to stderr, kept across its restarts so the
/// output of a crash is still there after it (BACKEND.md §8 "stderr buffer").
/// Opaque, untrusted text: shown, and matched against the server's own login
/// failure patterns (ADR-0034), never interpreted otherwise.
#[derive(Debug)]
pub struct StderrTail {
    inner: Mutex<TailInner>,
    /// The latest run whose stderr reached its end.
    closed: tokio::sync::watch::Sender<u64>,
    /// Each line as it arrives, with its run, for whoever watches the run
    /// (ADR-0038).
    arrived: broadcast::Sender<(u64, String)>,
}

#[derive(Debug, Default)]
struct TailInner {
    lines: VecDeque<String>,
    /// The current run, counted from 1.
    run: u64,
    /// What the current run wrote, for classifying its failure.
    run_lines: VecDeque<String>,
}

impl Default for StderrTail {
    fn default() -> Self {
        Self {
            inner: Mutex::new(TailInner::default()),
            closed: tokio::sync::watch::channel(0).0,
            arrived: broadcast::channel(StderrTail::LINES).0,
        }
    }
}

impl StderrTail {
    /// Lines kept per server. Each line is already capped where it is read,
    /// so this bounds the buffer too.
    pub const LINES: usize = 100;

    /// A new run begins: `marker` separates its output from the last one's.
    /// Returns the run's number.
    pub fn begin_run(&self, marker: String) -> u64 {
        let mut inner = self.lock();
        inner.run += 1;
        inner.run_lines.clear();
        push_capped(&mut inner.lines, marker);
        inner.run
    }

    /// The run lines are attributed to now.
    pub fn current_run(&self) -> u64 {
        self.lock().run
    }

    /// A line from `run`. Lines of an earlier run that arrive late go to the
    /// shared buffer only.
    pub fn push_from(&self, run: u64, line: String) {
        let mut inner = self.lock();
        if run == inner.run {
            push_capped(&mut inner.run_lines, line.clone());
            let _ = self.arrived.send((run, line.clone()));
        }
        push_capped(&mut inner.lines, line);
    }

    /// Lines as they arrive, from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<(u64, String)> {
        self.arrived.subscribe()
    }

    /// What `run` wrote so far, if it is still the current run.
    pub fn run_lines(&self, run: u64) -> Vec<String> {
        let inner = self.lock();
        if inner.run == run {
            inner.run_lines.iter().cloned().collect()
        } else {
            Vec::new()
        }
    }

    pub fn push(&self, line: String) {
        let run = self.current_run();
        self.push_from(run, line);
    }

    /// `run`'s stderr reached its end: the process closed it or exited.
    pub fn end_run(&self, run: u64) {
        self.closed.send_if_modified(|closed| {
            let later = run > *closed;
            if later {
                *closed = run;
            }
            later
        });
    }

    /// What `run` wrote, once its stderr has ended or `wait` has passed,
    /// whichever comes first: a process that just failed may still have lines
    /// on their way.
    pub async fn run_output(&self, run: u64, wait: Duration) -> Vec<String> {
        let mut closed = self.closed.subscribe();
        let _ = tokio::time::timeout(wait, closed.wait_for(|c| *c >= run)).await;
        let inner = self.lock();
        if inner.run == run {
            inner.run_lines.iter().cloned().collect()
        } else {
            Vec::new()
        }
    }

    /// The last `n` lines, oldest first.
    pub fn last(&self, n: usize) -> Vec<String> {
        let inner = self.lock();
        inner
            .lines
            .iter()
            .skip(inner.lines.len().saturating_sub(n))
            .cloned()
            .collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TailInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn push_capped(lines: &mut VecDeque<String>, line: String) {
    if lines.len() == StderrTail::LINES {
        lines.pop_front();
    }
    lines.push_back(line);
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
    /// Why the configuration on disk is not the one running, if it is not.
    config_issue: RwLock<Option<ErrorRecord>>,
    /// Every call to every server (ADR-0014). Kept here so each server's
    /// capture level follows its configuration.
    calls: Arc<CallLog>,
    /// The clients connected right now (ADR-0044).
    sessions: Arc<Sessions>,
}

/// Enough for a UI that falls behind for a moment; a slower receiver gets
/// `Lagged` and re-reads the registry.
const EVENT_BUFFER: usize = 256;

impl Registry {
    pub fn new(servers: impl IntoIterator<Item = ServerConfig>) -> Arc<Self> {
        let calls = Arc::new(CallLog::default());
        let servers = servers
            .into_iter()
            .map(|config| {
                follow_call_log(&calls, &config);
                (config.id.clone(), Entry::new(config))
            })
            .collect();
        Arc::new(Self {
            servers: RwLock::new(servers),
            events: broadcast::channel(EVENT_BUFFER).0,
            config_issue: RwLock::new(None),
            calls,
            sessions: Arc::new(Sessions::default()),
        })
    }

    /// The call log.
    pub fn calls(&self) -> &Arc<CallLog> {
        &self.calls
    }

    /// The clients connected right now.
    pub fn sessions(&self) -> &Arc<Sessions> {
        &self.sessions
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

    /// Where a server's stderr goes; the same buffer across its restarts.
    pub fn stderr(&self, id: &ServerId) -> Option<Arc<StderrTail>> {
        self.read().get(id).map(|e| e.stderr.clone())
    }

    /// Why `config.json` on disk is not what is running, if it is not: the
    /// file failed to load and the last good configuration stays in force.
    pub fn config_issue(&self) -> Option<ErrorRecord> {
        self.config_issue
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_config_issue(&self, issue: Option<ErrorRecord>) {
        *self.config_issue.write().unwrap_or_else(|e| e.into_inner()) = issue;
    }

    /// A new server, in `Stopped` or `Disabled`. An id that is already
    /// there is left alone.
    pub(crate) fn insert(&self, config: ServerConfig) {
        let id = config.id.clone();
        {
            let mut servers = self.write();
            if servers.contains_key(&id) {
                return;
            }
            tracing::info!(alias = %config.alias, "server added");
            follow_call_log(&self.calls, &config);
            servers.insert(id.clone(), Entry::new(config));
        }
        let _ = self.events.send(RegistryEvent::Configured { id });
    }

    /// Replace a server's configuration. Its state is left alone; whoever
    /// calls this restarts the server if the change needs it.
    pub(crate) fn update_config(&self, config: ServerConfig) {
        let id = config.id.clone();
        {
            let mut servers = self.write();
            let Some(entry) = servers.get_mut(&id) else {
                return;
            };
            // Takes effect with the next call; nothing restarts (ADR-0014).
            if config.call_log != entry.config.call_log {
                follow_call_log(&self.calls, &config);
            }
            entry.config = config;
        }
        let _ = self.events.send(RegistryEvent::Configured { id });
    }

    /// Forget a server. Stop it first.
    pub(crate) fn remove(&self, id: &ServerId) {
        let removed = self.write().remove(id);
        // Its records stay, under the alias they were made with; its files
        // on disk go (ADR-0046).
        self.calls.set_override(id, None);
        self.calls.set_disk(id, None);
        if let Err(e) = self.calls.delete_files(Some(id)) {
            tracing::warn!(error = %e, "the removed server's call-log files could not be deleted");
        }
        if let Some(entry) = removed {
            tracing::info!(alias = %entry.config.alias, "server removed");
            let _ = self.events.send(RegistryEvent::Removed { id: id.clone() });
        }
    }

    /// A running server's new view, after it announced a change.
    pub(crate) fn replace_session(&self, id: &ServerId, session: Arc<Session>) {
        {
            let mut servers = self.write();
            let Some(entry) = servers.get_mut(id) else {
                return;
            };
            if !entry.state.status.serves() {
                return;
            }
            entry.state.counts = session.counts();
            entry.session = Some(session);
        }
        let _ = self.events.send(RegistryEvent::Listed { id: id.clone() });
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

    /// Change a server's state without moving it to another status: a probe
    /// result, its login budget. Observers hear of it like of a transition.
    pub(crate) fn update_state(&self, id: &ServerId, update: impl FnOnce(&mut ServerState)) {
        let status = {
            let mut servers = self.write();
            let Some(entry) = servers.get_mut(id) else {
                return;
            };
            update(&mut entry.state);
            entry.state.status
        };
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
            entry.state.counts = session.counts();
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

    #[test]
    fn stderr_keeps_the_last_lines() {
        let tail = StderrTail::default();
        for i in 0..StderrTail::LINES + 5 {
            tail.push(i.to_string());
        }
        let all = tail.last(usize::MAX);
        assert_eq!(all.len(), StderrTail::LINES);
        assert_eq!(all.first().map(String::as_str), Some("5"));
        assert_eq!(tail.last(2), vec!["103".to_owned(), "104".to_owned()]);
    }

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
