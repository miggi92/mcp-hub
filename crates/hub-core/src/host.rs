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

use crate::catalog::save_as::{Proposal, SaveAs};
use crate::catalog::sources::{allowed_url, source_id_for};

use crate::accounts::{self, AccountChange, NewAccount};
use crate::catalog::update::Change;
use crate::catalog::{
    self, Catalog, Entry, LocalTemplates, OFFICIAL, Rendered, SourceStatus, Sources, Template,
    next_free_alias,
};
use crate::config::watch::POLL_INTERVAL;
use crate::config::{
    CaptureLevel, CatalogSource, ConfigFile, ConfigPaths, ConfigStore, ConfigWatcher, Issue,
    SecretBackend, ServerConfig, Settings, validate,
};
use crate::hub::{Published, serve_ipc};
use crate::hub_tools::CatalogView;
use crate::ids::{AccountId, ServerId};
use crate::oauth::{SignInRequest, SignIns};
use crate::proxy::{HubProxy, ProxyOptions};
use crate::registry::{ErrorRecord, Registry, ServerView, Status};
use crate::saved_calls::SavedCalls;
use crate::secrets::Secret;
use crate::secrets::{KeychainStore, SecretStore, StoreStatus};
use crate::secrets_admin::{self, AdminError};
use crate::server_admin::{self, Checked, Draft, Shown};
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
    /// Fetch the catalog sources in the background (ADR-0049). Off in tests,
    /// which never reach the network.
    pub fetch_catalog: bool,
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
            fetch_catalog: true,
        })
    }
}

/// Why a sign-in did not start.
#[derive(Debug, thiserror::Error)]
pub enum SignInError {
    #[error("there is no such server")]
    UnknownServer,
    /// The server does not sign in with OAuth, or its entry lacks what that
    /// needs.
    #[error("{0}")]
    NotOAuth(String),
    /// The secret store cannot take the tokens now.
    #[error("the secret store is locked or cannot be reached; unlock it first")]
    StoreClosed,
    /// Discovery or registration failed: the authorization server's answer,
    /// in the hub's words.
    #[error("{0}")]
    Failed(String),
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

pub use crate::server_admin::EditError;

/// What installing a catalog entry would write (ADR-0047).
#[derive(Debug)]
pub struct EntryPreview {
    /// `None` when the values do not render at all.
    pub rendered: Option<Rendered>,
    /// Every problem, by parameter key where there is one.
    pub issues: Vec<crate::config::Issue>,
    /// When the alias is taken: the next free one.
    pub free_alias: Option<String>,
}

/// What taking a newer template version would change (ADR-0049).
#[derive(Debug)]
pub struct UpdatePreview {
    /// `None` when the values do not render at all.
    pub rendered: Option<Rendered>,
    pub issues: Vec<Issue>,
    /// When the alias is taken by another server: the next free one.
    pub free_alias: Option<String>,
    /// Field by field, the server as it is against as it would be.
    pub changes: Vec<Change>,
    /// Secret parameters that keep their stored value when left empty.
    pub kept: std::collections::BTreeSet<String>,
}

/// The add form's draft for `rendered`, keeping what the template does not
/// decide: names, whether it is on, and how it starts.
fn update_draft(server: &ServerConfig, rendered: &Rendered, entry: &Entry) -> Draft {
    let mut draft = catalog::install::draft(rendered);
    catalog::install::keep_links(&mut draft, entry, server);
    draft.display_name = server.display_name.clone();
    draft.description = server.description.clone();
    draft.enabled = server.enabled;
    draft.start_policy = server.start_policy;
    draft
}

/// An account as the settings show it.
#[derive(Debug, Clone)]
pub struct AccountView {
    pub account: crate::config::Account,
    pub used_by: Vec<String>,
    pub password_set: bool,
}

/// Why the secrets did not move to another backend.
#[derive(Debug, thiserror::Error)]
pub enum MigrateError {
    #[error("the file vault needs its master password")]
    NeedsPassword,
    #[error(transparent)]
    Admin(#[from] AdminError),
}

/// What [`Host::migrate_secrets`] leaves for the caller.
#[derive(Debug)]
pub struct Migrated {
    pub moved: usize,
    pub backend: SecretBackend,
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
    /// What the parts that read settings only at start were given.
    started_with: Settings,
    config_file: PathBuf,
    descriptor: PathBuf,
    /// The path every client call takes; manual calls take it too.
    proxy: HubProxy,
    saved_calls: Arc<SavedCalls>,
    /// The catalog sources and their caches (ADR-0049).
    catalog: Arc<Sources>,
    /// Sign-ins with OAuth under way, one per server at most (ADR-0055).
    sign_ins: Arc<SignIns>,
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
            fetch_catalog,
        } = options;
        // Before loading, so an edit in between is noticed.
        let watcher = ConfigWatcher::new(paths.clone(), POLL_INTERVAL);
        let store = ConfigStore::open(paths);
        if let Some(error) = store.load_error() {
            tracing::error!(file = %store.paths().file.display(), "{error}");
        }
        let (servers, settings, catalog_sources) = match store.config() {
            Some(config) => (
                config.servers.clone(),
                config.settings.clone(),
                config.catalog_sources.clone(),
            ),
            None => (
                Vec::new(),
                Default::default(),
                ConfigFile::default().catalog_sources,
            ),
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
        // Calls written to disk come back before anything new is recorded
        // (ADR-0046).
        if let Some(root) = &work_root
            && let Err(e) = registry.calls().open_files(&root.join("call-log"))
        {
            tracing::warn!(error = %e, "the call log cannot write to disk; it stays in memory");
        }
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
        let catalog = Arc::new(
            Sources::open(
                config_dir.join("catalog-cache"),
                catalog::OFFICIAL_KEY,
                &catalog_sources,
            )
            .with_local(LocalTemplates::in_dir(config_dir.join("templates"))),
        );
        let refresher = (fetch_catalog && settings.catalog_refresh_interval_hours > 0).then(|| {
            let catalog = catalog.clone();
            let interval =
                Duration::from_secs(u64::from(settings.catalog_refresh_interval_hours) * 3600);
            tokio::spawn(async move {
                loop {
                    // Each source is asked once its copy is older than the
                    // interval; looking hourly keeps that close.
                    catalog.refresh(false, interval).await;
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
            })
        });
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
                catalog: Some(CatalogView::new({
                    let catalog = catalog.clone();
                    move || catalog.catalog()
                })),
            },
        );
        let for_clients = proxy.clone();
        let follower = tokio::spawn({
            let supervisor = supervisor.clone();
            let settings = settings.clone();
            async move { supervisor.follow_config(watcher, settings).await }
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let sign_ins = Arc::new(SignIns::default());
        let served = tokio::spawn({
            let supervisor = supervisor.clone();
            let sign_ins = sign_ins.clone();
            async move {
                serve_ipc(
                    listener,
                    token,
                    move || for_clients.for_new_session(),
                    async {
                        // Asked to stop, or the host was dropped.
                        let _ = stopped.await;
                        tracing::info!("shutting down");
                    },
                    // Bridges stay connected while calls drain, so their
                    // answers arrive.
                    async {
                        sign_ins.cancel_all();
                        follower.abort();
                        if let Some(refresher) = refresher {
                            refresher.abort();
                        }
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
            saved_calls: Arc::new(SavedCalls::in_dir(
                store.paths().file.parent().unwrap_or(Path::new(".")),
            )),
            paths: store.paths().clone(),
            started_with: settings,
            config_file: store.paths().file.clone(),
            descriptor,
            proxy,
            catalog,
            sign_ins,
            stop: Some(stop),
            served: Some(served),
        })
    }

    /// Start signing in a server that signs in with OAuth (ADR-0055). Returns
    /// the authorization address for the person's browser; the outcome
    /// arrives on its own: once the browser has answered, the server starts
    /// again with its tokens, or its error says why not. A sign-in under way
    /// for the same server is cancelled first.
    pub async fn begin_sign_in(&self, id: &ServerId) -> Result<String, SignInError> {
        let view = self.registry.get(id).ok_or(SignInError::UnknownServer)?;
        let request = SignInRequest::for_server(&view.config).map_err(SignInError::NotOAuth)?;
        if self.secrets.status() != StoreStatus::Unlocked {
            return Err(SignInError::StoreClosed);
        }
        let started = self
            .sign_ins
            .begin(id, &request, self.secrets.clone())
            .await
            .map_err(SignInError::Failed)?;
        self.registry.update_state(id, |s| s.signing_in = true);
        let (registry, supervisor, id) =
            (self.registry.clone(), self.supervisor.clone(), id.clone());
        tokio::spawn(async move {
            let outcome = started.done.await;
            registry.update_state(&id, |s| s.signing_in = false);
            match outcome {
                Ok(Ok(())) => {
                    tracing::info!(id = %id, "signed in; starting the server with its tokens");
                    supervisor.signed_in(&id).await;
                }
                Ok(Err(message)) => {
                    tracing::warn!(id = %id, error = %message, "the sign-in did not complete");
                    registry.update_state(&id, |s| {
                        s.last_error = Some(ErrorRecord {
                            message: format!("Signing in did not complete: {message}"),
                            at: chrono::Utc::now(),
                        });
                    });
                }
                // Cancelled, or replaced by a newer sign-in.
                Err(_) => {}
            }
        });
        Ok(started.auth_url)
    }

    /// Stop a sign-in under way. Whether there was one.
    pub fn cancel_sign_in(&self, id: &ServerId) -> bool {
        let cancelled = self.sign_ins.cancel(id);
        if cancelled {
            self.registry.update_state(id, |s| s.signing_in = false);
        }
        cancelled
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    /// The hub's MCP surface, for calls made by hand (ADR-0015). A clone: a
    /// long call need not hold on to the host.
    pub fn proxy(&self) -> HubProxy {
        self.proxy.clone()
    }

    /// The saved calls of every server (DATA-MODEL.md §10).
    pub fn saved_calls(&self) -> &Arc<SavedCalls> {
        &self.saved_calls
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
    /// `config.json` as it is on disk, with the store to save it through.
    fn loaded(&self) -> Result<(ConfigStore, ConfigFile), EditError> {
        let store = ConfigStore::open(self.paths.clone());
        match (store.config(), store.load_error()) {
            (Some(file), _) => {
                let file = file.clone();
                Ok((store, file))
            }
            (None, error) => Err(EditError::NotLoaded(
                error.map(|e| e.to_string()).unwrap_or_default(),
            )),
        }
    }

    /// Save `file` and apply it at once, without waiting for the watcher.
    async fn save(&self, mut store: ConfigStore, file: ConfigFile) -> Result<(), EditError> {
        let servers = file.servers.clone();
        store.save(file)?;
        self.supervisor.apply(servers).await;
        Ok(())
    }

    /// Turn a server on or off: written to `config.json` like any edit
    /// (ADR-0032) and applied at once.
    pub async fn set_enabled(&self, id: &ServerId, enabled: bool) -> Result<(), EditError> {
        let (store, mut file) = self.loaded()?;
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
        self.save(store, file).await
    }

    /// Set the capture level of one server's calls, or `None` for the
    /// default. Written to `config.json` and applied with the next call; the
    /// server keeps running (ADR-0014).
    pub async fn set_capture_level(
        &self,
        id: &ServerId,
        level: Option<CaptureLevel>,
    ) -> Result<(), EditError> {
        let (store, mut file) = self.loaded()?;
        let server = file
            .servers
            .iter_mut()
            .find(|s| &s.id == id)
            .ok_or(EditError::UnknownServer)?;
        if server.call_log.capture_level == level {
            return Ok(());
        }
        server.call_log.capture_level = level;
        server.updated_at = chrono::Utc::now();
        self.save(store, file).await
    }

    /// Write a server's calls to disk, or stop (ADR-0046). Written to
    /// `config.json` and applied with the next call; the server keeps running.
    pub async fn set_persistence(&self, id: &ServerId, enabled: bool) -> Result<(), EditError> {
        let (store, mut file) = self.loaded()?;
        let server = file
            .servers
            .iter_mut()
            .find(|s| &s.id == id)
            .ok_or(EditError::UnknownServer)?;
        if server.call_log.persist_to_disk == enabled {
            return Ok(());
        }
        server.call_log.persist_to_disk = enabled;
        server.updated_at = chrono::Utc::now();
        self.save(store, file).await
    }

    /// What installing `entry` with `values` would write, or every problem
    /// with them; nothing is written (ADR-0047). A taken alias is a problem
    /// that names the next free one.
    pub fn preview_entry(
        &self,
        entry: &Entry,
        values: &serde_json::Map<String, serde_json::Value>,
        account: Option<&catalog::AccountUse>,
    ) -> Result<EntryPreview, EditError> {
        let (_, file) = self.loaded()?;
        let rendered = match catalog::install::render_for(
            entry,
            values,
            account.map(|a| (a, file.accounts.as_slice())),
        ) {
            Ok(rendered) => rendered,
            Err(issues) => {
                return Ok(EntryPreview {
                    rendered: None,
                    issues,
                    free_alias: None,
                });
            }
        };
        let taken = |alias: &str| file.servers.iter().any(|s| s.alias == alias);
        let free = next_free_alias(&rendered.alias, taken);
        let mut issues = Vec::new();
        if free != rendered.alias {
            issues.push(catalog::install::alias_taken(entry, &rendered.alias, &free));
        }
        let mut draft = catalog::install::draft(&rendered);
        if let Some(catalog::AccountUse::Existing(id)) = account {
            catalog::install::link(&mut draft, entry, id);
        }
        let checked =
            server_admin::check_with(&file, self.secrets.as_ref(), None, draft, |server| {
                catalog::install::finish(server, &rendered, entry)
            })?;
        issues.extend(checked.issues.into_iter().filter(|i| {
            // The alias is said once, with its suggestion.
            !(free != rendered.alias && i.path == "alias")
        }));
        Ok(EntryPreview {
            free_alias: (free != rendered.alias).then_some(free),
            rendered: Some(rendered),
            issues,
        })
    }

    /// Install `entry` with `values`: rendered again, checked as the add form
    /// is, its secrets into the store, the server into `config.json` with its
    /// origin (ADR-0047). It starts as its start policy says.
    pub async fn instantiate(
        &self,
        entry: &Entry,
        values: &serde_json::Map<String, serde_json::Value>,
        account: Option<&catalog::AccountUse>,
    ) -> Result<ServerId, EditError> {
        let (store, mut file) = self.loaded()?;
        let rendered = catalog::install::render_for(
            entry,
            values,
            account.map(|a| (a, file.accounts.as_slice())),
        )
        .map_err(EditError::Invalid)?;
        if file.servers.iter().any(|s| s.alias == rendered.alias) {
            let free = next_free_alias(&rendered.alias, |a| {
                file.servers.iter().any(|s| s.alias == a)
            });
            return Err(EditError::Invalid(vec![catalog::install::alias_taken(
                entry,
                &rendered.alias,
                &free,
            )]));
        }
        let mut draft = catalog::install::draft(&rendered);
        // A new account is made from the user and password just given, and
        // the server linked to it like to an existing one (ADR-0061).
        let mut created = None;
        let linked = match account {
            None => None,
            Some(catalog::AccountUse::Existing(id)) => Some(id.clone()),
            Some(catalog::AccountUse::New { name }) => {
                let new = catalog::install::new_account(entry, &rendered, name)
                    .map_err(EditError::Invalid)?;
                let id = accounts::create(&mut file, self.secrets.as_ref(), new)?;
                created = Some(id.clone());
                Some(id)
            }
        };
        if let Some(id) = &linked {
            catalog::install::link(&mut draft, entry, id);
        }
        let added =
            match server_admin::add_with(&mut file, self.secrets.as_ref(), draft, |server| {
                catalog::install::finish(server, &rendered, entry)
            }) {
                Ok(added) => added,
                Err(e) => {
                    if let Some(id) = created {
                        server_admin::forget(
                            self.secrets.as_ref(),
                            &[crate::config::Account::password_ref_of(&id)],
                        );
                    }
                    return Err(e);
                }
            };
        self.save(store, file).await?;
        tracing::info!(
            template = %entry.template.id,
            version = %entry.template.version,
            source = %entry.source_id,
            alias = %rendered.alias,
            "a server was installed from the catalog"
        );
        Ok(added.id)
    }

    /// Follow `config.json`'s catalog sources, as an edit by hand may have
    /// changed them.
    fn sync_sources(&self) {
        if let Ok((_, file)) = self.loaded() {
            self.catalog.configure(&file.catalog_sources);
        }
    }

    /// The catalog of every enabled source.
    pub fn catalog(&self) -> Arc<Catalog> {
        self.sync_sources();
        self.catalog.catalog()
    }

    /// Each source with where its entries come from and its last problem.
    pub fn catalog_sources(&self) -> Vec<SourceStatus> {
        self.sync_sources();
        self.catalog.statuses()
    }

    /// Counts up whenever the catalog changes.
    pub fn catalog_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.catalog.changes()
    }

    /// Fetch every source now.
    pub async fn refresh_catalog(&self) {
        self.sync_sources();
        let hours = self
            .loaded()
            .map_or(24, |(_, f)| f.settings.catalog_refresh_interval_hours);
        self.catalog
            .refresh(true, Duration::from_secs(u64::from(hours) * 3600))
            .await;
    }

    /// Add a catalog source at `url`, untrusted (ADR-0023): its id.
    pub async fn add_catalog_source(&self, url: &str) -> Result<String, EditError> {
        let invalid = |message: String| {
            EditError::Invalid(vec![Issue {
                path: "url".into(),
                message,
            }])
        };
        let parsed =
            url::Url::parse(url.trim()).map_err(|e| invalid(format!("is not a URL: {e}")))?;
        allowed_url(&parsed).map_err(invalid)?;
        let (store, mut file) = self.loaded()?;
        if file
            .catalog_sources
            .iter()
            .any(|s| s.url == parsed.as_str())
        {
            return Err(invalid("this source is already in the list".into()));
        }
        let id = source_id_for(&parsed, |id| {
            file.catalog_sources.iter().any(|s| s.id == id)
        });
        file.catalog_sources.push(CatalogSource {
            id: id.clone(),
            url: parsed.to_string(),
            trusted: false,
            enabled: true,
            extra: Default::default(),
        });
        let sources = file.catalog_sources.clone();
        self.save(store, file).await?;
        self.catalog.configure(&sources);
        tracing::info!(source = %id, "a catalog source was added");
        Ok(id)
    }

    /// Remove a catalog source and its cached copy. The official one stays.
    pub async fn remove_catalog_source(&self, id: &str) -> Result<(), EditError> {
        if id == OFFICIAL {
            return Err(EditError::Invalid(vec![Issue {
                path: "id".into(),
                message: "the official source cannot be removed".into(),
            }]));
        }
        let (store, mut file) = self.loaded()?;
        let before = file.catalog_sources.len();
        file.catalog_sources.retain(|s| s.id != id);
        if file.catalog_sources.len() == before {
            return Err(EditError::Invalid(vec![Issue {
                path: "id".into(),
                message: "there is no such catalog source".into(),
            }]));
        }
        let sources = file.catalog_sources.clone();
        self.save(store, file).await?;
        self.catalog.configure(&sources);
        self.catalog.forget(id);
        tracing::info!(source = %id, "a catalog source was removed");
        Ok(())
    }

    /// What taking `entry` for the server `id` would change, with `values`
    /// (ADR-0049). A secret left empty keeps its stored value where the
    /// server holds one; nothing is written.
    pub fn preview_update(
        &self,
        id: &ServerId,
        entry: &Entry,
        values: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<UpdatePreview, EditError> {
        let (_, file) = self.loaded()?;
        let server = file.server(id).ok_or(EditError::UnknownServer)?;
        let kept = catalog::update::kept_secrets(&entry.template, server);
        let rendered = match catalog::render_keeping(&entry.template, values, &kept) {
            Ok(rendered) => rendered,
            Err(issues) => {
                return Ok(UpdatePreview {
                    rendered: None,
                    issues,
                    free_alias: None,
                    changes: Vec::new(),
                    kept,
                });
            }
        };
        let taken = |alias: &str| file.servers.iter().any(|s| s.alias == alias && &s.id != id);
        let free = next_free_alias(&rendered.alias, taken);
        let mut issues = Vec::new();
        if free != rendered.alias {
            issues.push(catalog::install::alias_taken(entry, &rendered.alias, &free));
        }
        let (checked, after) = server_admin::checked_server(
            &file,
            self.secrets.as_ref(),
            Some(id),
            update_draft(server, &rendered, entry),
            |s| catalog::install::finish(s, &rendered, entry),
        )?;
        issues.extend(
            checked
                .issues
                .into_iter()
                .filter(|i| !(free != rendered.alias && i.path == "alias")),
        );
        Ok(UpdatePreview {
            changes: catalog::update::changes(server, &after),
            free_alias: (free != rendered.alias).then_some(free),
            rendered: Some(rendered),
            issues,
            kept,
        })
    }

    /// Take `entry` for the server `id`: rendered again with `values`, the
    /// stored secrets it keeps left alone, checked as an edit is. The server
    /// keeps its id, names, switch and start policy (ADR-0049).
    pub async fn update_from_entry(
        &self,
        id: &ServerId,
        entry: &Entry,
        values: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), EditError> {
        let (store, mut file) = self.loaded()?;
        let server = file.server(id).ok_or(EditError::UnknownServer)?.clone();
        let kept = catalog::update::kept_secrets(&entry.template, &server);
        let rendered =
            catalog::render_keeping(&entry.template, values, &kept).map_err(EditError::Invalid)?;
        if file
            .servers
            .iter()
            .any(|s| s.alias == rendered.alias && &s.id != id)
        {
            let free = next_free_alias(&rendered.alias, |a| {
                file.servers.iter().any(|s| s.alias == a && &s.id != id)
            });
            return Err(EditError::Invalid(vec![catalog::install::alias_taken(
                entry,
                &rendered.alias,
                &free,
            )]));
        }
        let edited = server_admin::update_with(
            &mut file,
            self.secrets.as_ref(),
            id,
            update_draft(&server, &rendered, entry),
            |s| catalog::install::finish(s, &rendered, entry),
        )?;
        self.save(store, file).await?;
        server_admin::forget(self.secrets.as_ref(), &edited.unneeded);
        tracing::info!(
            template = %entry.template.id,
            from = server.origin.as_ref().map_or("", |o| o.template_version.as_str()),
            to = %entry.template.version,
            alias = %rendered.alias,
            "a server took a newer template version"
        );
        Ok(())
    }

    /// Set `version` of the server's template aside: it is not offered again,
    /// a later one is (ADR-0049).
    pub async fn ignore_template_update(
        &self,
        id: &ServerId,
        version: &str,
    ) -> Result<(), EditError> {
        let (store, mut file) = self.loaded()?;
        let server = file
            .servers
            .iter_mut()
            .find(|s| &s.id == id)
            .ok_or(EditError::UnknownServer)?;
        let origin = server
            .origin
            .as_mut()
            .ok_or(EditError::Invalid(vec![Issue {
                path: "origin".into(),
                message: "this server was not installed from the catalog".into(),
            }]))?;
        origin.ignored_version = Some(version.to_owned());
        server.updated_at = chrono::Utc::now();
        self.save(store, file).await
    }

    fn local(&self) -> Result<&LocalTemplates, EditError> {
        self.catalog.local().ok_or_else(|| {
            EditError::Invalid(vec![Issue {
                path: String::new(),
                message: "this hub keeps no local templates".into(),
            }])
        })
    }

    /// The local templates that read, and the files that do not.
    pub fn local_templates(&self) -> Result<(Vec<Entry>, Vec<catalog::Skipped>), EditError> {
        Ok(self.local()?.entries())
    }

    /// Keep the template in `text` among the local ones (ADR-0050). One of
    /// the same id is replaced only by a newer version.
    pub fn import_template(&self, text: &str) -> Result<Template, EditError> {
        let template = self.local()?.import(text).map_err(EditError::Invalid)?;
        self.catalog.reload();
        tracing::info!(template = %template.id, version = %template.version, "a local template was imported");
        Ok(template)
    }

    /// Delete a local template. Servers built from it stay as they are.
    pub fn delete_template(&self, id: &str) -> Result<(), EditError> {
        self.local()?
            .delete(id)
            .map_err(|i| EditError::Invalid(vec![i]))?;
        self.catalog.reload();
        tracing::info!(template = %id, "a local template was deleted");
        Ok(())
    }

    /// A local template's file as kept: what an export writes. It holds no
    /// secret value; an import refuses one that could.
    pub fn template_text(&self, id: &str) -> Result<String, EditError> {
        self.local()?.text(id).ok_or_else(|| {
            EditError::Invalid(vec![Issue {
                path: "id".into(),
                message: "there is no such template".into(),
            }])
        })
    }

    /// What saving the server `id` as a template would propose.
    pub fn template_proposal(&self, id: &ServerId) -> Result<Proposal, EditError> {
        let view = self.registry.get(id).ok_or(EditError::UnknownServer)?;
        Ok(catalog::save_as::propose(&view.config))
    }

    /// Save the server `id` as a local template, as `choice` says. The
    /// server itself does not change (ADR-0050).
    pub fn save_as_template(&self, id: &ServerId, choice: &SaveAs) -> Result<Template, EditError> {
        let view = self.registry.get(id).ok_or(EditError::UnknownServer)?;
        let text = catalog::save_as::build(&view.config, choice).map_err(EditError::Invalid)?;
        self.import_template(&text)
    }

    /// What is wrong with `draft`, for the form as the person types. `id` is
    /// the server being edited, `None` for a new one.
    pub fn check_server(&self, id: Option<&ServerId>, draft: Draft) -> Result<Checked, EditError> {
        let (_, file) = self.loaded()?;
        server_admin::check(&file, self.secrets.as_ref(), id, draft)
    }

    /// Add a server. It starts as its start policy says; its handshake shows
    /// on its detail page like any start (ARCHITECTURE.md §3.4).
    pub async fn add_server(&self, draft: Draft) -> Result<ServerId, EditError> {
        let (store, mut file) = self.loaded()?;
        let added = server_admin::add(&mut file, self.secrets.as_ref(), draft)?;
        self.save(store, file).await?;
        Ok(added.id)
    }

    /// Change a server to match `draft`; what the form does not cover stays.
    pub async fn update_server(&self, id: &ServerId, draft: Draft) -> Result<(), EditError> {
        let (store, mut file) = self.loaded()?;
        let edited = server_admin::update(&mut file, self.secrets.as_ref(), id, draft)?;
        self.save(store, file).await?;
        server_admin::forget(self.secrets.as_ref(), &edited.unneeded);
        Ok(())
    }

    /// Remove a server, and with `with_secrets` the values the store holds
    /// for it.
    pub async fn remove_server(&self, id: &ServerId, with_secrets: bool) -> Result<(), EditError> {
        let (store, mut file) = self.loaded()?;
        let removed = server_admin::remove(&mut file, self.secrets.as_ref(), id, with_secrets)?;
        self.save(store, file).await?;
        server_admin::forget(self.secrets.as_ref(), &removed.unneeded);
        if let Err(e) = self.saved_calls.forget(id) {
            tracing::warn!(error = %e, "the removed server's saved calls stay on disk");
        }
        Ok(())
    }

    /// The server's env variables or headers as the edit form shows them.
    pub fn shown_values(&self, id: &ServerId) -> Result<Vec<Shown>, EditError> {
        let view = self.registry.get(id).ok_or(EditError::UnknownServer)?;
        Ok(server_admin::shown_values(
            &view.config,
            self.secrets.as_ref(),
        ))
    }

    /// The accounts, each with the aliases of the servers that use it and
    /// whether the store holds its password (ADR-0061).
    pub fn accounts(&self) -> Result<Vec<AccountView>, EditError> {
        let (_, file) = self.loaded()?;
        let held = self.secrets.list().unwrap_or_default();
        Ok(file
            .accounts
            .iter()
            .map(|account| AccountView {
                used_by: accounts::users(&file, &account.id)
                    .iter()
                    .map(|s| s.alias.clone())
                    .collect(),
                password_set: held.contains(&account.password_ref()),
                account: account.clone(),
            })
            .collect())
    }

    /// Add an account; its password goes into the secret store.
    pub async fn create_account(&self, new: NewAccount) -> Result<AccountId, EditError> {
        let (store, mut file) = self.loaded()?;
        let id = accounts::create(&mut file, self.secrets.as_ref(), new)?;
        if let Err(e) = self.save(store, file).await {
            server_admin::forget(
                self.secrets.as_ref(),
                &[crate::config::Account::password_ref_of(&id)],
            );
            return Err(e);
        }
        Ok(id)
    }

    /// Change an account. Every server that uses it changes with it: a new
    /// user or password restarts them and lifts their login blocks.
    pub async fn update_account(
        &self,
        id: &AccountId,
        change: AccountChange,
    ) -> Result<usize, EditError> {
        let (store, mut file) = self.loaded()?;
        let changed = accounts::update(&mut file, self.secrets.as_ref(), id, change)?;
        self.save(store, file).await?;
        if !changed.is_empty() {
            tracing::info!(account = %id, servers = changed.len(), "an account changed, and the servers that use it with it");
        }
        Ok(changed.len())
    }

    /// Remove an account no server uses, and its password.
    pub async fn delete_account(&self, id: &AccountId) -> Result<(), EditError> {
        let (store, mut file) = self.loaded()?;
        let password = accounts::delete(&mut file, id)?;
        self.save(store, file).await?;
        server_admin::forget(self.secrets.as_ref(), &[password]);
        Ok(())
    }

    /// The settings in `config.json`, and whether some of them differ from
    /// what the hub started with and wait for a restart of the hub.
    pub fn settings(&self) -> Result<(Settings, bool), EditError> {
        let (_, file) = self.loaded()?;
        let waiting = self.waits_for_restart(&file.settings);
        Ok((file.settings, waiting))
    }

    fn waits_for_restart(&self, settings: &Settings) -> bool {
        let started = &self.started_with;
        settings.secret_backend != started.secret_backend
            || settings.reachability != started.reachability
            || settings.default_call_timeout_ms != started.default_call_timeout_ms
    }

    /// Change the settings. The call log follows at once (ADR-0014); the
    /// rest when the hub starts next, which the answer says.
    pub async fn update_settings(
        &self,
        change: impl FnOnce(&mut Settings),
    ) -> Result<bool, EditError> {
        let (store, mut file) = self.loaded()?;
        let call_log = file.settings.call_log.clone();
        change(&mut file.settings);
        let issues: Vec<_> = validate(&file)
            .into_iter()
            .filter(|i| i.path.starts_with("settings."))
            .collect();
        if !issues.is_empty() {
            return Err(EditError::Invalid(issues));
        }
        if file.settings.call_log != call_log {
            self.registry
                .calls()
                .configure(file.settings.call_log.clone());
        }
        let waiting = self.waits_for_restart(&file.settings);
        self.save(store, file).await?;
        Ok(waiting)
    }

    /// Move every secret to `target` and make it the backend in
    /// `config.json` (ADR-0039). The file vault needs its master password, or
    /// one to be created with. The hub keeps the store it started with: the
    /// caller restarts it.
    pub fn migrate_secrets(
        &self,
        target: SecretBackend,
        password: Option<&Secret>,
    ) -> Result<Migrated, MigrateError> {
        let mut config = ConfigStore::open(self.paths.clone());
        let to: Arc<dyn SecretStore> = match target {
            SecretBackend::Keychain => Arc::new(KeychainStore::for_hub(self.config_dir())),
            SecretBackend::FileVault => {
                let password = password
                    .filter(|p| !p.expose().is_empty())
                    .ok_or(MigrateError::NeedsPassword)?;
                let vault = FileVaultStore::for_hub(self.config_dir());
                if vault.exists() {
                    vault.unlock(password).map_err(AdminError::from)?;
                } else {
                    vault.create(password).map_err(AdminError::from)?;
                }
                Arc::new(vault)
            }
        };
        let moved =
            secrets_admin::migrate(&mut config, self.secrets.as_ref(), to.as_ref(), target)?;
        Ok(Migrated {
            moved: moved.len(),
            backend: target,
        })
    }

    fn config_dir(&self) -> &Path {
        self.paths.file.parent().unwrap_or(Path::new(""))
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
