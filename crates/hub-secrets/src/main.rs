//! `mcp-hub-secrets`: puts secrets into the hub's store from a terminal, until
//! the UI can (ADR-0039).
//!
//! Values come from a hidden prompt or a `.env` file, never from the command
//! line, where other processes could read them. Nothing it prints contains a
//! value. It is never part of the hub's MCP surface: no model can reach it.
//! It reads and writes the same `config.json` as the hub (`MCP_HUB_CONFIG_DIR`
//! overrides where), so a running hub follows its changes.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, anyhow, bail};
use hub_core::config::{ConfigPaths, ConfigStore, SecretBackend};
use hub_core::secrets::{KeychainStore, Secret, SecretError, SecretStore, StoreStatus};
use hub_core::secrets_admin::{self, AdminError, Outcome};
use hub_core::vault::FileVaultStore;
use zeroize::Zeroizing;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "\
usage: mcp-hub-secrets <command>

  set <alias> <NAME>       ask for a value (not shown) and store it as the
                           server's NAME: an env variable, or a header for a
                           remote server
  import <alias> <file>    move every entry of a .env file into the store;
                           the file itself is left for you to delete
  list [<alias>]           the references in config.json and whether each is
                           set; never values
  remove <alias> <NAME>    take NAME out of the server and its value out of
                           the store
  migrate <keychain|fileVault>
                           move every secret to the other backend and switch
                           config.json to it

config.json is read from the hub's config directory, or MCP_HUB_CONFIG_DIR.";

/// How many times a wrong master password may be typed.
const TRIES: usize = 3;

enum Failure {
    Usage(String),
    Error(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::Error(e)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(message)) => {
            eprintln!("mcp-hub-secrets: {message}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Failure::Error(e)) => {
            eprintln!("mcp-hub-secrets: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), Failure> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["-h" | "--help" | "help"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["-V" | "--version"] => {
            println!("mcp-hub-secrets {VERSION}");
            Ok(())
        }
        ["set", alias, name] => Ok(set(alias, name)?),
        ["import", alias, file] => Ok(import(alias, Path::new(file))?),
        ["list"] => Ok(list(None)?),
        ["list", alias] => Ok(list(Some(alias))?),
        ["remove", alias, name] => Ok(remove(alias, name)?),
        ["migrate", target] => {
            let target = match target.to_ascii_lowercase().as_str() {
                "keychain" => SecretBackend::Keychain,
                "filevault" => SecretBackend::FileVault,
                _ => {
                    return Err(Failure::Usage(format!(
                        "{target:?} is not a backend; use keychain or fileVault"
                    )));
                }
            };
            Ok(migrate(target)?)
        }
        [command, ..] => Err(Failure::Usage(format!(
            "{command:?} with {} argument(s) is not a command",
            words.len() - 1
        ))),
    }
}

/// The hub's configuration, as the hub reads it.
struct Hub {
    config: ConfigStore,
    dir: PathBuf,
}

impl Hub {
    fn open() -> anyhow::Result<Self> {
        let paths = ConfigPaths::for_current_user().context("no config directory")?;
        let dir = paths
            .file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let config = ConfigStore::open(paths);
        if let Some(e) = config.load_error() {
            bail!("{e}");
        }
        Ok(Self { config, dir })
    }

    fn backend(&self) -> SecretBackend {
        self.config
            .config()
            .map(|c| c.settings.secret_backend)
            .unwrap_or_default()
    }

    /// The store `backend` names. `values`: it must hand out and take values,
    /// so a vault is unlocked; `create`: a vault that does not exist yet is
    /// created.
    fn store(
        &self,
        backend: SecretBackend,
        values: bool,
        create: bool,
    ) -> anyhow::Result<Box<dyn SecretStore>> {
        match backend {
            SecretBackend::Keychain => {
                let keychain = KeychainStore::for_hub(&self.dir);
                if keychain.status() == StoreStatus::Unavailable {
                    bail!("the OS keychain cannot be reached ({keychain:?})");
                }
                Ok(Box::new(keychain))
            }
            SecretBackend::FileVault => {
                let vault = FileVaultStore::for_hub(&self.dir);
                if values {
                    open_vault(&vault, create)?;
                }
                Ok(Box::new(vault))
            }
        }
    }
}

fn ask(prompt: &str) -> anyhow::Result<Secret> {
    rpassword::prompt_password(prompt)
        .map(Secret::new)
        .context("cannot read from the terminal; run this in one")
}

/// Unlock the vault with its master password, or create it with one typed
/// twice.
fn open_vault(vault: &FileVaultStore, create: bool) -> anyhow::Result<()> {
    if !vault.exists() {
        if !create {
            bail!("there is no vault yet at {}", vault.path().display());
        }
        eprintln!(
            "There is no vault yet at {}; choose its master password.",
            vault.path().display()
        );
        let first = ask("New master password: ")?;
        let again = ask("The same again: ")?;
        if first.expose() != again.expose() {
            bail!("the two passwords did not match; nothing was created");
        }
        vault.create(&first)?;
        return Ok(());
    }
    for _ in 0..TRIES {
        let password = ask("Master password for the file vault: ")?;
        match vault.unlock(&password) {
            Ok(()) => return Ok(()),
            Err(SecretError::WrongPassword) => eprintln!("Wrong password."),
            Err(e) => return Err(e.into()),
        }
    }
    bail!("the vault stays locked after {TRIES} wrong passwords")
}

fn describe(alias: &str, name: &str, outcome: Outcome) -> String {
    match outcome {
        Outcome::Added => format!("{alias} {name}: stored; the server now reads it from the store"),
        Outcome::MovedFromFile => {
            format!("{alias} {name}: stored, and its value taken out of config.json")
        }
        Outcome::Updated => {
            format!("{alias} {name}: new value stored; a running hub restarts {alias} with it")
        }
        Outcome::Unchanged => format!("{alias} {name}: the store already held this value"),
    }
}

fn set(alias: &str, name: &str) -> anyhow::Result<()> {
    let mut hub = Hub::open()?;
    let store = hub.store(hub.backend(), true, true)?;
    let value = ask(&format!("Value for {alias} {name} (not shown): "))?;
    let outcomes = secrets_admin::set(
        &mut hub.config,
        store.as_ref(),
        alias,
        vec![(name.to_owned(), value)],
    )?;
    for (name, outcome) in outcomes {
        println!("{}", describe(alias, &name, outcome));
    }
    Ok(())
}

fn import(alias: &str, file: &Path) -> anyhow::Result<()> {
    let text = Zeroizing::new(
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?,
    );
    let mut hub = Hub::open()?;
    // Checked before the vault asks for its password.
    secrets_admin::parse_env(&text)?;
    let store = hub.store(hub.backend(), true, true)?;
    let outcomes = secrets_admin::import(&mut hub.config, store.as_ref(), alias, &text)?;
    for (name, outcome) in &outcomes {
        println!("{}", describe(alias, name, *outcome));
    }
    println!();
    println!(
        "{} is unchanged. Delete it yourself once {alias} works without it; if {alias} \
         reads that file on its own, change that too.",
        file.display()
    );
    Ok(())
}

fn list(alias: Option<&str>) -> anyhow::Result<()> {
    let hub = Hub::open()?;
    let store = hub.store(hub.backend(), false, false)?;
    let listing = secrets_admin::list(&hub.config, store.as_ref(), alias)?;
    if listing.entries.is_empty() {
        println!("No server in config.json refers to a secret.");
    }
    let width = listing
        .entries
        .iter()
        .map(|l| l.alias.len() + 1 + l.place.len())
        .max()
        .unwrap_or(0);
    for entry in &listing.entries {
        let at = format!("{} {}", entry.alias, entry.place);
        let set = if entry.set { "set    " } else { "NOT SET" };
        println!("{at:<width$}  {set}  {}", entry.reference.0);
    }
    if !listing.orphans.is_empty() {
        println!();
        println!("In the store, but no server refers to them:");
        for reference in &listing.orphans {
            println!("  {}", reference.0);
        }
    }
    Ok(())
}

fn remove(alias: &str, name: &str) -> anyhow::Result<()> {
    let mut hub = Hub::open()?;
    let store = hub.store(hub.backend(), true, false)?;
    let removed = secrets_admin::remove(&mut hub.config, store.as_ref(), alias, name)?;
    if removed.entry {
        println!("{alias} {name}: removed from the server and from the store");
    } else {
        println!("{alias} {name}: no server referred to it; its value was removed from the store");
    }
    Ok(())
}

fn migrate(target: SecretBackend) -> anyhow::Result<()> {
    let mut hub = Hub::open()?;
    let current = hub.backend();
    if current == target {
        bail!("config.json already uses the {target:?} backend");
    }
    let from = hub.store(current, true, false)?;
    let to = hub.store(target, true, true)?;
    match secrets_admin::migrate(&mut hub.config, from.as_ref(), to.as_ref(), target) {
        Ok(moved) => {
            println!(
                "Moved {} secret(s) to {target:?}; config.json now uses it.",
                moved.len()
            );
            println!(
                "Restart the hub: it keeps the backend it started with, and cannot read the \
                 moved secrets until then."
            );
            Ok(())
        }
        Err(AdminError::Migration(e)) => {
            for reference in &e.moved {
                println!("moved  {}", reference.0);
            }
            Err(anyhow!(
                "{e}. config.json still uses {current:?}; run migrate again to move the rest"
            ))
        }
        Err(e) => Err(e.into()),
    }
}
