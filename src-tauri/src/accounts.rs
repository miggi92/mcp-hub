//! Accounts (ADR-0061): a user and a password several servers use. A
//! password the person types goes straight to the secret store; none comes
//! back, only whether the store holds it.

use hub_core::accounts::{self, AccountChange};
use hub_core::catalog;
use hub_core::ids::AccountId;
use hub_core::secrets::Secret;
use tauri::State;

use crate::commands::Answer;
use crate::dto::{
    AccountField, AccountPatch, AccountUse, AccountView, CommandError, ErrorCode, NewAccount,
};
use crate::edit::edit_error;
use crate::shell::Shell;

pub(crate) fn account_id(id: &str) -> Answer<AccountId> {
    AccountId::parse(id).map_err(|e| {
        CommandError::new(
            ErrorCode::NotFound,
            format!("{id:?} is not an account id: {e}"),
        )
    })
}

pub(crate) fn field(field: AccountField) -> accounts::AccountField {
    match field {
        AccountField::User => accounts::AccountField::User,
        AccountField::Password => accounts::AccountField::Password,
    }
}

pub(crate) fn account_use(account: AccountUse) -> Answer<catalog::AccountUse> {
    Ok(match account {
        AccountUse::Existing { id } => catalog::AccountUse::Existing(account_id(&id)?),
        AccountUse::New { name } => catalog::AccountUse::New { name },
    })
}

/// Every account, with the servers that use it.
#[tauri::command]
pub async fn accounts_list(shell: State<'_, Shell>) -> Answer<Vec<AccountView>> {
    shell
        .with_host(async |host| {
            Ok(host
                .accounts()
                .map_err(edit_error)?
                .into_iter()
                .map(|v| AccountView {
                    id: v.account.id.to_string(),
                    name: v.account.name,
                    kind: v.account.kind,
                    user: v.account.user,
                    password_set: v.password_set,
                    used_by: v.used_by,
                    updated_at: v.account.updated_at.to_rfc3339(),
                })
                .collect())
        })
        .await
}

/// Add an account: its id.
#[tauri::command]
pub async fn accounts_create(shell: State<'_, Shell>, account: NewAccount) -> Answer<String> {
    shell
        .with_host(async |host| {
            host.create_account(accounts::NewAccount {
                name: account.name,
                kind: account.kind,
                user: account.user,
                password: Secret::new(account.password),
            })
            .await
            .map(|id| id.to_string())
            .map_err(edit_error)
        })
        .await
}

/// Change an account: how many servers restart with it.
#[tauri::command]
pub async fn accounts_update(
    shell: State<'_, Shell>,
    id: String,
    patch: AccountPatch,
) -> Answer<u32> {
    let id = account_id(&id)?;
    shell
        .with_host(async |host| {
            host.update_account(
                &id,
                AccountChange {
                    name: patch.name,
                    user: patch.user,
                    password: patch.password.map(Secret::new),
                },
            )
            .await
            .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
            .map_err(edit_error)
        })
        .await
}

/// Delete an account no server uses, and its password.
#[tauri::command]
pub async fn accounts_delete(shell: State<'_, Shell>, id: String) -> Answer<()> {
    let id = account_id(&id)?;
    shell
        .with_host(async |host| host.delete_account(&id).await.map_err(edit_error))
        .await
}
