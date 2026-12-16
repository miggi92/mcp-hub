//! Accounts (ADR-0061): a user and a password with a name, which several
//! servers use through linked values. Saving an account writes its user and
//! its password's revision into every value linked to it, so the servers'
//! entries change with it: the supervisor restarts them and lifts their login
//! blocks as for any edit of what a login is made of (ADR-0034).
//!
//! Like `server_admin`, these change a [`ConfigFile`] the caller saves; store
//! writes happen only once the change is known to be valid.

use chrono::Utc;

use crate::config::{
    Account, ConfigFile, ConfigValue, Extra, Issue, LiteralValue, SecretRef, SecretValue,
    ServerConfig, Transport, validate,
};
use crate::ids::{AccountId, ServerId};
use crate::secrets::{Secret, SecretStore};
use crate::server_admin::EditError;

/// Which half of an account a value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountField {
    User,
    Password,
}

/// The value an env variable or header holds when it is linked to `field`
/// of `account`.
pub fn linked_value(account: &Account, field: AccountField) -> ConfigValue {
    match field {
        AccountField::User => ConfigValue::Literal(LiteralValue {
            value: account.user.clone(),
            account: Some(account.id.clone()),
            extra: Extra::new(),
        }),
        AccountField::Password => ConfigValue::Secret(SecretValue {
            reference: account.password_ref(),
            revision: account.revision,
            extra: Extra::new(),
        }),
    }
}

/// Which half of `account` `value` is linked to, if any.
pub fn field_of(value: &ConfigValue) -> Option<(AccountId, AccountField)> {
    match value {
        ConfigValue::Literal(literal) => literal.account.clone().map(|id| (id, AccountField::User)),
        ConfigValue::Secret(secret) => secret
            .reference
            .account()
            .map(|id| (id, AccountField::Password)),
    }
}

fn values(server: &ServerConfig) -> &std::collections::BTreeMap<String, ConfigValue> {
    match &server.transport {
        Transport::Stdio(stdio) => &stdio.env,
        Transport::Http(http) | Transport::Sse(http) => &http.headers,
    }
}

fn values_mut(server: &mut ServerConfig) -> &mut std::collections::BTreeMap<String, ConfigValue> {
    match &mut server.transport {
        Transport::Stdio(stdio) => &mut stdio.env,
        Transport::Http(http) | Transport::Sse(http) => &mut http.headers,
    }
}

/// Whether `server` has a value linked to the account `id`.
pub fn uses(server: &ServerConfig, id: &AccountId) -> bool {
    values(server)
        .values()
        .any(|v| field_of(v).is_some_and(|(account, _)| &account == id))
}

/// The servers that use the account `id`, in file order.
pub fn users<'a>(file: &'a ConfigFile, id: &AccountId) -> Vec<&'a ServerConfig> {
    file.servers.iter().filter(|s| uses(s, id)).collect()
}

/// What a new account is made of.
#[derive(Debug)]
pub struct NewAccount {
    pub name: String,
    pub kind: Option<String>,
    pub user: String,
    pub password: Secret,
}

/// What saving an account changes; `None` leaves that part as it is.
#[derive(Debug, Default)]
pub struct AccountChange {
    pub name: Option<String>,
    pub user: Option<String>,
    pub password: Option<Secret>,
}

fn invalid(path: &str, message: &str) -> EditError {
    EditError::Invalid(vec![Issue {
        path: path.into(),
        message: message.into(),
    }])
}

/// The issues about the account at `index`, with paths relative to it.
fn issues_of(file: &ConfigFile, index: usize) -> Vec<Issue> {
    let prefix = format!("accounts[{index}].");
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

/// Add an account to `file` and its password to `store`. `file` is left for
/// the caller to save.
pub fn create(
    file: &mut ConfigFile,
    store: &dyn SecretStore,
    new: NewAccount,
) -> Result<AccountId, EditError> {
    if new.password.expose().is_empty() {
        return Err(invalid("password", "cannot be empty"));
    }
    let id = AccountId::generate().map_err(|e| invalid("id", &e.to_string()))?;
    let now = Utc::now();
    file.accounts.push(Account {
        id: id.clone(),
        name: new.name.trim().to_owned(),
        kind: new
            .kind
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty()),
        user: new.user.trim().to_owned(),
        revision: None,
        created_at: now,
        updated_at: now,
        extra: Extra::new(),
    });
    let issues = issues_of(file, file.accounts.len() - 1);
    if !issues.is_empty() {
        file.accounts.pop();
        return Err(EditError::Invalid(issues));
    }
    store.set(&Account::password_ref_of(&id), new.password)?;
    Ok(id)
}

/// Change the account `id`, and every value linked to it. Returns the
/// servers whose entry changed: they restart, and their login blocks are
/// lifted (ADR-0061). The same user and password change no server.
pub fn update(
    file: &mut ConfigFile,
    store: &dyn SecretStore,
    id: &AccountId,
    change: AccountChange,
) -> Result<Vec<ServerId>, EditError> {
    let index = file
        .accounts
        .iter()
        .position(|a| &a.id == id)
        .ok_or(EditError::UnknownAccount)?;
    let before = file.accounts[index].clone();
    let mut account = before.clone();
    if let Some(name) = change.name {
        account.name = name.trim().to_owned();
    }
    if let Some(user) = change.user {
        account.user = user.trim().to_owned();
    }
    let new_password = match change.password {
        Some(password) if password.expose().is_empty() => {
            return Err(invalid("password", "cannot be empty"));
        }
        Some(password) => {
            let same = store
                .get(&account.password_ref())
                .is_ok_and(|stored| stored.expose() == password.expose());
            if same {
                None
            } else {
                account.revision = Some(account.revision.unwrap_or(1).saturating_add(1));
                Some(password)
            }
        }
        None => None,
    };
    if account == before {
        return Ok(Vec::new());
    }
    account.updated_at = Utc::now();
    file.accounts[index] = account.clone();
    let issues = issues_of(file, index);
    if !issues.is_empty() {
        file.accounts[index] = before;
        return Err(EditError::Invalid(issues));
    }

    let mut changed = Vec::new();
    for server in &mut file.servers {
        let mut touched = false;
        for value in values_mut(server).values_mut() {
            let Some((account_id, field)) = field_of(value) else {
                continue;
            };
            if &account_id != id {
                continue;
            }
            let linked = linked_value(&account, field);
            if *value != linked {
                *value = linked;
                touched = true;
            }
        }
        if touched {
            server.updated_at = account.updated_at;
            changed.push(server.id.clone());
        }
    }
    if let Some(password) = new_password {
        store.set(&account.password_ref(), password)?;
    }
    Ok(changed)
}

/// Take the account `id` out of `file`. Refused while a server uses it.
/// Returns its password's reference, to delete from the store once the file
/// is saved.
pub fn delete(file: &mut ConfigFile, id: &AccountId) -> Result<SecretRef, EditError> {
    let users: Vec<String> = users(file, id).iter().map(|s| s.alias.clone()).collect();
    if !users.is_empty() {
        return Err(EditError::AccountInUse(users));
    }
    let before = file.accounts.len();
    file.accounts.retain(|a| &a.id != id);
    if file.accounts.len() == before {
        return Err(EditError::UnknownAccount);
    }
    Ok(Account::password_ref_of(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StdioTransport;
    use crate::secrets::MemoryStore;
    use std::collections::BTreeMap;

    /// Made up at run time: a literal that looks like a password would be
    /// reported by secret scanners.
    fn made_up() -> String {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).unwrap();
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn server(alias: &str, env: BTreeMap<String, ConfigValue>) -> ServerConfig {
        ServerConfig::new(
            alias,
            Transport::Stdio(StdioTransport {
                command: "npx".into(),
                args: vec!["-y".into(), "some-server".into()],
                cwd: None,
                env,
                extra: Extra::new(),
            }),
            Utc::now(),
        )
        .unwrap()
    }

    fn sap(file: &mut ConfigFile, store: &MemoryStore) -> AccountId {
        create(
            file,
            store,
            NewAccount {
                name: "SAP".into(),
                kind: Some("sap-id".into()),
                user: "S0012345678".into(),
                password: Secret::new(made_up()),
            },
        )
        .unwrap()
    }

    fn linked(file: &ConfigFile, id: &AccountId, alias: &str) -> ServerConfig {
        let account = file.account(id).unwrap();
        server(
            alias,
            BTreeMap::from([
                (
                    "SAP_USERNAME".into(),
                    linked_value(account, AccountField::User),
                ),
                (
                    "SAP_PASSWORD".into(),
                    linked_value(account, AccountField::Password),
                ),
                ("HEADFUL".into(), ConfigValue::literal("false")),
            ]),
        )
    }

    #[test]
    fn a_new_password_changes_every_linked_server_and_no_other() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let id = sap(&mut file, &store);
        file.servers.push(linked(&file, &id, "sap-notes"));
        file.servers.push(linked(&file, &id, "sap-apihub"));
        file.servers.push(server(
            "files",
            BTreeMap::from([("X".into(), ConfigValue::literal("y"))]),
        ));
        assert!(validate(&file).is_empty(), "{:?}", validate(&file));

        let password = Secret::new(made_up());
        let changed = update(
            &mut file,
            &store,
            &id,
            AccountChange {
                password: Some(Secret::new(password.expose().to_owned())),
                ..AccountChange::default()
            },
        )
        .unwrap();
        assert_eq!(
            changed,
            vec![file.servers[0].id.clone(), file.servers[1].id.clone()]
        );
        let account = file.account(&id).unwrap().clone();
        assert_eq!(account.revision, Some(2));
        assert_eq!(
            store.get(&account.password_ref()).unwrap().expose(),
            password.expose()
        );
        for server in &file.servers[..2] {
            assert_eq!(
                values(server)["SAP_PASSWORD"],
                linked_value(&account, AccountField::Password)
            );
        }

        // The same password again changes nothing, so no block is lifted.
        let again = update(
            &mut file,
            &store,
            &id,
            AccountChange {
                password: Some(password),
                ..AccountChange::default()
            },
        )
        .unwrap();
        assert!(again.is_empty());
        assert_eq!(file.account(&id).unwrap().revision, Some(2));
    }

    #[test]
    fn a_new_user_is_written_into_each_linked_value() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let id = sap(&mut file, &store);
        file.servers.push(linked(&file, &id, "sap-notes"));
        let changed = update(
            &mut file,
            &store,
            &id,
            AccountChange {
                user: Some(" S0099999999 ".into()),
                ..AccountChange::default()
            },
        )
        .unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(
            values(&file.servers[0])["SAP_USERNAME"],
            ConfigValue::Literal(LiteralValue {
                value: "S0099999999".into(),
                account: Some(id.clone()),
                extra: Extra::new(),
            })
        );
        // A new name alone changes no server.
        let renamed = update(
            &mut file,
            &store,
            &id,
            AccountChange {
                name: Some("SAP Universal ID".into()),
                ..AccountChange::default()
            },
        )
        .unwrap();
        assert!(renamed.is_empty());
        assert_eq!(file.account(&id).unwrap().name, "SAP Universal ID");
    }

    #[test]
    fn an_account_in_use_is_not_deleted() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let id = sap(&mut file, &store);
        file.servers.push(linked(&file, &id, "sap-notes"));
        match delete(&mut file, &id) {
            Err(EditError::AccountInUse(aliases)) => assert_eq!(aliases, ["sap-notes"]),
            other => panic!("{other:?}"),
        }
        file.servers.clear();
        assert_eq!(
            delete(&mut file, &id).unwrap(),
            Account::password_ref_of(&id)
        );
        assert!(file.accounts.is_empty());
    }

    #[test]
    fn an_account_needs_a_name_a_user_and_a_password() {
        let store = MemoryStore::default();
        let mut file = ConfigFile::default();
        let refused = create(
            &mut file,
            &store,
            NewAccount {
                name: " ".into(),
                kind: Some("SAP ID".into()),
                user: String::new(),
                password: Secret::new(made_up()),
            },
        );
        let Err(EditError::Invalid(issues)) = refused else {
            panic!("{refused:?}")
        };
        let paths: Vec<&str> = issues.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, ["name", "user", "kind"]);
        assert!(file.accounts.is_empty());
        assert!(store.list().unwrap().is_empty());

        let empty = create(
            &mut file,
            &store,
            NewAccount {
                name: "SAP".into(),
                kind: None,
                user: "S0012345678".into(),
                password: Secret::new(String::new()),
            },
        );
        assert!(matches!(empty, Err(EditError::Invalid(_))));
    }
}
