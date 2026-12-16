//! A rendered template as a server (ADR-0047): the add form's draft for what
//! the form covers, and the rest set on the server before it is checked.

use super::{Entry, Rendered, RenderedTransport, RenderedValue};
use crate::config::{Issue, Origin, ServerConfig};
use crate::secrets::Secret;
use crate::server_admin::{Draft, DraftTransport, DraftValue, NewValue};

/// The draft the add form would send, each secret by value.
pub(crate) fn draft(rendered: &Rendered) -> Draft {
    let values = rendered
        .values
        .iter()
        .map(|(name, value)| DraftValue {
            name: name.clone(),
            value: match value {
                RenderedValue::Literal(text) => NewValue::Literal(text.clone()),
                // A kept secret has no value here: the stored one stays.
                RenderedValue::Secret { parameter } => match rendered.secrets.get(parameter) {
                    Some(secret) => NewValue::Secret(Secret::new(secret.expose().to_owned())),
                    None => NewValue::Keep,
                },
            },
        })
        .collect();
    Draft {
        alias: rendered.alias.clone(),
        display_name: None,
        description: None,
        enabled: true,
        start_policy: rendered.start_policy,
        transport: match &rendered.transport {
            RenderedTransport::Stdio { command, args, cwd } => DraftTransport::Stdio {
                command: command.clone(),
                args: args.clone(),
                cwd: cwd.as_ref().map(Into::into),
            },
            RenderedTransport::Http { url } => DraftTransport::Http {
                url: url.clone(),
                auth: None,
            },
        },
        values,
        hint: None,
    }
}

/// What the form does not cover: the probe and hint, the login policy, the
/// timeouts, and where the server came from.
pub(crate) fn finish(server: &mut ServerConfig, rendered: &Rendered, entry: &Entry) {
    server.reachability = rendered.reachability.clone();
    server.auth = rendered.auth.clone();
    if let Some(ms) = rendered.call_timeout_ms {
        server.limits.call_timeout_ms = Some(ms);
    }
    if let Some(ms) = rendered.start_timeout_ms {
        server.limits.start_timeout_ms = ms;
    }
    server.origin = Some(Origin {
        template_id: entry.template.id.clone(),
        template_version: entry.template.version.clone(),
        source_id: entry.source_id.clone(),
        parameters: rendered.parameters.clone(),
        ignored_version: None,
        extra: Default::default(),
    });
}

/// The alias problem, if `alias` is taken: under the alias parameter, with
/// the next free one.
pub(crate) fn alias_taken(entry: &Entry, alias: &str, next: &str) -> Issue {
    Issue {
        path: entry
            .template
            .alias_parameter()
            .map_or_else(|| "alias".to_owned(), |p| p.key.clone()),
        message: format!("{alias} is taken; {next} is free"),
    }
}

/// How an install uses an account (ADR-0061).
#[derive(Debug, Clone)]
pub enum AccountUse {
    /// An account `config.json` holds: its user goes in for the entry's user
    /// parameter, and its password is not asked for.
    Existing(crate::ids::AccountId),
    /// The user and password the form was given become a new account with
    /// this name.
    New { name: String },
}

/// The entry's account, or why `account` cannot be used with it.
fn named_account(entry: &Entry) -> Result<&super::TemplateAccount, Vec<Issue>> {
    entry.template.account.as_ref().ok_or_else(|| {
        vec![Issue {
            path: "account".into(),
            message: "this entry names no account".into(),
        }]
    })
}

/// Render `entry` with `values` for an install that uses `account`: with an
/// existing account its user is filled in, and its password parameter is
/// left to the link.
pub(crate) fn render_for(
    entry: &Entry,
    values: &serde_json::Map<String, serde_json::Value>,
    account: Option<(&AccountUse, &[crate::config::Account])>,
) -> Result<Rendered, Vec<Issue>> {
    match account {
        None | Some((AccountUse::New { .. }, _)) => {
            if account.is_some() {
                named_account(entry)?;
            }
            super::render(&entry.template, values)
        }
        Some((AccountUse::Existing(id), accounts)) => {
            let named = named_account(entry)?;
            let Some(account) = accounts.iter().find(|a| &a.id == id) else {
                return Err(vec![Issue {
                    path: "account".into(),
                    message: "there is no such account".into(),
                }]);
            };
            let mut values = values.clone();
            values.insert(
                named.user.clone(),
                serde_json::Value::String(account.user.clone()),
            );
            values.remove(&named.password);
            let kept = std::collections::BTreeSet::from([named.password.clone()]);
            super::render_keeping(&entry.template, &values, &kept)
        }
    }
}

/// Link the values that are exactly the entry's user or password parameter
/// to the account `id`.
pub(crate) fn link(draft: &mut Draft, entry: &Entry, id: &crate::ids::AccountId) {
    for value in &mut draft.values {
        if let Some(field) = entry.template.account_field(&value.name) {
            value.value = NewValue::Account {
                account: id.clone(),
                field,
            };
        }
    }
}

/// For a template update (ADR-0049): a value the server has linked to an
/// account stays linked where the template still takes it from the
/// account's parameter.
pub(crate) fn keep_links(draft: &mut Draft, entry: &Entry, server: &ServerConfig) {
    let current = match &server.transport {
        crate::config::Transport::Stdio(stdio) => &stdio.env,
        crate::config::Transport::Http(http) | crate::config::Transport::Sse(http) => &http.headers,
    };
    for value in &mut draft.values {
        let linked = current
            .get(&value.name)
            .and_then(crate::config::ConfigValue::account)
            .is_some();
        if linked && entry.template.account_field(&value.name).is_some() {
            value.value = NewValue::Keep;
        }
    }
}

/// The user and password `rendered` was given, for a new account.
pub(crate) fn new_account(
    entry: &Entry,
    rendered: &Rendered,
    name: &str,
) -> Result<crate::accounts::NewAccount, Vec<Issue>> {
    let named = named_account(entry)?;
    let user = rendered
        .parameters
        .get(&named.user)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(password) = rendered.secrets.get(&named.password) else {
        return Err(vec![Issue {
            path: named.password.clone(),
            message: "a new account needs its password".into(),
        }]);
    };
    Ok(crate::accounts::NewAccount {
        name: name.to_owned(),
        kind: Some(named.kind.clone()),
        user,
        password: Secret::new(password.expose().to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{self, AccountField};
    use crate::catalog::{Catalog, OFFICIAL};
    use crate::config::{ConfigFile, ConfigValue, Transport};
    use crate::secrets::{MemoryStore, SecretStore};
    use crate::server_admin;
    use serde_json::json;

    fn notes() -> &'static Entry {
        Catalog::bundled().find(OFFICIAL, "sap-notes").unwrap()
    }

    fn env(file: &ConfigFile, name: &str) -> ConfigValue {
        let Transport::Stdio(stdio) = &file.servers[0].transport else {
            unreachable!()
        };
        stdio.env[name].clone()
    }

    fn with_account(store: &MemoryStore) -> (ConfigFile, crate::ids::AccountId) {
        let mut file = ConfigFile::default();
        let id = accounts::create(
            &mut file,
            store,
            accounts::NewAccount {
                name: "SAP".into(),
                kind: Some("sap-id".into()),
                user: "S0012345678".into(),
                password: Secret::new(crate::ids::fresh_ulid().unwrap()),
            },
        )
        .unwrap();
        (file, id)
    }

    #[test]
    fn the_sap_entries_name_their_account() {
        let named = notes().template.account.as_ref().unwrap();
        assert_eq!(named.kind, "sap-id");
        assert_eq!(
            notes().template.account_field("SAP_USERNAME"),
            Some(AccountField::User)
        );
        assert_eq!(
            notes().template.account_field("SAP_PASSWORD"),
            Some(AccountField::Password)
        );
        assert_eq!(notes().template.account_field("HEADFUL"), None);
    }

    #[test]
    fn an_install_with_an_account_links_its_user_and_password() {
        let store = MemoryStore::default();
        let (mut file, id) = with_account(&store);
        let values = json!({ "headful": false }).as_object().unwrap().clone();
        let using = AccountUse::Existing(id.clone());
        let rendered =
            render_for(notes(), &values, Some((&using, file.accounts.as_slice()))).unwrap();
        let mut draft = draft(&rendered);
        link(&mut draft, notes(), &id);
        server_admin::add_with(&mut file, &store, draft, |s| {
            finish(s, &rendered, notes());
        })
        .unwrap();
        let account = file.account(&id).unwrap();
        assert_eq!(
            env(&file, "SAP_USERNAME"),
            accounts::linked_value(account, AccountField::User)
        );
        assert_eq!(
            env(&file, "SAP_PASSWORD"),
            accounts::linked_value(account, AccountField::Password)
        );
        assert_eq!(env(&file, "HEADFUL"), ConfigValue::literal("false"));
        assert!(crate::config::validate(&file).is_empty());
        // The server holds no password of its own.
        assert_eq!(store.list().unwrap(), vec![account.password_ref()]);

        // A template update keeps both linked.
        let server = file.servers[0].clone();
        let kept = super::super::update::kept_secrets(&notes().template, &server);
        let again = super::super::render_keeping(
            &notes().template,
            &json!({ "username": "S0012345678", "headful": true })
                .as_object()
                .unwrap()
                .clone(),
            &kept,
        )
        .unwrap();
        let mut update = draft_for_update(&again, &server);
        keep_links(&mut update, notes(), &server);
        server_admin::update(&mut file, &store, &server.id, update).unwrap();
        assert_eq!(env(&file, "SAP_USERNAME").account(), Some(id.clone()));
        assert_eq!(env(&file, "SAP_PASSWORD").account(), Some(id));
        assert_eq!(env(&file, "HEADFUL"), ConfigValue::literal("true"));
    }

    fn draft_for_update(rendered: &Rendered, server: &ServerConfig) -> Draft {
        let mut d = draft(rendered);
        d.start_policy = server.start_policy;
        d
    }

    #[test]
    fn a_new_account_takes_the_user_and_password_given() {
        let secret = crate::ids::fresh_ulid().unwrap();
        let values = json!({ "username": "S0012345678", "password": secret })
            .as_object()
            .unwrap()
            .clone();
        let using = AccountUse::New { name: "SAP".into() };
        let rendered = render_for(notes(), &values, Some((&using, &[]))).unwrap();
        let new = new_account(notes(), &rendered, "SAP").unwrap();
        assert_eq!(new.user, "S0012345678");
        assert_eq!(new.kind.as_deref(), Some("sap-id"));
        assert_eq!(new.password.expose(), secret);
    }
}
