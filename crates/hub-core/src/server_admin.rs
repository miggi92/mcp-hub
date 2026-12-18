//! Adding, changing and removing a server from the app (ARCHITECTURE.md
//! §3.3, M4.3). The form edits a [`Draft`]: the fields a person sets by hand.
//! Everything else in the server's entry, unknown keys included, is kept as
//! it was.
//!
//! A value the person marks as secret goes to the store under
//! `<serverId>/<NAME>` and the entry holds a reference; a new value for a
//! reference raises its `revision`, so a running hub restarts the server and
//! lifts a login block (ADR-0039). The store is written only after the whole
//! file validated, and before the file is saved, so `config.json` never
//! refers to a value that is not there. Values the change made unneeded are
//! returned for the caller to delete once the file is saved.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;

use crate::config::{
    AuthKind, ConfigFile, ConfigValue, HttpAuth, HttpTransport, Issue, Reachability, SaveError,
    SecretRef, SecretValue, ServerConfig, StartPolicy, StdioTransport, Transport, validate,
};
use crate::ids::ServerId;
use crate::redact::{is_credential_env, is_credential_header};
use crate::secrets::{Secret, SecretError, SecretStore};
use crate::secrets_admin::reference_for;

/// What the person sets for a server.
#[derive(Debug)]
pub struct Draft {
    pub alias: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
    pub start_policy: StartPolicy,
    pub transport: DraftTransport,
    /// `env` for a process, headers for a remote server.
    pub values: Vec<DraftValue>,
    /// Shown when the server is unreachable, e.g. "company VPN only".
    pub hint: Option<String>,
    /// The bearer token of a remote server (ADR-0068): a new one, or `Keep`.
    /// `None` leaves the server's `auth` as the transport's `auth` says.
    pub bearer: Option<NewValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        cwd: Option<PathBuf>,
    },
    /// `auth` is `None` to keep the server's `auth` block as it is.
    Http {
        url: String,
        auth: Option<DraftAuth>,
    },
}

/// How a remote server signs in, as the form says (ADR-0055). A bearer token
/// is [`Draft::bearer`]: a form that leaves `oauth` off keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DraftAuth {
    pub oauth: bool,
    pub scopes: Vec<String>,
    pub client_id: Option<String>,
}

/// Where a server's bearer token is kept in the secret store (ADR-0068).
pub fn bearer_ref(id: &ServerId) -> SecretRef {
    SecretRef(format!("{}/bearer", id.as_str()))
}

/// Set the server's bearer token from `token`, the store write it needs in
/// `pending`. The hub writes the scheme itself, so a token that starts with
/// it is refused rather than cut (ADR-0068).
fn set_bearer(
    transport: &mut Transport,
    token: NewValue,
    id: &ServerId,
    pending: &mut Vec<Pending>,
) -> Result<(), EditError> {
    let invalid = |message: &str| {
        Err(EditError::Invalid(vec![Issue {
            path: "auth.token".into(),
            message: message.into(),
        }]))
    };
    let (Transport::Http(http) | Transport::Sse(http)) = transport else {
        return invalid("a bearer token needs a remote server");
    };
    let held = http.auth.kind == AuthKind::Bearer && http.auth.token_ref.is_some();
    match token {
        NewValue::Keep if held => Ok(()),
        NewValue::Keep => invalid("there is no token to keep; enter one"),
        NewValue::Secret(value) => {
            if value.expose().trim().is_empty() {
                return invalid("a token cannot be empty");
            }
            if crate::catalog::has_bearer_prefix(value.expose()) {
                return invalid("enter the token alone, without the word Bearer in front");
            }
            let reference = bearer_ref(id);
            pending.push(Pending {
                reference: reference.clone(),
                value,
            });
            http.auth = HttpAuth {
                kind: AuthKind::Bearer,
                token_ref: Some(reference),
                extra: std::mem::take(&mut http.auth.extra),
                ..HttpAuth::default()
            };
            Ok(())
        }
        _ => invalid("a bearer token is entered as a secret"),
    }
}

/// Where a server's OAuth sign-in is kept in the secret store.
pub fn oauth_ref(id: &ServerId) -> SecretRef {
    SecretRef(format!("{}/oauth", id.as_str()))
}

fn set_auth(auth: &mut HttpAuth, draft: DraftAuth, id: &ServerId) {
    if draft.oauth {
        if auth.kind != AuthKind::Oauth || auth.token_ref.is_none() {
            auth.kind = AuthKind::Oauth;
            auth.token_ref = Some(oauth_ref(id));
        }
        auth.scopes = draft
            .scopes
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        auth.client_id = optional(draft.client_id);
    } else if auth.kind == AuthKind::Oauth {
        *auth = HttpAuth {
            extra: std::mem::take(&mut auth.extra),
            ..HttpAuth::default()
        };
    }
}

fn token_ref_of(transport: &Transport) -> Option<&SecretRef> {
    match transport {
        Transport::Http(http) | Transport::Sse(http) => http.auth.token_ref.as_ref(),
        Transport::Stdio(_) => None,
    }
}

#[derive(Debug)]
pub struct DraftValue {
    pub name: String,
    pub value: NewValue,
}

/// What becomes of one env variable or header.
#[derive(Debug)]
pub enum NewValue {
    /// Written into `config.json` as it is.
    Literal(String),
    /// Kept in the secret store; the entry refers to it.
    Secret(Secret),
    /// Left as it is, whatever it is: a secret keeps its value, a literal
    /// its text. How a form leaves a value it never saw alone.
    Keep,
    /// The literal in `config.json` moves to the secret store.
    ToSecret,
    /// Linked to the user or the password of an account (ADR-0061).
    Account {
        account: crate::ids::AccountId,
        field: crate::accounts::AccountField,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("config.json cannot be changed while it does not load: {0}")]
    NotLoaded(String),
    #[error("there is no such server in config.json")]
    UnknownServer,
    #[error("there is no such account in config.json")]
    UnknownAccount,
    #[error("the account is used by {}; link them to another value first", .0.join(", "))]
    AccountInUse(Vec<String>),
    #[error("the server cannot be saved like this: {}", list(.0))]
    Invalid(Vec<Issue>),
    #[error(transparent)]
    Secret(#[from] SecretError),
    #[error(transparent)]
    Save(#[from] SaveError),
}

fn list(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// A literal that looks like a credential: it would be better kept as a
/// secret (BACKEND.md §8.5).
pub fn looks_like_credential(transport: &DraftTransport, name: &str) -> bool {
    match transport {
        DraftTransport::Stdio { .. } => is_credential_env(name),
        DraftTransport::Http { .. } => is_credential_header(name),
    }
}

/// What a check found: problems that stop a save, each with the path of its
/// field (`alias`, `transport.command`, `transport.env.TOKEN`, …), and
/// advice that does not.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Checked {
    pub issues: Vec<Issue>,
    /// Literals that look like credentials.
    pub credential_literals: Vec<String>,
}

/// The values the server's entry holds now, for the edit form.
fn current_values(server: &ServerConfig) -> &BTreeMap<String, ConfigValue> {
    match &server.transport {
        Transport::Stdio(stdio) => &stdio.env,
        Transport::Http(http) | Transport::Sse(http) => &http.headers,
    }
}

fn values_mut(server: &mut ServerConfig) -> &mut BTreeMap<String, ConfigValue> {
    match &mut server.transport {
        Transport::Stdio(stdio) => &mut stdio.env,
        Transport::Http(http) | Transport::Sse(http) => &mut http.headers,
    }
}

fn optional(text: Option<String>) -> Option<String> {
    text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}

/// Write one store value for `reference`, and say which revision its entry
/// carries: the old one if the store already held this value, the next one
/// otherwise.
struct Pending {
    reference: SecretRef,
    value: Secret,
}

/// `server` with the draft applied, plus the store writes it needs. Nothing
/// is written yet.
fn apply(
    server: &mut ServerConfig,
    draft: Draft,
    store: &dyn SecretStore,
    accounts: &[crate::config::Account],
) -> Result<(Vec<Pending>, Vec<SecretRef>), EditError> {
    let id = server.id.clone();
    let before = server.transport.clone();
    let before_transport = before.clone();
    let old_values = current_values(server).clone();

    server.alias = draft.alias.trim().to_owned();
    server.display_name = optional(draft.display_name);
    server.description = optional(draft.description);
    server.enabled = draft.enabled;
    server.start_policy = draft.start_policy;
    let hint = optional(draft.hint);
    match (&mut server.reachability, hint) {
        (Some(reach), hint) => reach.hint = hint,
        (None, Some(hint)) => {
            server.reachability = Some(Reachability {
                probe: None,
                hint: Some(hint),
                extra: Default::default(),
            });
        }
        (None, None) => {}
    }

    let signs_in = matches!(
        &draft.transport,
        DraftTransport::Http {
            auth: Some(DraftAuth { oauth: true, .. }),
            ..
        }
    );
    server.transport = match (draft.transport, before) {
        (DraftTransport::Stdio { command, args, cwd }, Transport::Stdio(mut stdio)) => {
            stdio.command = command.trim().to_owned();
            stdio.args = args;
            stdio.cwd = cwd;
            stdio.env = BTreeMap::new();
            Transport::Stdio(stdio)
        }
        (DraftTransport::Stdio { command, args, cwd }, _) => Transport::Stdio(StdioTransport {
            command: command.trim().to_owned(),
            args,
            cwd,
            env: BTreeMap::new(),
            extra: Default::default(),
        }),
        (DraftTransport::Http { url, auth }, Transport::Http(mut http)) => {
            http.url = url.trim().to_owned();
            http.headers = BTreeMap::new();
            if let Some(auth) = auth {
                set_auth(&mut http.auth, auth, &id);
            }
            Transport::Http(http)
        }
        // A legacy SSE server stays one (ADR-0035).
        (DraftTransport::Http { url, auth }, Transport::Sse(mut http)) => {
            http.url = url.trim().to_owned();
            http.headers = BTreeMap::new();
            if let Some(auth) = auth {
                set_auth(&mut http.auth, auth, &id);
            }
            Transport::Sse(http)
        }
        (DraftTransport::Http { url, auth }, _) => {
            let mut http = HttpTransport {
                url: url.trim().to_owned(),
                headers: BTreeMap::new(),
                auth: HttpAuth::default(),
                extra: Default::default(),
            };
            if let Some(auth) = auth {
                set_auth(&mut http.auth, auth, &id);
            }
            Transport::Http(http)
        }
    };
    let old_token = token_ref_of(&before_transport).cloned();

    let mut pending = Vec::new();
    if let Some(token) = draft.bearer {
        if signs_in {
            return Err(EditError::Invalid(vec![Issue {
                path: "auth.token".into(),
                message: "a server signs in with OAuth or sends a bearer token, not both".into(),
            }]));
        }
        set_bearer(&mut server.transport, token, &id, &mut pending)?;
    }
    for DraftValue { name, value } in draft.values {
        let name = name.trim().to_owned();
        let reference = reference_for(&id, &name);
        let old = old_values.get(&name);
        let entry = match value {
            NewValue::Literal(text) => ConfigValue::literal(text),
            NewValue::Account { account, field } => {
                match accounts.iter().find(|a| a.id == account) {
                    Some(account) => crate::accounts::linked_value(account, field),
                    None => {
                        return Err(EditError::Invalid(vec![Issue {
                            path: format!("values.{name}"),
                            message: "there is no such account".into(),
                        }]));
                    }
                }
            }
            NewValue::Keep => match old {
                Some(old) => old.clone(),
                None => {
                    return Err(EditError::Invalid(vec![Issue {
                        path: format!("values.{name}"),
                        message: "there is no value to keep; enter one".into(),
                    }]));
                }
            },
            NewValue::ToSecret => match old {
                Some(ConfigValue::Literal(literal)) => {
                    pending.push(Pending {
                        reference: reference.clone(),
                        value: Secret::new(literal.value.as_str()),
                    });
                    ConfigValue::secret(reference)
                }
                Some(secret @ ConfigValue::Secret(_)) => secret.clone(),
                None => {
                    return Err(EditError::Invalid(vec![Issue {
                        path: format!("values.{name}"),
                        message: "there is no value to move; enter one".into(),
                    }]));
                }
            },
            NewValue::Secret(value) => {
                if value.expose().is_empty() {
                    return Err(EditError::Invalid(vec![Issue {
                        path: format!("values.{name}"),
                        message: "a secret cannot be empty".into(),
                    }]));
                }
                let revision = match old {
                    Some(ConfigValue::Secret(current)) if current.reference == reference => {
                        let same = store
                            .get(&reference)
                            .is_ok_and(|stored| stored.expose() == value.expose());
                        if same {
                            current.revision
                        } else {
                            Some(current.revision.unwrap_or(1).saturating_add(1))
                        }
                    }
                    _ => None,
                };
                pending.push(Pending {
                    reference: reference.clone(),
                    value,
                });
                ConfigValue::Secret(SecretValue {
                    reference,
                    revision,
                    extra: Default::default(),
                })
            }
        };
        values_mut(server).insert(name, entry);
    }

    // Store values the entry no longer refers to go once the file is saved.
    let kept: Vec<&SecretRef> = current_values(server)
        .values()
        .filter_map(|v| match v {
            ConfigValue::Secret(s) => Some(&s.reference),
            ConfigValue::Literal(_) => None,
        })
        .collect();
    let new_token = token_ref_of(&server.transport);
    // A token or sign-in the entry no longer refers to goes too (ADR-0055).
    let unneeded = old_values
        .values()
        .filter_map(|v| match v {
            ConfigValue::Secret(s) => Some(s.reference.clone()),
            ConfigValue::Literal(_) => None,
        })
        .chain(old_token)
        .filter(|r| {
            !kept.contains(&r)
                && new_token != Some(r)
                && r.0.starts_with(&format!("{}/", id.as_str()))
        })
        .collect();
    server.updated_at = Utc::now();
    Ok((pending, unneeded))
}

/// Issues about the server at `index`, with paths relative to it.
fn issues_of(file: &ConfigFile, index: usize) -> Vec<Issue> {
    let prefix = format!("servers[{index}].");
    validate(file)
        .into_iter()
        .filter_map(|issue| {
            issue.path.strip_prefix(&prefix).map(|path| Issue {
                path: path.to_owned(),
                message: issue.message.clone(),
            })
        })
        .collect()
}

fn credential_literals(server: &ServerConfig, transport: &DraftTransport) -> Vec<String> {
    current_values(server)
        .iter()
        .filter(|(name, value)| {
            matches!(value, ConfigValue::Literal(l) if l.account.is_none())
                && looks_like_credential(transport, name)
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// Check a draft without saving it: for the form, as the person types.
/// `id` is the server being edited, `None` for a new one.
pub fn check(
    file: &ConfigFile,
    store: &dyn SecretStore,
    id: Option<&ServerId>,
    draft: Draft,
) -> Result<Checked, EditError> {
    check_with(file, store, id, draft, |_| {})
}

/// [`check`], with `finish` changing the server after the draft is applied:
/// what a form does not cover, such as a template's probe (ADR-0047).
pub fn check_with(
    file: &ConfigFile,
    store: &dyn SecretStore,
    id: Option<&ServerId>,
    draft: Draft,
    finish: impl FnOnce(&mut ServerConfig),
) -> Result<Checked, EditError> {
    checked_server(file, store, id, draft, finish).map(|(checked, _)| checked)
}

/// [`check_with`], and the server as saving it would write it: what a
/// template update compares against the server as it is (ADR-0049).
pub fn checked_server(
    file: &ConfigFile,
    store: &dyn SecretStore,
    id: Option<&ServerId>,
    draft: Draft,
    finish: impl FnOnce(&mut ServerConfig),
) -> Result<(Checked, ServerConfig), EditError> {
    let mut file = file.clone();
    let transport = draft.transport.clone();
    let index = match id {
        Some(id) => file
            .servers
            .iter()
            .position(|s| &s.id == id)
            .ok_or(EditError::UnknownServer)?,
        None => {
            let placeholder = ServerConfig::new(
                "",
                Transport::Stdio(StdioTransport {
                    command: String::new(),
                    args: Vec::new(),
                    cwd: None,
                    env: BTreeMap::new(),
                    extra: Default::default(),
                }),
                Utc::now(),
            )
            .map_err(|e| {
                EditError::Invalid(vec![Issue {
                    path: "id".into(),
                    message: e.to_string(),
                }])
            })?;
            file.servers.push(placeholder);
            file.servers.len() - 1
        }
    };
    let issues = match apply(&mut file.servers[index], draft, store, &file.accounts) {
        Ok(_) => {
            finish(&mut file.servers[index]);
            issues_of(&file, index)
        }
        Err(EditError::Invalid(issues)) => issues,
        Err(other) => return Err(other),
    };
    Ok((
        Checked {
            credential_literals: credential_literals(&file.servers[index], &transport),
            issues,
        },
        file.servers.swap_remove(index),
    ))
}

/// What an add or update left for the caller.
#[derive(Debug)]
pub struct Edited {
    pub id: ServerId,
    /// Store values to delete once `config.json` is saved.
    pub unneeded: Vec<SecretRef>,
}

fn write_store(store: &dyn SecretStore, pending: Vec<Pending>) -> Result<(), EditError> {
    for Pending { reference, value } in pending {
        store.set(&reference, value)?;
    }
    Ok(())
}

/// Add a server to `file`, writing its secrets to `store`. `file` is left
/// for the caller to save.
pub fn add(
    file: &mut ConfigFile,
    store: &dyn SecretStore,
    draft: Draft,
) -> Result<Edited, EditError> {
    add_with(file, store, draft, |_| {})
}

/// [`add`], with `finish` changing the server after the draft is applied and
/// before it is checked (ADR-0047).
pub fn add_with(
    file: &mut ConfigFile,
    store: &dyn SecretStore,
    draft: Draft,
    finish: impl FnOnce(&mut ServerConfig),
) -> Result<Edited, EditError> {
    let mut server = ServerConfig::new(
        draft.alias.trim(),
        Transport::Stdio(StdioTransport {
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            extra: Default::default(),
        }),
        Utc::now(),
    )
    .map_err(|e| {
        EditError::Invalid(vec![Issue {
            path: "id".into(),
            message: e.to_string(),
        }])
    })?;
    let (pending, _) = apply(&mut server, draft, store, &file.accounts)?;
    finish(&mut server);
    let id = server.id.clone();
    file.servers.push(server);
    let issues = issues_of(file, file.servers.len() - 1);
    if !issues.is_empty() {
        file.servers.pop();
        return Err(EditError::Invalid(issues));
    }
    write_store(store, pending)?;
    Ok(Edited {
        id,
        unneeded: Vec::new(),
    })
}

/// Change the server `id` in `file` to match `draft`.
pub fn update(
    file: &mut ConfigFile,
    store: &dyn SecretStore,
    id: &ServerId,
    draft: Draft,
) -> Result<Edited, EditError> {
    update_with(file, store, id, draft, |_| {})
}

/// [`update`], with `finish` changing the server after the draft is applied
/// and before it is checked (ADR-0049).
pub fn update_with(
    file: &mut ConfigFile,
    store: &dyn SecretStore,
    id: &ServerId,
    draft: Draft,
    finish: impl FnOnce(&mut ServerConfig),
) -> Result<Edited, EditError> {
    let index = file
        .servers
        .iter()
        .position(|s| &s.id == id)
        .ok_or(EditError::UnknownServer)?;
    let mut server = file.servers[index].clone();
    let (pending, unneeded) = apply(&mut server, draft, store, &file.accounts)?;
    finish(&mut server);
    let before = std::mem::replace(&mut file.servers[index], server);
    let issues = issues_of(file, index);
    if !issues.is_empty() {
        file.servers[index] = before;
        return Err(EditError::Invalid(issues));
    }
    write_store(store, pending)?;
    Ok(Edited {
        id: id.clone(),
        unneeded,
    })
}

/// Take the server `id` out of `file`. With `with_secrets`, every value the
/// store holds under its id is returned for deletion once the file is saved.
pub fn remove(
    file: &mut ConfigFile,
    store: &dyn SecretStore,
    id: &ServerId,
    with_secrets: bool,
) -> Result<Edited, EditError> {
    let before = file.servers.len();
    file.servers.retain(|s| &s.id != id);
    if file.servers.len() == before {
        return Err(EditError::UnknownServer);
    }
    let unneeded = if with_secrets {
        let prefix = format!("{}/", id.as_str());
        store
            .list()?
            .into_iter()
            .filter(|r| r.0.starts_with(&prefix))
            .collect()
    } else {
        Vec::new()
    };
    Ok(Edited {
        id: id.clone(),
        unneeded,
    })
}

/// Delete store values a saved change no longer needs. A failure is logged,
/// not returned: the file is saved, and a value left behind only shows up as
/// an orphan in `mcp-hub-secrets list`.
pub fn forget(store: &dyn SecretStore, unneeded: &[SecretRef]) {
    for reference in unneeded {
        match store.remove(reference) {
            Ok(()) | Err(SecretError::NotSet(_)) => {}
            Err(e) => {
                tracing::warn!(reference = %reference.0, error = %e, "a secret no server needs could not be deleted");
            }
        }
    }
}

/// The values the server holds, as the edit form shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub name: String,
    /// `Some` for a literal that does not look like a credential.
    pub literal: Option<String>,
    pub secret: bool,
    /// For a secret: whether the store holds a value.
    pub set: bool,
    /// A literal that looks like a credential: shown hidden, with the offer
    /// to move it to the store.
    pub credential: bool,
    /// The account the value is linked to (ADR-0061): its user for a
    /// literal, its password for a secret.
    pub account: Option<crate::ids::AccountId>,
}

/// What the edit form starts from: every value by name, a literal's text
/// unless it looks like a credential, a secret only as set or not.
pub fn shown_values(server: &ServerConfig, store: &dyn SecretStore) -> Vec<Shown> {
    let transport = match &server.transport {
        Transport::Stdio(_) => DraftTransport::Stdio {
            command: String::new(),
            args: Vec::new(),
            cwd: None,
        },
        Transport::Http(_) | Transport::Sse(_) => DraftTransport::Http {
            url: String::new(),
            auth: None,
        },
    };
    let held = store.list().unwrap_or_default();
    current_values(server)
        .iter()
        .map(|(name, value)| match value {
            ConfigValue::Literal(literal) => {
                // An account's user is not a credential: it is shown.
                let credential =
                    literal.account.is_none() && looks_like_credential(&transport, name);
                Shown {
                    name: name.clone(),
                    literal: (!credential).then(|| literal.value.clone()),
                    secret: false,
                    set: true,
                    credential,
                    account: literal.account.clone(),
                }
            }
            ConfigValue::Secret(secret) => Shown {
                name: name.clone(),
                literal: None,
                secret: true,
                set: held.contains(&secret.reference),
                credential: false,
                account: secret.reference.account(),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;

    fn draft(alias: &str, values: Vec<DraftValue>) -> Draft {
        Draft {
            alias: alias.into(),
            display_name: None,
            description: None,
            enabled: true,
            start_policy: StartPolicy::Eager,
            transport: DraftTransport::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "some-server".into()],
                cwd: None,
            },
            values,
            hint: None,
            bearer: None,
        }
    }

    fn value(name: &str, value: NewValue) -> DraftValue {
        DraftValue {
            name: name.into(),
            value,
        }
    }

    /// Made up at run time: a literal that looks like a password would be
    /// reported by secret scanners.
    fn made_up() -> String {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).unwrap();
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn env(file: &ConfigFile, name: &str) -> Option<ConfigValue> {
        let Transport::Stdio(stdio) = &file.servers[0].transport else {
            unreachable!()
        };
        stdio.env.get(name).cloned()
    }

    fn remote(auth: Option<DraftAuth>) -> Draft {
        Draft {
            transport: DraftTransport::Http {
                url: "https://mcp.example.com/mcp".into(),
                auth,
            },
            ..draft("far", Vec::new())
        }
    }

    fn auth_of(file: &ConfigFile) -> HttpAuth {
        let Transport::Http(http) = &file.servers[0].transport else {
            unreachable!()
        };
        http.auth.clone()
    }

    #[test]
    fn signing_in_with_oauth_is_switched_on_and_off_in_the_form() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let added = add(
            &mut file,
            &store,
            remote(Some(DraftAuth {
                oauth: true,
                scopes: vec![" mcp:tools ".into(), String::new()],
                client_id: Some(" app-1 ".into()),
            })),
        )
        .unwrap();
        let id = added.id.clone();
        let auth = auth_of(&file);
        assert_eq!(auth.kind, AuthKind::Oauth);
        assert_eq!(auth.token_ref, Some(oauth_ref(&id)));
        assert_eq!(auth.scopes, vec!["mcp:tools".to_owned()]);
        assert_eq!(auth.client_id.as_deref(), Some("app-1"));

        // Left alone, it stays; the sign-in is kept.
        store.set(&oauth_ref(&id), Secret::new("{}")).unwrap();
        let edited = update(&mut file, &store, &id, remote(None)).unwrap();
        assert_eq!(auth_of(&file).kind, AuthKind::Oauth);
        assert!(edited.unneeded.is_empty());

        // Switched off: no auth, and the sign-in is no longer needed.
        let edited = update(&mut file, &store, &id, remote(Some(DraftAuth::default()))).unwrap();
        assert_eq!(auth_of(&file), HttpAuth::default());
        assert_eq!(edited.unneeded, vec![oauth_ref(&id)]);
    }

    #[test]
    fn a_bearer_token_is_replaced_in_the_form_or_kept() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let with = |bearer: Option<NewValue>| Draft {
            bearer,
            ..remote(None)
        };
        let message = |e: EditError| match e {
            EditError::Invalid(issues) => (issues[0].path.clone(), issues[0].message.clone()),
            other => panic!("{other}"),
        };

        // Nothing to keep yet, and the scheme is not typed.
        let e = add(&mut file, &store, with(Some(NewValue::Keep))).unwrap_err();
        assert_eq!(message(e).0, "auth.token");
        let token = made_up();
        let typed = Secret::new(format!("Bearer {token}"));
        let e = add(&mut file, &store, with(Some(NewValue::Secret(typed)))).unwrap_err();
        let (path, text) = message(e);
        assert_eq!(path, "auth.token");
        assert!(!text.contains(&token));
        let both = Draft {
            bearer: Some(NewValue::Secret(Secret::new(made_up()))),
            ..remote(Some(DraftAuth {
                oauth: true,
                ..DraftAuth::default()
            }))
        };
        assert_eq!(
            message(add(&mut file, &store, both).unwrap_err()).0,
            "auth.token"
        );
        assert!(file.servers.is_empty());

        let added = add(
            &mut file,
            &store,
            with(Some(NewValue::Secret(Secret::new(token.clone())))),
        )
        .unwrap();
        let id = added.id;
        assert_eq!(auth_of(&file).kind, AuthKind::Bearer);
        assert_eq!(auth_of(&file).token_ref, Some(bearer_ref(&id)));
        assert_eq!(store.get(&bearer_ref(&id)).unwrap().expose(), token);

        let edited = update(&mut file, &store, &id, with(Some(NewValue::Keep))).unwrap();
        assert!(edited.unneeded.is_empty());
        assert_eq!(store.get(&bearer_ref(&id)).unwrap().expose(), token);

        let fresh = made_up();
        update(
            &mut file,
            &store,
            &id,
            with(Some(NewValue::Secret(Secret::new(fresh.clone())))),
        )
        .unwrap();
        assert_eq!(store.get(&bearer_ref(&id)).unwrap().expose(), fresh);

        // Left out, the form keeps it too.
        update(&mut file, &store, &id, with(None)).unwrap();
        assert_eq!(auth_of(&file).token_ref, Some(bearer_ref(&id)));
    }

    #[test]
    fn a_new_server_keeps_its_secrets_in_the_store_and_only_references_in_the_file() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let token = made_up();
        let added = add(
            &mut file,
            &store,
            draft(
                "sap",
                vec![
                    value("SAP_USER", NewValue::Literal("S0001".into())),
                    value(
                        "SAP_PASSWORD",
                        NewValue::Secret(Secret::new(token.as_str())),
                    ),
                ],
            ),
        )
        .unwrap();
        let reference = reference_for(&added.id, "SAP_PASSWORD");
        assert_eq!(store.get(&reference).unwrap().expose(), token);
        assert!(
            matches!(env(&file, "SAP_PASSWORD"), Some(ConfigValue::Secret(s)) if s.reference == reference)
        );
        assert!(
            matches!(env(&file, "SAP_USER"), Some(ConfigValue::Literal(l)) if l.value == "S0001")
        );
        let written = serde_json::to_string(&file).unwrap();
        assert!(!written.contains(&token));
    }

    #[test]
    fn a_refused_draft_writes_nothing_and_says_where() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        add(&mut file, &store, draft("sap", vec![])).unwrap();
        let before = file.clone();

        let mut twice = draft(
            "sap",
            vec![value(
                "TOKEN",
                NewValue::Secret(Secret::new(made_up().as_str())),
            )],
        );
        twice.transport = DraftTransport::Stdio {
            command: String::new(),
            args: vec![],
            cwd: None,
        };
        let Err(EditError::Invalid(issues)) = add(&mut file, &store, twice) else {
            panic!("saved");
        };
        let paths: Vec<&str> = issues.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"alias"), "{issues:?}");
        assert!(paths.contains(&"transport.command"), "{issues:?}");
        assert_eq!(file, before);
        assert!(store.list().unwrap().is_empty());

        let checked = check(&file, &store, None, draft("hub", vec![])).unwrap();
        assert_eq!(checked.issues[0].path, "alias");
    }

    #[test]
    fn editing_keeps_what_the_form_did_not_touch_and_revises_a_new_secret() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let first = made_up();
        let added = add(
            &mut file,
            &store,
            draft(
                "sap",
                vec![
                    value(
                        "SAP_PASSWORD",
                        NewValue::Secret(Secret::new(first.as_str())),
                    ),
                    value(
                        "OLD_TOKEN",
                        NewValue::Secret(Secret::new(made_up().as_str())),
                    ),
                    value("API_KEY", NewValue::Literal(made_up())),
                ],
            ),
        )
        .unwrap();
        file.servers[0].health.ping_interval_seconds = 7;
        let id = added.id;

        // Keep the password, drop the old token, move the key to the store.
        let edited = update(
            &mut file,
            &store,
            &id,
            draft(
                "sap-dev",
                vec![
                    value("SAP_PASSWORD", NewValue::Keep),
                    value("API_KEY", NewValue::ToSecret),
                ],
            ),
        )
        .unwrap();
        assert_eq!(file.servers[0].alias, "sap-dev");
        assert_eq!(file.servers[0].health.ping_interval_seconds, 7);
        assert_eq!(edited.unneeded, vec![reference_for(&id, "OLD_TOKEN")]);
        assert!(matches!(
            env(&file, "API_KEY"),
            Some(ConfigValue::Secret(_))
        ));
        assert_eq!(
            store
                .get(&reference_for(&id, "SAP_PASSWORD"))
                .unwrap()
                .expose(),
            first
        );

        // The same password again is no change; a new one is.
        update(
            &mut file,
            &store,
            &id,
            draft(
                "sap-dev",
                vec![value(
                    "SAP_PASSWORD",
                    NewValue::Secret(Secret::new(first.as_str())),
                )],
            ),
        )
        .unwrap();
        assert!(
            matches!(env(&file, "SAP_PASSWORD"), Some(ConfigValue::Secret(s)) if s.revision.is_none())
        );
        update(
            &mut file,
            &store,
            &id,
            draft(
                "sap-dev",
                vec![value(
                    "SAP_PASSWORD",
                    NewValue::Secret(Secret::new(made_up().as_str())),
                )],
            ),
        )
        .unwrap();
        assert!(
            matches!(env(&file, "SAP_PASSWORD"), Some(ConfigValue::Secret(s)) if s.revision == Some(2))
        );
    }

    #[test]
    fn removing_takes_its_secrets_only_when_asked() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let added = add(
            &mut file,
            &store,
            draft(
                "sap",
                vec![value(
                    "TOKEN",
                    NewValue::Secret(Secret::new(made_up().as_str())),
                )],
            ),
        )
        .unwrap();
        let mut kept = file.clone();
        assert!(
            remove(&mut kept, &store, &added.id, false)
                .unwrap()
                .unneeded
                .is_empty()
        );
        let gone = remove(&mut file, &store, &added.id, true).unwrap();
        assert_eq!(gone.unneeded, vec![reference_for(&added.id, "TOKEN")]);
        forget(&store, &gone.unneeded);
        assert!(store.list().unwrap().is_empty());
        assert!(file.servers.is_empty());
    }

    #[test]
    fn the_form_sees_names_and_harmless_literals_never_secrets() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let key = made_up();
        add(
            &mut file,
            &store,
            draft(
                "sap",
                vec![
                    value("SAP_HOST", NewValue::Literal("sap.example.com".into())),
                    value("API_KEY", NewValue::Literal(key.clone())),
                    value(
                        "SAP_PASSWORD",
                        NewValue::Secret(Secret::new(made_up().as_str())),
                    ),
                ],
            ),
        )
        .unwrap();
        let shown = shown_values(&file.servers[0], &store);
        let by = |n: &str| shown.iter().find(|s| s.name == n).unwrap().clone();
        assert_eq!(by("SAP_HOST").literal.as_deref(), Some("sap.example.com"));
        assert!(by("API_KEY").credential && by("API_KEY").literal.is_none());
        assert!(by("SAP_PASSWORD").secret && by("SAP_PASSWORD").set);
        assert!(!format!("{shown:?}").contains(&key));
    }
}
