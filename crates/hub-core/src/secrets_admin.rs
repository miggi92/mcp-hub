//! What `mcp-hub-secrets` does (ADR-0039): set, import, list, remove and
//! migrate secrets, and point `config.json` at them. Prompts live in the
//! binary; everything here takes its values ready-made, so it can be tested
//! without a terminal.
//!
//! A server's `NAME` is an `env` entry for a process and a header for a remote
//! server. Its value goes to the store under `<serverId>/<NAME>`, and the entry
//! becomes a reference. Giving a reference a new value raises its `revision`,
//! so the entry changes and a running hub restarts the server and lifts a
//! login block, as editing a literal would. `config.json` is written the way
//! the hub writes it, so a running hub follows (ADR-0032).

use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;
use zeroize::Zeroizing;

use crate::config::{
    ConfigFile, ConfigStore, ConfigValue, SaveError, SecretBackend, SecretRef, SecretValue,
    ServerConfig, Transport, check_secret_ref,
};
use crate::ids::ServerId;
use crate::secrets::{MigrationError, Secret, SecretError, SecretStore, migrate as migrate_store};

#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error("config.json cannot be used: {0}")]
    Config(String),
    #[error("there is no server called {alias:?} in config.json; {}", known_aliases(.known))]
    UnknownAlias { alias: String, known: Vec<String> },
    #[error("{name:?} cannot name a secret: {reason}")]
    BadName { name: String, reason: String },
    #[error("the value for {0} is empty")]
    EmptyValue(String),
    #[error("{0} is a literal value in config.json, not a secret; edit the file to change it")]
    NotASecret(String),
    #[error("{0} is not in the entry of this server")]
    NotThere(String),
    #[error(
        "{place} comes from the account {account:?}; change the account in mcp-hub, which \
         restarts every server that uses it"
    )]
    FromAccount { place: String, account: String },
    #[error("line {line} of the .env file: {reason}")]
    Env { line: usize, reason: String },
    #[error("config.json already uses the {0:?} backend")]
    SameBackend(SecretBackend),
    #[error(transparent)]
    Store(#[from] SecretError),
    #[error(transparent)]
    Save(#[from] SaveError),
    #[error(transparent)]
    Migration(#[from] MigrationError),
}

fn known_aliases(known: &[String]) -> String {
    if known.is_empty() {
        "it has no servers".to_owned()
    } else {
        format!("its servers are {}", known.join(", "))
    }
}

/// What happened to one name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It was not in the entry; now it is a reference.
    Added,
    /// It was a literal in `config.json`; now it is a reference.
    MovedFromFile,
    /// The reference has a new value, and a new revision.
    Updated,
    /// The store already held this value.
    Unchanged,
}

/// One reference in a server's entry, and whether the store holds a value
/// for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub alias: String,
    /// `env NAME`, `header NAME` or `auth.tokenRef`.
    pub place: String,
    pub reference: SecretRef,
    pub set: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Listed>,
    /// References the store holds that no server refers to. Only when every
    /// server was listed.
    pub orphans: Vec<SecretRef>,
}

/// What `remove` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    /// The entry left the server.
    pub entry: bool,
    /// The value left the store.
    pub reference: SecretRef,
}

/// The reference a server's `NAME` is stored under.
pub fn reference_for(server: &ServerId, name: &str) -> SecretRef {
    SecretRef(format!("{}/{name}", server.as_str()))
}

/// Where a server keeps its names: `env` for a process, headers for a remote
/// server.
fn place_of(server: &ServerConfig) -> &'static str {
    match server.transport {
        Transport::Stdio(_) => "env",
        Transport::Http(_) | Transport::Sse(_) => "header",
    }
}

fn values_mut(server: &mut ServerConfig) -> &mut BTreeMap<String, ConfigValue> {
    match &mut server.transport {
        Transport::Stdio(stdio) => &mut stdio.env,
        Transport::Http(http) | Transport::Sse(http) => &mut http.headers,
    }
}

fn loaded(config: &ConfigStore) -> Result<ConfigFile, AdminError> {
    match (config.config(), config.load_error()) {
        (Some(file), _) => Ok(file.clone()),
        (None, Some(e)) => Err(AdminError::Config(e.to_string())),
        (None, None) => Err(AdminError::Config("it is not loaded".into())),
    }
}

fn server_index(file: &ConfigFile, alias: &str) -> Result<usize, AdminError> {
    file.servers
        .iter()
        .position(|s| s.alias == alias)
        .ok_or_else(|| AdminError::UnknownAlias {
            alias: alias.to_owned(),
            known: file.servers.iter().map(|s| s.alias.clone()).collect(),
        })
}

/// Store each value under its server's reference and point the entry at it.
/// Every name and value is checked before anything is written; the store is
/// written before `config.json`, so the file never refers to a value that is
/// not there.
pub fn set(
    config: &mut ConfigStore,
    store: &dyn SecretStore,
    alias: &str,
    values: Vec<(String, Secret)>,
) -> Result<Vec<(String, Outcome)>, AdminError> {
    let mut file = loaded(config)?;
    let at = server_index(&file, alias)?;
    let id = file.servers[at].id.clone();
    let place = place_of(&file.servers[at]);
    for (name, value) in &values {
        check_secret_ref(&reference_for(&id, name)).map_err(|reason| AdminError::BadName {
            name: name.clone(),
            reason,
        })?;
        // ADR-0061: one server's copy would leave the others on the old one.
        if let Some(account) = values_mut(&mut file.servers[at])
            .get(name)
            .and_then(ConfigValue::account)
        {
            return Err(AdminError::FromAccount {
                place: format!("{place} {name}"),
                account: file
                    .account(&account)
                    .map_or_else(|| account.to_string(), |a| a.name.clone()),
            });
        }
        if value.expose().is_empty() {
            return Err(AdminError::EmptyValue(format!("{place} {name}")));
        }
    }

    let mut outcomes = Vec::with_capacity(values.len());
    let server = &mut file.servers[at];
    for (name, value) in values {
        let reference = reference_for(&id, &name);
        let entries = values_mut(server);
        let outcome = match entries.get(&name) {
            None => Outcome::Added,
            Some(ConfigValue::Literal(_)) => Outcome::MovedFromFile,
            Some(ConfigValue::Secret(current)) if current.reference == reference => {
                match store.get(&reference) {
                    Ok(stored) if stored.expose() == value.expose() => Outcome::Unchanged,
                    _ => Outcome::Updated,
                }
            }
            Some(ConfigValue::Secret(_)) => Outcome::Updated,
        };
        if outcome != Outcome::Unchanged {
            store.set(&reference, value)?;
        }
        let revision = match (outcome, entries.get(&name)) {
            (Outcome::Updated, Some(ConfigValue::Secret(current))) => {
                Some(current.revision.unwrap_or(1).saturating_add(1))
            }
            (_, Some(ConfigValue::Secret(current))) => current.revision,
            _ => None,
        };
        entries.insert(
            name.clone(),
            ConfigValue::Secret(SecretValue {
                reference,
                revision,
                extra: Default::default(),
            }),
        );
        outcomes.push((name, outcome));
    }
    if outcomes.iter().any(|(_, o)| *o != Outcome::Unchanged) {
        file.servers[at].updated_at = Utc::now();
        config.save(file)?;
    }
    Ok(outcomes)
}

/// Move every entry of a `.env` file into the store and point the server at
/// it. The file itself is not touched: deleting it is left to the user.
pub fn import(
    config: &mut ConfigStore,
    store: &dyn SecretStore,
    alias: &str,
    env_file: &str,
) -> Result<Vec<(String, Outcome)>, AdminError> {
    let values = parse_env(env_file)?;
    set(config, store, alias, values)
}

/// Every reference in the servers' entries, or one server's, and whether the
/// store holds a value for each. Reads no value.
pub fn list(
    config: &ConfigStore,
    store: &dyn SecretStore,
    alias: Option<&str>,
) -> Result<Listing, AdminError> {
    let file = loaded(config)?;
    if let Some(alias) = alias {
        server_index(&file, alias)?;
    }
    let held: BTreeSet<SecretRef> = store.list()?.into_iter().collect();
    let mut listing = Listing::default();
    let mut referenced = BTreeSet::new();
    for server in &file.servers {
        let mut refs: Vec<(String, SecretRef)> = Vec::new();
        let place = place_of(server);
        let entries = match &server.transport {
            Transport::Stdio(stdio) => &stdio.env,
            Transport::Http(http) | Transport::Sse(http) => &http.headers,
        };
        for (name, value) in entries {
            if let ConfigValue::Secret(secret) = value {
                refs.push((format!("{place} {name}"), secret.reference.clone()));
            }
        }
        if let Transport::Http(http) | Transport::Sse(http) = &server.transport
            && let Some(token) = &http.auth.token_ref
        {
            refs.push(("auth.tokenRef".into(), token.clone()));
        }
        for (_, reference) in &refs {
            referenced.insert(reference.clone());
        }
        if alias.is_some_and(|a| a != server.alias) {
            continue;
        }
        listing
            .entries
            .extend(refs.into_iter().map(|(place, reference)| Listed {
                alias: server.alias.clone(),
                place,
                set: held.contains(&reference),
                reference,
            }));
    }
    // An account's password is its own, used by a server or not (ADR-0061).
    referenced.extend(file.accounts.iter().map(|a| a.password_ref()));
    if alias.is_none() {
        listing.orphans = held.difference(&referenced).cloned().collect();
    }
    Ok(listing)
}

/// Take `NAME` out of the server's entry and its value out of the store: the
/// reverse of `set`. A value left behind without an entry is removed too.
pub fn remove(
    config: &mut ConfigStore,
    store: &dyn SecretStore,
    alias: &str,
    name: &str,
) -> Result<Removed, AdminError> {
    let mut file = loaded(config)?;
    let at = server_index(&file, alias)?;
    let server = &mut file.servers[at];
    let place = format!("{} {name}", place_of(server));
    let reference = reference_for(&server.id, name);
    let entry = match values_mut(server).get(name) {
        Some(ConfigValue::Literal(_)) => return Err(AdminError::NotASecret(place)),
        Some(ConfigValue::Secret(_)) => {
            values_mut(server).remove(name);
            server.updated_at = Utc::now();
            config.save(file)?;
            true
        }
        None => {
            if !store.list()?.contains(&reference) {
                return Err(AdminError::NotThere(place));
            }
            false
        }
    };
    store.remove(&reference)?;
    Ok(Removed { entry, reference })
}

/// Move every secret from the backend in use to `target`, then make `target`
/// the backend in `config.json`. Stops at the first failure and leaves the
/// setting as it was; what moved stays moved, and running it again moves the
/// rest.
pub fn migrate(
    config: &mut ConfigStore,
    from: &dyn SecretStore,
    to: &dyn SecretStore,
    target: SecretBackend,
) -> Result<Vec<SecretRef>, AdminError> {
    let mut file = loaded(config)?;
    if file.settings.secret_backend == target {
        return Err(AdminError::SameBackend(target));
    }
    let moved = migrate_store(from, to)?;
    file.settings.secret_backend = target;
    config.save(file)?;
    Ok(moved)
}

/// The entries of a `.env` file: `NAME=value` per line, `#` comments, blank
/// lines, an optional `export ` in front, and values in single quotes
/// (verbatim), double quotes (with `\n`, `\"` and `\\`) or bare (cut at ` #`).
/// Nothing is expanded. An error names the line, never its content.
pub fn parse_env(text: &str) -> Result<Vec<(String, Secret)>, AdminError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut entries: Vec<(String, Secret)> = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let fail = |reason: &str| AdminError::Env {
            line,
            reason: reason.to_owned(),
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let trimmed = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let (name, rest) = trimmed
            .split_once('=')
            .ok_or_else(|| fail("expected NAME=value"))?;
        let name = name.trim();
        if name.is_empty() {
            return Err(fail("the name before '=' is empty"));
        }
        if let Some(first) = seen.insert(name.to_owned(), line) {
            return Err(fail(&format!("{name} was already set on line {first}")));
        }
        let value = unquote(rest.trim()).map_err(fail)?;
        entries.push((name.to_owned(), Secret::new(value.as_str())));
    }
    Ok(entries)
}

fn unquote(value: &str) -> Result<Zeroizing<String>, &'static str> {
    let mut out = Zeroizing::new(String::with_capacity(value.len()));
    let rest = if let Some(inner) = value.strip_prefix('\'') {
        let end = inner.find('\'').ok_or("the single quote is not closed")?;
        out.push_str(&inner[..end]);
        &inner[end + 1..]
    } else if let Some(inner) = value.strip_prefix('"') {
        let mut chars = inner.char_indices();
        let mut end = None;
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => {
                    end = Some(at);
                    break;
                }
                '\\' => match chars.next() {
                    Some((_, 'n')) => out.push('\n'),
                    Some((_, other)) => out.push(other),
                    None => return Err("the double quote is not closed"),
                },
                c => out.push(c),
            }
        }
        let end = end.ok_or("the double quote is not closed")?;
        &inner[end + 1..]
    } else {
        let bare = match value.find(" #") {
            Some(at) => &value[..at],
            None => value,
        };
        out.push_str(bare.trim_end());
        ""
    };
    let rest = rest.trim();
    if !rest.is_empty() && !rest.starts_with('#') {
        return Err("text after the closing quote");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Vec<(String, String)> {
        parse_env(text)
            .unwrap()
            .into_iter()
            .map(|(n, v)| (n, v.expose().to_owned()))
            .collect()
    }

    #[test]
    fn env_files_are_read_like_dotenv() {
        let text = "\u{feff}# SAP\n\nSAP_USER=S0001\nexport SAP_PASSWORD = \"p#a\\\"ss\\nword\"  # note\nSINGLE='a \\n b'\nBARE=value # comment\nEMPTY=\n";
        assert_eq!(
            parsed(text),
            vec![
                ("SAP_USER".into(), "S0001".into()),
                ("SAP_PASSWORD".into(), "p#a\"ss\nword".into()),
                ("SINGLE".into(), "a \\n b".into()),
                ("BARE".into(), "value".into()),
                ("EMPTY".into(), String::new()),
            ]
        );
    }

    #[test]
    fn env_file_errors_name_the_line_never_the_value() {
        for (text, line) in [
            ("A=1\nnot-an-assignment-hunter2\n", 2),
            ("A=\"hunter2\n", 1),
            ("A='hunter2' trailing\n", 1),
            ("A=1\nA=hunter2\n", 2),
            ("=hunter2\n", 1),
        ] {
            let Err(error) = parse_env(text) else {
                panic!("{text:?} parsed");
            };
            let shown = error.to_string();
            assert!(shown.starts_with(&format!("line {line} ")), "{shown}");
            assert!(!shown.contains("hunter2"), "{shown}");
        }
    }
}
