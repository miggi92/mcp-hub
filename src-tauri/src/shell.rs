//! The hub inside the app: started with the window, kept running when the
//! window closes (ADR-0021), and stopped only by an explicit Quit.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hub_core::host::{Host, HostOptions, HubState, summarize};
use hub_core::ids::ServerId;
use hub_core::registry::{Registry, RegistryEvent};
use hub_core::secrets::SecretStore;
use hub_core::state::StateStore;
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::RwLock;

use crate::dto::{
    CommandError, ErrorCode, HubInfo, HubStatus, LogLine, ServerRemoved, ServerSummary,
};
use crate::servers;

/// The event that carries a new [`HubInfo`].
pub const STATUS_EVENT: &str = "hub:status";
/// A server changed, or was added: its new [`ServerSummary`].
pub const SERVER_EVENT: &str = "server:state";
/// A server left `config.json`.
pub const REMOVED_EVENT: &str = "server:removed";
/// A line a server wrote to stderr.
pub const LOG_EVENT: &str = "server:log";

/// What the running hub exposes to the shell; absent when it did not start.
struct Parts {
    registry: Arc<Registry>,
    secrets: Arc<dyn SecretStore>,
    state: Arc<StateStore>,
    endpoint: String,
}

pub struct Shell {
    /// Read by every command; written once, by Quit.
    host: RwLock<Option<Host>>,
    parts: Option<Parts>,
    /// Why the hub is not running.
    problem: Option<String>,
    stopping: AtomicBool,
}

impl Shell {
    /// Start the hub. A hub that cannot start leaves the app open, saying why.
    pub async fn start() -> Self {
        let started = match HostOptions::for_current_user() {
            Ok(options) => Host::start(options).await.map_err(|e| e.to_string()),
            Err(e) => Err(format!("no place for the hub's files: {e}")),
        };
        match started {
            Ok(host) => {
                tracing::info!(endpoint = %host.endpoint(), config = %host.config_file().display(), "hub serving");
                let parts = Parts {
                    registry: host.registry().clone(),
                    secrets: host.secrets().clone(),
                    state: host.state().clone(),
                    endpoint: host.endpoint().to_string(),
                };
                Self {
                    host: RwLock::new(Some(host)),
                    parts: Some(parts),
                    problem: None,
                    stopping: AtomicBool::new(false),
                }
            }
            Err(problem) => {
                tracing::error!("the hub did not start: {problem}");
                Self {
                    host: RwLock::new(None),
                    parts: None,
                    problem: Some(problem),
                    stopping: AtomicBool::new(false),
                }
            }
        }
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
            config_issue: None,
            problem,
        };
        let Some(parts) = &self.parts else {
            return stopped(self.problem.clone());
        };
        if self.stopping.load(Ordering::SeqCst) {
            return stopped(Some("mcp-hub is shutting down".into()));
        }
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
            config_issue: summary.config_issue,
            problem: None,
        }
    }

    /// `state.json`, while the hub runs.
    pub fn state(&self) -> Option<&Arc<StateStore>> {
        self.parts.as_ref().map(|p| &p.state)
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
                    .with_detail(self.problem.clone().unwrap_or_default()),
            ),
        }
    }

    /// Keep the window current: a new [`HubInfo`] whenever anything changes,
    /// a server's new summary when it changes, and its stderr as it arrives.
    /// Nothing polls.
    pub fn follow(&self, app: &AppHandle) {
        let Some(parts) = &self.parts else {
            return;
        };
        let registry = parts.registry.clone();
        let mut events = registry.subscribe();
        let mut store = parts.secrets.watch_status();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            let mut logs: HashMap<ServerId, JoinHandle<()>> = HashMap::new();
            for view in registry.snapshot() {
                follow_log(&app, &registry, &view.config.id, &mut logs);
            }
            loop {
                let store_changed = async {
                    match store.as_mut() {
                        Some(store) => store.changed().await.is_ok(),
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    event = events.recv() => match event {
                        Ok(event) => server_changed(&app, &registry, &event, &mut logs),
                        // Fell behind: everything may have changed.
                        Err(RecvError::Lagged(_)) => {
                            for view in registry.snapshot() {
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
