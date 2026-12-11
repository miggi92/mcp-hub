//! The hub as one running thing (ARCHITECTURE.md §3.1): `config.json`, the
//! secret store, the IPC endpoint and its runtime descriptor, the supervisor
//! with every server, and the MCP surface the bridges talk to. The desktop
//! app and the development hub (`examples/hub.rs`) both start it here, so
//! they cannot drift apart.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hub_ipc::{Endpoint, Listener, Token, app_local_dir, runtime_dir};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::config::watch::POLL_INTERVAL;
use crate::config::{ConfigPaths, ConfigStore, ConfigWatcher, SaveError, SecretBackend};
use crate::hub::{Published, serve_ipc};
use crate::ids::ServerId;
use crate::proxy::{HubProxy, ProxyOptions};
use crate::registry::{ErrorRecord, Registry, ServerView, Status};
use crate::secrets::{KeychainStore, SecretStore, StoreStatus};
use crate::state::StateStore;
use crate::supervisor::{Supervisor, SupervisorOptions};
use crate::vault::FileVaultStore;

/// Where a hub keeps what it reads and writes.
#[derive(Clone)]
pub struct HostOptions {
    pub paths: ConfigPaths,
    pub endpoint: Endpoint,
    /// Where `runtime.json` goes, for the bridge to find.
    pub runtime_dir: PathBuf,
    /// Per-server working directories go under `<work_root>/servers/<id>`.
    pub work_root: Option<PathBuf>,
    /// The store to use instead of the one `settings.secretBackend` names:
    /// for tests.
    pub secrets: Option<Arc<dyn SecretStore>>,
}

impl HostOptions {
    /// The places every hub of this user uses.
    pub fn for_current_user() -> io::Result<Self> {
        Ok(Self {
            paths: ConfigPaths::for_current_user()?,
            endpoint: Endpoint::for_current_user()?,
            runtime_dir: runtime_dir()?,
            work_root: Some(app_local_dir()?),
            secrets: None,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The bind is the single-instance lock (ADR-0026).
    #[error("another mcp-hub is already serving {0}; quit it first")]
    AlreadyRunning(Endpoint),
    #[error("the IPC endpoint {endpoint} cannot be opened: {source}")]
    Bind {
        endpoint: Endpoint,
        #[source]
        source: io::Error,
    },
    #[error("there is no randomness for the bridge token")]
    Token,
    #[error("the runtime descriptor cannot be written: {0}")]
    Publish(#[source] io::Error),
}

/// Why a change from the app did not reach `config.json`.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("config.json cannot be changed while it does not load: {0}")]
    NotLoaded(String),
    #[error("there is no such server in config.json")]
    UnknownServer,
    #[error(transparent)]
    Save(#[from] SaveError),
}

/// The hub as a whole, in the words of the status bar (FRONTEND.md §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubState {
    /// Serving, and nothing needs the user.
    Ready,
    /// The file vault waits for its master password; servers that need a
    /// secret wait with it.
    Locked,
    /// Serving, but something needs the user: a server that failed, is
    /// blocked or unreachable, a config file that did not load, or a secret
    /// store that cannot be reached.
    Degraded,
}

/// What the status bar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub state: HubState,
    /// Servers in `config.json`.
    pub servers: usize,
    /// Servers whose calls are routed right now.
    pub serving: usize,
    /// Servers that need the user: failed, blocked, unreachable or waiting
    /// for a login or the vault.
    pub needs_attention: usize,
    /// Why `config.json` is not the configuration running, if it is not.
    pub config_issue: Option<String>,
}

/// The status bar's view of a set of servers and the secret store.
pub fn summarize(
    servers: &[ServerView],
    store: StoreStatus,
    config_issue: Option<&ErrorRecord>,
) -> Summary {
    let attention = |status: Status| {
        matches!(
            status,
            Status::Failed
                | Status::Unreachable
                | Status::NeedsAuth
                | Status::AuthBlocked
                | Status::NeedsUnlock
        )
    };
    let serving = servers.iter().filter(|v| v.state.status.serves()).count();
    let needs_attention = servers.iter().filter(|v| attention(v.state.status)).count();
    let state = if store == StoreStatus::Locked {
        HubState::Locked
    } else if needs_attention > 0 || config_issue.is_some() || store == StoreStatus::Unavailable {
        HubState::Degraded
    } else {
        HubState::Ready
    };
    Summary {
        state,
        servers: servers.len(),
        serving,
        needs_attention,
        config_issue: config_issue.map(|e| e.message.clone()),
    }
}

/// A running hub. Dropping it stops serving too, but without waiting:
/// [`Host::shutdown`] lets calls in flight drain first (ADR-0022).
pub struct Host {
    registry: Arc<Registry>,
    supervisor: Arc<Supervisor>,
    secrets: Arc<dyn SecretStore>,
    vault: Option<Arc<FileVaultStore>>,
    state: Arc<StateStore>,
    endpoint: Endpoint,
    paths: ConfigPaths,
    config_file: PathBuf,
    descriptor: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    served: Option<JoinHandle<()>>,
}

impl Host {
    /// Start the hub: load `config.json`, open the secret store, bind the
    /// endpoint, publish the descriptor and start the eager servers. A file
    /// that does not load leaves the hub running with no servers and the file
    /// untouched (DATA-MODEL.md §2). Must run inside a Tokio runtime, which
    /// then carries the hub.
    pub async fn start(options: HostOptions) -> Result<Self, StartError> {
        let HostOptions {
            paths,
            endpoint,
            runtime_dir,
            work_root,
            secrets,
        } = options;
        // Before loading, so an edit in between is noticed.
        let watcher = ConfigWatcher::new(paths.clone(), POLL_INTERVAL);
        let store = ConfigStore::open(paths);
        if let Some(error) = store.load_error() {
            tracing::error!(file = %store.paths().file.display(), "{error}");
        }
        let (servers, settings) = match store.config() {
            Some(config) => (config.servers.clone(), config.settings.clone()),
            None => (Vec::new(), Default::default()),
        };

        // The bind is the single-instance lock (ADR-0026): a second hub stops
        // here, before it has started a single server. Publish only after it.
        let listener = Listener::bind(&endpoint).map_err(|source| {
            if source.kind() == io::ErrorKind::AddrInUse {
                StartError::AlreadyRunning(endpoint.clone())
            } else {
                StartError::Bind {
                    endpoint: endpoint.clone(),
                    source,
                }
            }
        })?;
        let token = Token::generate().map_err(|_| StartError::Token)?;
        let published =
            Published::publish(&runtime_dir, &endpoint, &token).map_err(StartError::Publish)?;
        let descriptor = published.path();

        let registry = Registry::new(servers);
        registry.calls().configure(settings.call_log.clone());
        if let Some(error) = store.load_error() {
            registry.set_config_issue(Some(ErrorRecord {
                message: error.to_string(),
                at: chrono::Utc::now(),
            }));
        }
        // Login blocks survive a restart (ADR-0017, ADR-0034): read before
        // any server starts.
        let state = Arc::new(StateStore::open(&store.paths().state));
        let config_dir = store
            .paths()
            .file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let (secrets, vault) = match secrets {
            Some(secrets) => (secrets, None),
            None => open_store(settings.secret_backend, &config_dir),
        };

        let supervisor = Supervisor::new(
            registry.clone(),
            SupervisorOptions {
                work_root,
                probe_timeout: Duration::from_millis(settings.reachability.probe_timeout_ms),
                reprobe_interval: Duration::from_secs(u64::from(
                    settings.reachability.reprobe_interval_seconds,
                )),
                state: state.clone(),
                secrets: secrets.clone(),
            },
        );
        supervisor.start_eager();
        let proxy = HubProxy::new(
            supervisor.clone(),
            ProxyOptions {
                default_call_timeout: Duration::from_millis(settings.default_call_timeout_ms),
            },
        );
        let follower = tokio::spawn({
            let supervisor = supervisor.clone();
            async move { supervisor.follow_config(watcher, settings).await }
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let served = tokio::spawn({
            let supervisor = supervisor.clone();
            async move {
                serve_ipc(
                    listener,
                    token,
                    proxy,
                    async {
                        // Asked to stop, or the host was dropped.
                        let _ = stopped.await;
                        tracing::info!("shutting down");
                    },
                    // Bridges stay connected while calls drain, so their
                    // answers arrive.
                    async {
                        follower.abort();
                        supervisor.shutdown().await;
                    },
                )
                .await;
                drop(published);
            }
        });

        Ok(Self {
            registry,
            supervisor,
            secrets,
            vault,
            state,
            endpoint,
            paths: store.paths().clone(),
            config_file: store.paths().file.clone(),
            descriptor,
            stop: Some(stop),
            served: Some(served),
        })
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    pub fn supervisor(&self) -> &Arc<Supervisor> {
        &self.supervisor
    }

    pub fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    /// The file vault, when it is the store in use.
    pub fn vault(&self) -> Option<&Arc<FileVaultStore>> {
        self.vault.as_ref()
    }

    /// `state.json`.
    pub fn state(&self) -> &Arc<StateStore> {
        &self.state
    }

    /// Where the bridges connect.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn config_file(&self) -> &Path {
        &self.config_file
    }

    /// `runtime.json`, while the hub serves.
    pub fn descriptor(&self) -> &Path {
        &self.descriptor
    }

    pub fn summary(&self) -> Summary {
        summarize(
            &self.registry.snapshot(),
            self.secrets.status(),
            self.registry.config_issue().as_ref(),
        )
    }

    /// Enable or disable a server. Written to `config.json` the way every
    /// change is (ADR-0032), then applied at once rather than when the file
    /// watcher notices.
    pub async fn set_enabled(&self, id: &ServerId, enabled: bool) -> Result<(), EditError> {
        let mut store = ConfigStore::open(self.paths.clone());
        let mut file = match (store.config(), store.load_error()) {
            (Some(file), _) => file.clone(),
            (None, error) => {
                return Err(EditError::NotLoaded(
                    error.map(|e| e.to_string()).unwrap_or_default(),
                ));
            }
        };
        let server = file
            .servers
            .iter_mut()
            .find(|s| &s.id == id)
            .ok_or(EditError::UnknownServer)?;
        if server.enabled == enabled {
            return Ok(());
        }
        server.enabled = enabled;
        server.updated_at = chrono::Utc::now();
        let servers = file.servers.clone();
        store.save(file)?;
        self.supervisor.apply(servers).await;
        Ok(())
    }

    /// Stop accepting bridges, let calls in flight drain, stop every server
    /// and remove the descriptor.
    pub async fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(served) = self.served.take()
            && let Err(e) = served.await
        {
            tracing::error!(error = %e, "the hub did not shut down cleanly");
        }
    }
}

/// The OS keychain, or the file vault, which starts locked (ADR-0039).
fn open_store(
    backend: SecretBackend,
    config_dir: &Path,
) -> (Arc<dyn SecretStore>, Option<Arc<FileVaultStore>>) {
    match backend {
        SecretBackend::Keychain => {
            let keychain = Arc::new(KeychainStore::for_hub(config_dir));
            if keychain.status() == StoreStatus::Unavailable {
                tracing::warn!(store = ?keychain, "the keychain cannot be reached: servers that need a secret will fail");
            }
            (keychain, None)
        }
        SecretBackend::FileVault => {
            let vault = Arc::new(FileVaultStore::for_hub(config_dir));
            (vault.clone(), Some(vault))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ServerConfig, StdioTransport, Transport};
    use crate::registry::ServerState;

    fn view(status: Status) -> ServerView {
        let config = ServerConfig::new(
            "s",
            Transport::Stdio(StdioTransport {
                command: "x".into(),
                args: Vec::new(),
                cwd: None,
                env: Default::default(),
                extra: Default::default(),
            }),
            chrono::Utc::now(),
        )
        .unwrap();
        let mut state = ServerState::initial(&config);
        state.status = status;
        ServerView { config, state }
    }

    #[test]
    fn the_summary_names_what_needs_the_user() {
        let ready = summarize(
            &[view(Status::Ready), view(Status::Stopped)],
            StoreStatus::Unlocked,
            None,
        );
        assert_eq!(ready.state, HubState::Ready);
        assert_eq!((ready.servers, ready.serving), (2, 1));

        let blocked = summarize(
            &[view(Status::Ready), view(Status::AuthBlocked)],
            StoreStatus::Unlocked,
            None,
        );
        assert_eq!(blocked.state, HubState::Degraded);
        assert_eq!(blocked.needs_attention, 1);

        let locked = summarize(&[view(Status::NeedsUnlock)], StoreStatus::Locked, None);
        assert_eq!(locked.state, HubState::Locked);

        let issue = ErrorRecord {
            message: "line 3: expected a value".into(),
            at: chrono::Utc::now(),
        };
        let broken = summarize(&[], StoreStatus::Unlocked, Some(&issue));
        assert_eq!(broken.state, HubState::Degraded);
        assert_eq!(
            broken.config_issue.as_deref(),
            Some("line 3: expected a value")
        );

        let no_keychain = summarize(&[], StoreStatus::Unavailable, None);
        assert_eq!(no_keychain.state, HubState::Degraded);
    }
}
