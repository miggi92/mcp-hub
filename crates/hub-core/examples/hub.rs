//! The development hub: every server in `config.json`, served to
//! `mcp-hub-bridge` over IPC. Headless and not shipped: the hub moves into the
//! Tauri app with the UI in M4 (`.agents/ROADMAP.md` M2).
//!
//! ```text
//! cargo run -p hub-core --example hub
//! ```
//!
//! `config.json` is read from the app's config directory, or from
//! `MCP_HUB_CONFIG_DIR` if set (DATA-MODEL.md §1). Edit it by hand for now:
//! stdio servers with literal env values; secret references and remote servers
//! are refused with a message until their milestones. Edits are picked up
//! while the hub runs (ADR-0032): servers start, stop and restart to match,
//! and connected clients see their tool lists change. Stop with Ctrl-C: calls
//! in flight get their drain grace, then every server is shut down.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use hub_core::config::SecretBackend;
use hub_core::config::{ConfigPaths, ConfigStore, ConfigWatcher, watch::POLL_INTERVAL};
use hub_core::hub::{Published, serve_ipc};
use hub_core::proxy::{HubProxy, ProxyOptions};
use hub_core::registry::{ErrorRecord, Registry};
use hub_core::secrets::{KeychainStore, SecretStore, StoreStatus};
use hub_core::state::StateStore;
use hub_core::supervisor::{Supervisor, SupervisorOptions};
use hub_ipc::{Endpoint, Listener, Token, app_local_dir, runtime_dir};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,rmcp=warn,downstream.stderr=debug".into()),
        )
        .init();

    let paths = ConfigPaths::for_current_user().context("no config directory")?;
    // Before loading, so an edit in between is noticed (ConfigWatcher::new).
    let watcher = ConfigWatcher::new(paths.clone(), POLL_INTERVAL);
    let store = ConfigStore::open(paths);
    // A file that does not load leaves the hub running with no servers and
    // the file untouched (DATA-MODEL.md §2).
    if let Some(error) = store.load_error() {
        tracing::error!(file = %store.paths().file.display(), "{error}");
    }
    let (servers, settings) = match store.config() {
        Some(config) => (config.servers.clone(), config.settings.clone()),
        None => (Vec::new(), Default::default()),
    };
    let default_call_timeout = Duration::from_millis(settings.default_call_timeout_ms);

    // The bind is the single-instance lock (ADR-0026): a second hub stops
    // here, before it has started a single server. Publish only after it.
    let endpoint = Endpoint::for_current_user()?;
    let listener = Listener::bind(&endpoint)?;
    let token = Token::generate().context("no randomness for the bridge token")?;
    let published = Published::publish(&runtime_dir()?, &endpoint, &token)?;

    let registry = Registry::new(servers);
    registry.calls().configure(settings.call_log.clone());
    let capture_level = settings.call_log.default_capture_level;
    // Until the call log has its screen (M4): one line per finished call,
    // never its content (ADR-0036).
    let mut finished = registry.calls().subscribe();
    tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match finished.recv().await {
                Ok(call) => eprintln!("  call  [{}] {}", call.alias, call.line()),
                Err(RecvError::Lagged(missed)) => eprintln!("  call  ({missed} calls not shown)"),
                Err(RecvError::Closed) => break,
            }
        }
    });
    if let Some(error) = store.load_error() {
        registry.set_config_issue(Some(ErrorRecord {
            message: error.to_string(),
            at: chrono::Utc::now(),
        }));
    }
    // Login blocks survive a restart (ADR-0017, ADR-0034): read before any
    // server starts.
    let state = Arc::new(StateStore::open(&store.paths().state));
    // The OS keychain (ADR-0039). The file vault arrives with M3.3; until
    // then the keychain serves either setting.
    if settings.secret_backend == SecretBackend::FileVault {
        tracing::warn!(
            "secretBackend is \"fileVault\", which this build cannot open yet; using the keychain"
        );
    }
    let config_dir = store
        .paths()
        .file
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let secrets = Arc::new(KeychainStore::for_hub(&config_dir));
    if secrets.status() == StoreStatus::Unavailable {
        tracing::warn!(store = ?secrets, "the keychain cannot be reached: servers that need a secret will fail");
    }
    let supervisor = Supervisor::new(
        registry.clone(),
        SupervisorOptions {
            work_root: Some(app_local_dir()?),
            probe_timeout: Duration::from_millis(settings.reachability.probe_timeout_ms),
            reprobe_interval: Duration::from_secs(u64::from(
                settings.reachability.reprobe_interval_seconds,
            )),
            state,
            secrets,
        },
    );
    supervisor.start_eager();
    let follower = tokio::spawn({
        let supervisor = supervisor.clone();
        async move { supervisor.follow_config(watcher, settings).await }
    });
    let proxy = HubProxy::new(
        supervisor.clone(),
        ProxyOptions {
            default_call_timeout,
        },
    );

    eprintln!();
    eprintln!(
        "  mcp-hub (development) with {} server(s) from {}",
        registry.snapshot().len(),
        store.paths().file.display()
    );
    for view in registry.snapshot() {
        eprintln!(
            "    {:<20} {:?}, {}",
            view.config.alias,
            view.config.start_policy,
            if view.config.enabled {
                "enabled"
            } else {
                "disabled"
            }
        );
    }
    eprintln!("  endpoint    {endpoint}");
    eprintln!("  descriptor  {}", published.path().display());
    eprintln!("  attach      point your MCP client at the mcp-hub-bridge binary (no arguments)");
    eprintln!("  change      edit config.json; it is applied while the hub runs");
    eprintln!("  state       {}", store.paths().state.display());
    eprintln!(
        "  calls       one line per call below; capture level {:?} unless a server sets its own",
        capture_level
    );
    eprintln!("  stop        Ctrl-C");
    eprintln!();

    serve_ipc(
        listener,
        token,
        proxy,
        async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutting down");
        },
        // Bridges stay connected while calls drain, so their answers arrive.
        async {
            follower.abort();
            supervisor.shutdown().await;
        },
    )
    .await;
    drop(published);
    Ok(())
}
