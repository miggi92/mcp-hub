//! The hub inside the app: started with the window, kept running when the
//! window closes (ADR-0021), and stopped only by an explicit Quit.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hub_core::host::{Host, HostOptions, HubState, summarize};
use hub_core::registry::Registry;
use hub_core::secrets::SecretStore;
use hub_core::state::StateStore;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Mutex;

use crate::dto::{HubInfo, HubStatus};

/// The event that carries a new [`HubInfo`].
pub const STATUS_EVENT: &str = "hub:status";

/// What the running hub exposes to the shell; absent when it did not start.
struct Parts {
    registry: Arc<Registry>,
    secrets: Arc<dyn SecretStore>,
    state: Arc<StateStore>,
    endpoint: String,
}

pub struct Shell {
    host: Mutex<Option<Host>>,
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
                    host: Mutex::new(Some(host)),
                    parts: Some(parts),
                    problem: None,
                    stopping: AtomicBool::new(false),
                }
            }
            Err(problem) => {
                tracing::error!("the hub did not start: {problem}");
                Self {
                    host: Mutex::new(None),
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

    /// Send a new [`HubInfo`] whenever a server changes state or the vault
    /// locks or unlocks. Nothing polls.
    pub fn follow(&self, app: &AppHandle) {
        let Some(parts) = &self.parts else {
            return;
        };
        let mut events = parts.registry.subscribe();
        let mut store = parts.secrets.watch_status();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let store_changed = async {
                    match store.as_mut() {
                        Some(store) => store.changed().await.is_ok(),
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    event = events.recv() => {
                        if let Err(RecvError::Closed) = event {
                            break;
                        }
                    }
                    open = store_changed => {
                        if !open {
                            store = None;
                        }
                    }
                }
                let info = app.state::<Shell>().info();
                if let Err(e) = app.emit(STATUS_EVENT, info) {
                    tracing::warn!(error = %e, "the status could not be sent to the window");
                }
            }
        });
    }

    /// Stop the hub: calls in flight drain, every server stops, the runtime
    /// descriptor goes. Safe to call twice.
    pub async fn stop(&self, app: &AppHandle) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = app.emit(STATUS_EVENT, self.info());
        if let Some(host) = self.host.lock().await.take() {
            host.shutdown().await;
        }
    }
}
