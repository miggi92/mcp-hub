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
//! are refused with a message until their milestones. Stop with Ctrl-C: calls
//! in flight get their drain grace, then every server is shut down.

use anyhow::Context;
use hub_core::config::{ConfigPaths, ConfigStore};
use hub_core::hub::{Published, serve_ipc};
use hub_core::proxy::{HubProxy, ProxyOptions};
use hub_core::registry::Registry;
use hub_core::supervisor::{Supervisor, SupervisorOptions};
use hub_ipc::{Endpoint, Listener, Token, app_local_dir, runtime_dir};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,downstream.stderr=debug".into()),
        )
        .init();

    let paths = ConfigPaths::for_current_user().context("no config directory")?;
    let store = ConfigStore::open(paths);
    // A file that does not load leaves the hub running with no servers and
    // the file untouched (DATA-MODEL.md §2).
    if let Some(error) = store.load_error() {
        tracing::error!(file = %store.paths().file.display(), "{error}");
    }
    let (servers, default_call_timeout) = match store.config() {
        Some(config) => (
            config.servers.clone(),
            std::time::Duration::from_millis(config.settings.default_call_timeout_ms),
        ),
        None => (Vec::new(), ProxyOptions::default().default_call_timeout),
    };

    // The bind is the single-instance lock (ADR-0026): a second hub stops
    // here, before it has started a single server. Publish only after it.
    let endpoint = Endpoint::for_current_user()?;
    let listener = Listener::bind(&endpoint)?;
    let token = Token::generate().context("no randomness for the bridge token")?;
    let published = Published::publish(&runtime_dir()?, &endpoint, &token)?;

    let registry = Registry::new(servers);
    let supervisor = Supervisor::new(
        registry.clone(),
        SupervisorOptions {
            work_root: Some(app_local_dir()?),
        },
    );
    supervisor.start_eager();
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
        supervisor.shutdown(),
    )
    .await;
    drop(published);
    Ok(())
}
