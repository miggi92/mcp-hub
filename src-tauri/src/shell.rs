//! The hub inside the app: started with the window, kept running when the
//! window closes (ADR-0021), and stopped only by an explicit Quit.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};

use hub_core::calls::CallEvent;
use hub_core::host::{Host, HostOptions, HubState, summarize};
use hub_core::ids::ServerId;
use hub_core::notices::Watch;
use hub_core::registry::{Registry, RegistryEvent};
use hub_core::secrets::SecretStore;
use hub_core::state::StateStore;
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{RwLock, oneshot};

use crate::dto::{
    CommandError, ConnectedClientView, ErrorCode, HubInfo, HubStatus, LogLine, ServerRemoved,
    ServerSummary,
};
use crate::notify::Notes;
use crate::servers;

/// The event that carries a new [`HubInfo`].
pub const STATUS_EVENT: &str = "hub:status";
/// A server changed, or was added: its new [`ServerSummary`].
pub const SERVER_EVENT: &str = "server:state";
/// A server left `config.json`.
pub const REMOVED_EVENT: &str = "server:removed";
/// A line a server wrote to stderr.
pub const LOG_EVENT: &str = "server:log";
/// A call began: its [`CallRow`](crate::dto::CallRow), in flight.
pub const CALL_STARTED: &str = "call:started";
/// A call ended: its row as it ended.
pub const CALL_FINISHED: &str = "call:finished";
/// The window missed calls, or the hub started anew: list them again.
pub const CALL_RESYNC: &str = "call:resync";
/// A client connected, introduced itself or left: the whole list.
pub const CLIENTS_EVENT: &str = "clients:changed";
/// The catalog changed: a refresh, or a source added or removed.
pub const CATALOG_EVENT: &str = "catalog:changed";

/// What the running hub exposes to the shell; absent when it did not start.
#[derive(Clone)]
struct Parts {
    registry: Arc<Registry>,
    secrets: Arc<dyn SecretStore>,
    state: Arc<StateStore>,
    endpoint: String,
    catalog: tokio::sync::watch::Receiver<u64>,
}

/// What a start left: the parts of a running hub, or why it is not running.
struct Running {
    parts: Option<Parts>,
    problem: Option<String>,
    /// Ends the task that turns the hub's changes into events.
    unfollow: Option<oneshot::Sender<()>>,
}

pub struct Shell {
    /// Read by every command; written by a restart and by Quit, which wait
    /// for the commands in flight.
    host: RwLock<Option<Host>>,
    running: StdRwLock<Running>,
    stopping: AtomicBool,
    restarting: AtomicBool,
}

async fn start_host() -> Result<Host, String> {
    match HostOptions::for_current_user() {
        Ok(options) => Host::start(options).await.map_err(|e| e.to_string()),
        Err(e) => Err(format!("no place for the hub's files: {e}")),
    }
}

fn running(started: &Result<Host, String>) -> Running {
    match started {
        Ok(host) => {
            tracing::info!(endpoint = %host.endpoint(), config = %host.config_file().display(), "hub serving");
            Running {
                parts: Some(Parts {
                    registry: host.registry().clone(),
                    secrets: host.secrets().clone(),
                    state: host.state().clone(),
                    endpoint: host.endpoint().to_string(),
                    catalog: host.catalog_changes(),
                }),
                problem: None,
                unfollow: None,
            }
        }
        Err(problem) => {
            tracing::error!("the hub did not start: {problem}");
            Running {
                parts: None,
                problem: Some(problem.clone()),
                unfollow: None,
            }
        }
    }
}

impl Shell {
    /// Start the hub. A hub that cannot start leaves the app open, saying why.
    pub async fn start() -> Self {
        let started = start_host().await;
        Self {
            running: StdRwLock::new(running(&started)),
            host: RwLock::new(started.ok()),
            stopping: AtomicBool::new(false),
            restarting: AtomicBool::new(false),
        }
    }

    fn parts(&self) -> Option<Parts> {
        self.running.read().ok()?.parts.clone()
    }

    fn problem(&self) -> Option<String> {
        self.running.read().ok()?.problem.clone()
    }

    pub fn info(&self) -> HubInfo {
        let version = env!("CARGO_PKG_VERSION").to_owned();
        let stopped = |problem: Option<String>| HubInfo {
            version: version.clone(),
            state: HubStatus::Stopped,
            endpoint: None,
            servers: 0,
            serving: 0,
            needs_attention: 0,
            clients: 0,
            config_issue: None,
            problem,
        };
        if self.stopping.load(Ordering::SeqCst) {
            return stopped(Some("mcp-hub is shutting down".into()));
        }
        if self.restarting.load(Ordering::SeqCst) {
            return stopped(Some("mcp-hub is restarting".into()));
        }
        let Some(parts) = self.parts() else {
            return stopped(self.problem());
        };
        let summary = summarize(
            &parts.registry.snapshot(),
            parts.secrets.status(),
            parts.registry.config_issue().as_ref(),
        );
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        HubInfo {
            version,
            state: match summary.state {
                HubState::Ready => HubStatus::Ready,
                HubState::Locked => HubStatus::Locked,
                HubState::Degraded => HubStatus::Degraded,
            },
            endpoint: Some(parts.endpoint.clone()),
            servers: count(summary.servers),
            serving: count(summary.serving),
            needs_attention: count(summary.needs_attention),
            clients: count(parts.registry.sessions().count()),
            config_issue: summary.config_issue,
            problem: None,
        }
    }

    /// The clients connected right now; none while the hub is not running.
    pub fn connected(&self) -> Vec<ConnectedClientView> {
        self.parts()
            .map(|p| connected(&p.registry))
            .unwrap_or_default()
    }

    /// The settings in `config.json`, while the hub runs and is not being
    /// restarted.
    pub fn settings_now(&self) -> Option<hub_core::config::Settings> {
        let host = self.host.try_read().ok()?;
        host.as_ref()?.settings().ok().map(|(settings, _)| settings)
    }

    /// `state.json`, while the hub runs.
    pub fn state(&self) -> Option<Arc<StateStore>> {
        self.parts().map(|p| p.state)
    }

    /// Run `act` against the running hub, or say that it is not running.
    pub async fn with_host<T>(
        &self,
        act: impl AsyncFnOnce(&Host) -> Result<T, CommandError>,
    ) -> Result<T, CommandError> {
        let host = self.host.read().await;
        match host.as_ref() {
            Some(host) if !self.stopping.load(Ordering::SeqCst) => act(host).await,
            _ => Err(
                CommandError::new(ErrorCode::HubStopped, "mcp-hub is not running")
                    .with_detail(self.problem().unwrap_or_default()),
            ),
        }
    }

    /// Stop the hub and start it again from `config.json`: for what it reads
    /// only at start, such as the secret backend. Claude loses the servers
    /// until they are ready again. `then` runs against the new hub before any
    /// command does, e.g. to unlock its vault.
    pub async fn restart(
        &self,
        app: &AppHandle,
        then: impl FnOnce(&Host),
    ) -> Result<(), CommandError> {
        let mut host = self.host.write().await;
        if self.stopping.load(Ordering::SeqCst) {
            return Err(CommandError::new(
                ErrorCode::HubStopped,
                "mcp-hub is shutting down",
            ));
        }
        self.restarting.store(true, Ordering::SeqCst);
        emit(app, STATUS_EVENT, self.info());
        if let Some(stop) = self
            .running
            .write()
            .ok()
            .and_then(|mut r| r.unfollow.take())
        {
            let _ = stop.send(());
        }
        if let Some(old) = host.take() {
            old.shutdown().await;
        }
        let started = start_host().await;
        if let Ok(new) = &started {
            then(new);
        }
        if let Ok(mut r) = self.running.write() {
            *r = running(&started);
        }
        *host = started.ok();
        self.restarting.store(false, Ordering::SeqCst);
        drop(host);
        self.follow(app);
        emit(app, STATUS_EVENT, self.info());
        match self.problem() {
            None => Ok(()),
            Some(problem) => Err(CommandError::new(
                ErrorCode::HubStopped,
                "mcp-hub did not start again",
            )
            .with_detail(problem)),
        }
    }

    /// Keep the window current: a new [`HubInfo`] whenever anything changes,
    /// a server's new summary when it changes, and its stderr as it arrives.
    /// Nothing polls. Every server's summary goes out once at the start, so a
    /// window open across a restart sees the new hub.
    pub fn follow(&self, app: &AppHandle) {
        let Some(parts) = self.parts() else {
            return;
        };
        let (unfollow, mut ended) = oneshot::channel::<()>();
        if let Ok(mut r) = self.running.write() {
            r.unfollow = Some(unfollow);
        }
        let registry = parts.registry.clone();
        let mut events = registry.subscribe();
        let mut calls = registry.calls().subscribe();
        let mut store = parts.secrets.watch_status();
        let mut sessions = registry.sessions().subscribe();
        let mut catalog = parts.catalog.clone();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            let mut logs: HashMap<ServerId, JoinHandle<()>> = HashMap::new();
            // What each server is now is known; only a change is notified
            // (ADR-0062).
            let mut watch = Watch::default();
            let notes = Notes::start(&app);
            for view in registry.snapshot() {
                watch.seed(&view.config.id, view.state.status);
                follow_log(&app, &registry, &view.config.id, &mut logs);
                emit(&app, SERVER_EVENT, servers::summary(&view, &registry));
            }
            // A new hub has a new call log, and no clients yet.
            emit(&app, CALL_RESYNC, ());
            emit(&app, CLIENTS_EVENT, connected(&registry));
            loop {
                let store_changed = async {
                    match store.as_mut() {
                        Some(store) => store.changed().await.is_ok(),
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    _ = &mut ended => break,
                    event = events.recv() => match event {
                        Ok(event) => {
                            notice(&registry, &event, &mut watch, &notes);
                            server_changed(&app, &registry, &event, &mut logs);
                        }
                        // Fell behind: everything may have changed. What was
                        // missed is not notified.
                        Err(RecvError::Lagged(_)) => {
                            for view in registry.snapshot() {
                                watch.seed(&view.config.id, view.state.status);
                                emit(&app, SERVER_EVENT, servers::summary(&view, &registry));
                            }
                        }
                        Err(RecvError::Closed) => break,
                    },
                    open = store_changed => {
                        if !open {
                            store = None;
                        }
                    }
                    changed = sessions.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        sessions.borrow_and_update();
                        emit(&app, CLIENTS_EVENT, connected(&registry));
                    }
                    changed = catalog.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        catalog.borrow_and_update();
                        emit(&app, CATALOG_EVENT, ());
                        continue;
                    }
                    call = calls.recv() => {
                        match call {
                            Ok(CallEvent::Started(record)) => {
                                emit(&app, CALL_STARTED, crate::calls::row(&record));
                            }
                            Ok(CallEvent::Finished(record)) => {
                                emit(&app, CALL_FINISHED, crate::calls::row(&record));
                            }
                            Err(RecvError::Lagged(_)) => emit(&app, CALL_RESYNC, ()),
                            Err(RecvError::Closed) => break,
                        }
                        // Calls do not change the status bar.
                        continue;
                    }
                }
                emit(&app, STATUS_EVENT, app.state::<Shell>().info());
            }
            for (_, task) in logs {
                task.abort();
            }
        });
    }

    /// Stop the hub: calls in flight drain, every server stops, the runtime
    /// descriptor goes. Safe to call twice.
    pub async fn stop(&self, app: &AppHandle) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = app.emit(STATUS_EVENT, self.info());
        if let Some(host) = self.host.write().await.take() {
            host.shutdown().await;
        }
    }
}

fn emit<T: serde::Serialize + Clone>(app: &AppHandle, event: &str, payload: T) {
    if let Err(e) = app.emit(event, payload) {
        tracing::warn!(event, error = %e, "an event could not be sent to the window");
    }
}

fn connected(registry: &Registry) -> Vec<ConnectedClientView> {
    registry
        .sessions()
        .list()
        .into_iter()
        .map(|c| ConnectedClientView {
            id: c.id.to_string(),
            name: c.name,
            version: c.version,
            connected_at: c.connected_at.to_rfc3339(),
            calls: c.calls,
        })
        .collect()
}

/// A state change worth a desktop notification goes to `notes` (ADR-0062).
fn notice(registry: &Registry, event: &RegistryEvent, watch: &mut Watch, notes: &Notes) {
    match event {
        RegistryEvent::State { id, status } => {
            if let Some(notice) = watch.changed(id, *status)
                && let Some(view) = registry.get(id)
            {
                notes.send(notice, view.config.alias.clone());
            }
        }
        RegistryEvent::Removed { id } => watch.forget(id),
        RegistryEvent::Listed { .. } | RegistryEvent::Configured { .. } => {}
    }
}

fn server_changed(
    app: &AppHandle,
    registry: &Arc<Registry>,
    event: &RegistryEvent,
    logs: &mut HashMap<ServerId, JoinHandle<()>>,
) {
    match event {
        RegistryEvent::State { id, .. }
        | RegistryEvent::Listed { id }
        | RegistryEvent::Configured { id } => {
            follow_log(app, registry, id, logs);
            if let Some(view) = registry.get(id) {
                let summary: ServerSummary = servers::summary(&view, registry);
                emit(app, SERVER_EVENT, summary);
            }
        }
        RegistryEvent::Removed { id } => {
            if let Some(task) = logs.remove(id) {
                task.abort();
            }
            emit(app, REMOVED_EVENT, ServerRemoved { id: id.to_string() });
        }
    }
}

/// Forward a server's stderr lines as `server:log`, once per server. They
/// were masked when they were captured (BACKEND.md §8.5).
fn follow_log(
    app: &AppHandle,
    registry: &Registry,
    id: &ServerId,
    logs: &mut HashMap<ServerId, JoinHandle<()>>,
) {
    if logs.contains_key(id) {
        return;
    }
    let Some(tail) = registry.stderr(id) else {
        return;
    };
    let mut lines = tail.subscribe();
    let app = app.clone();
    let server = id.to_string();
    let task = tauri::async_runtime::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match lines.recv().await {
                Ok((_, line)) => emit(
                    &app,
                    LOG_EVENT,
                    LogLine {
                        id: server.clone(),
                        line,
                    },
                ),
                Err(RecvError::Lagged(missed)) => emit(
                    &app,
                    LOG_EVENT,
                    LogLine {
                        id: server.clone(),
                        line: format!("[{missed} lines not shown: the window fell behind]"),
                    },
                ),
                Err(RecvError::Closed) => break,
            }
        }
    });
    logs.insert(id.clone(), task);
}
