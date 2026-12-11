//! The development hub: every server in `config.json`, served to
//! `mcp-hub-bridge` over IPC. Headless and not shipped: the hub moves into the
//! Tauri app with the UI in M4 (`.agents/ROADMAP.md` M2).
//!
//! ```text
//! cargo run -p hub-core --example hub
//! ```
//!
//! `config.json` is read from the app's config directory, or from
//! `MCP_HUB_CONFIG_DIR` if set (DATA-MODEL.md §1). Edit it by hand for now.
//! Secrets come from the OS keychain, or from the file vault when
//! `settings.secretBackend` is `"fileVault"`: then the hub asks for the master
//! password on this terminal, and creates the vault if there is none yet
//! (ADR-0039). Until it is unlocked, servers that need a secret wait in
//! `NeedsUnlock`. Edits are picked up
//! while the hub runs (ADR-0032): servers start, stop and restart to match,
//! and connected clients see their tool lists change. Stop with Ctrl-C: calls
//! in flight get their drain grace, then every server is shut down.

use std::io::IsTerminal;

use anyhow::Context;
use hub_core::calls::CallEvent;
use hub_core::host::{Host, HostOptions};
use hub_core::secrets::{Secret, SecretError, SecretStore};
use hub_core::vault::FileVaultStore;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,rmcp=warn,downstream.stderr=debug".into()),
        )
        .init();

    let options = HostOptions::for_current_user().context("no place for the hub's files")?;
    let host = Host::start(options).await?;
    let registry = host.registry().clone();

    // Until the call log has its screen (M4): one line per finished call,
    // never its content (ADR-0036).
    let mut finished = registry.calls().subscribe();
    tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match finished.recv().await {
                Ok(CallEvent::Finished(call)) => {
                    eprintln!("  call  [{}] {}", call.alias, call.line())
                }
                Ok(CallEvent::Started(_)) => {}
                Err(RecvError::Lagged(missed)) => eprintln!("  call  ({missed} calls not shown)"),
                Err(RecvError::Closed) => break,
            }
        }
    });

    eprintln!();
    eprintln!(
        "  mcp-hub (development) with {} server(s) from {}",
        registry.snapshot().len(),
        host.config_file().display()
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
    eprintln!("  endpoint    {}", host.endpoint());
    eprintln!("  descriptor  {}", host.descriptor().display());
    eprintln!("  attach      point your MCP client at the mcp-hub-bridge binary (no arguments)");
    eprintln!("  change      edit config.json; it is applied while the hub runs");
    eprintln!(
        "  calls       one line per call below; capture level {:?} unless a server sets its own",
        registry.calls().default_level()
    );
    eprintln!("  stop        Ctrl-C");
    eprintln!();
    // After the banner, so the prompt is not lost in it. Its own thread: the
    // hub serves meanwhile, and servers needing a secret wait for it.
    if let Some(vault) = host.vault().cloned() {
        if std::io::stdin().is_terminal() {
            std::thread::spawn(move || unlock_from_terminal(&vault));
        } else {
            tracing::warn!(
                vault = %vault.path().display(),
                "the file vault is locked and no terminal is attached to ask for its password: \
                 servers that need a secret wait in NeedsUnlock"
            );
        }
    }

    let _ = tokio::signal::ctrl_c().await;
    host.shutdown().await;
    Ok(())
}

/// Ask for the vault's master password on this terminal until it opens
/// (ADR-0039); a wrong one can be tried again. With no vault yet, one is
/// created with a password typed twice. Gives up, leaving the vault locked,
/// when the terminal closes.
fn unlock_from_terminal(vault: &FileVaultStore) {
    let ask = |prompt: &str| rpassword::prompt_password(prompt).ok().map(Secret::new);
    if !vault.exists() {
        eprintln!(
            "  vault       there is none yet at {}; choose its master password",
            vault.path().display()
        );
        loop {
            let Some(first) = ask("  new master password: ") else {
                return;
            };
            if first.expose().is_empty() {
                eprintln!("  vault       the master password must not be empty");
                continue;
            }
            let Some(again) = ask("  the same again: ") else {
                return;
            };
            if first.expose() != again.expose() {
                eprintln!("  vault       the two did not match; once more");
                continue;
            }
            match vault.create(&first) {
                Ok(()) => eprintln!("  vault       created and unlocked"),
                Err(e) => eprintln!("  vault       {e}; it stays locked"),
            }
            return;
        }
    }
    loop {
        let Some(password) = ask("  master password for the file vault: ") else {
            return;
        };
        match vault.unlock(&password) {
            Ok(()) => {
                eprintln!("  vault       unlocked");
                return;
            }
            Err(SecretError::WrongPassword) => {
                eprintln!("  vault       wrong password; try again");
            }
            Err(e) => {
                eprintln!("  vault       {e}; it stays locked");
                return;
            }
        }
    }
}
