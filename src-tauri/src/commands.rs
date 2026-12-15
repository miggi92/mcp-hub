//! The commands the WebView calls (BACKEND.md §3). Each checks its input,
//! calls into the core and maps the result; none decides anything itself.

use hub_core::host::{EditError, Host, SignInError};
use hub_core::ids::ServerId;
use hub_core::registry::ServerView;
use hub_core::secrets::{Secret, SecretError, SecretStore, StoreStatus};
use tauri::State;

use crate::dto::{
    Capabilities, CommandError, ErrorCode, HubInfo, SecretBackend, SecretsStatus, ServerDetail,
    ServerSummary, SignInStarted, StoreState,
};
use crate::servers;
use crate::shell::Shell;

pub(crate) type Answer<T> = Result<T, CommandError>;

pub(crate) fn server_id(id: &str) -> Answer<ServerId> {
    ServerId::parse(id).map_err(|e| {
        CommandError::new(
            ErrorCode::NotFound,
            format!("{id:?} is not a server id: {e}"),
        )
    })
}

fn view(host: &Host, id: &ServerId) -> Answer<ServerView> {
    host.registry()
        .get(id)
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "there is no such server"))
}

pub(crate) fn secret_error(e: SecretError) -> CommandError {
    match e {
        SecretError::WrongPassword => CommandError::new(
            ErrorCode::WrongPassword,
            "that is not the vault's master password",
        ),
        other => CommandError::new(ErrorCode::Secret, "the secret store refused")
            .with_detail(other.to_string()),
    }
}

#[tauri::command]
pub fn hub_runtime_info(shell: State<'_, Shell>) -> HubInfo {
    shell.info()
}

#[tauri::command]
pub async fn servers_list(shell: State<'_, Shell>) -> Answer<Vec<ServerSummary>> {
    shell
        .with_host(async |host| {
            let registry = host.registry();
            Ok(registry
                .snapshot()
                .iter()
                .map(|view| servers::summary(view, registry))
                .collect())
        })
        .await
}

#[tauri::command]
pub async fn servers_get(shell: State<'_, Shell>, id: String) -> Answer<ServerDetail> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| Ok(servers::detail(&view(host, &id)?, host.registry())))
        .await
}

#[tauri::command]
pub async fn servers_capabilities(shell: State<'_, Shell>, id: String) -> Answer<Capabilities> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            view(host, &id)?;
            let session = host.registry().session(&id).ok_or_else(|| {
                CommandError::new(ErrorCode::NotRunning, "the server is not running")
            })?;
            Ok(servers::capabilities(&session))
        })
        .await
}

/// The server's stderr as kept: the last lines, masked at capture. New ones
/// arrive as `server:log`.
#[tauri::command]
pub async fn servers_logs(shell: State<'_, Shell>, id: String) -> Answer<Vec<String>> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            view(host, &id)?;
            Ok(host
                .registry()
                .stderr(&id)
                .map(|tail| tail.last(hub_core::registry::StderrTail::LINES))
                .unwrap_or_default())
        })
        .await
}

#[tauri::command]
pub async fn servers_set_enabled(shell: State<'_, Shell>, id: String, enabled: bool) -> Answer<()> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            host.set_enabled(&id, enabled).await.map_err(|e| match e {
                EditError::UnknownServer => {
                    CommandError::new(ErrorCode::NotFound, "there is no such server")
                }
                other => CommandError::new(ErrorCode::Config, "config.json was not changed")
                    .with_detail(other.to_string()),
            })
        })
        .await
}

#[tauri::command]
pub async fn servers_restart(shell: State<'_, Shell>, id: String) -> Answer<()> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            view(host, &id)?;
            if host.supervisor().restart(&id).await {
                Ok(())
            } else {
                Err(CommandError::new(
                    ErrorCode::Refused,
                    "a disabled server, or one blocked after a failed login, is not restarted",
                ))
            }
        })
        .await
}

/// "Try again" for a server blocked after a failed login: one more attempt,
/// spent on purpose (ADR-0034).
#[tauri::command]
pub async fn servers_clear_auth_block(shell: State<'_, Shell>, id: String) -> Answer<()> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            view(host, &id)?;
            if host.supervisor().try_again(&id).await {
                Ok(())
            } else {
                Err(CommandError::new(
                    ErrorCode::Refused,
                    "the server is not blocked, or it is disabled",
                ))
            }
        })
        .await
}

/// Sign a server in with OAuth (ADR-0055). The authorization address opens
/// in the person's own browser, never in the WebView: they must see the
/// address bar. The outcome arrives with the server's state.
#[tauri::command]
pub async fn servers_sign_in(shell: State<'_, Shell>, id: String) -> Answer<SignInStarted> {
    let id = server_id(&id)?;
    let auth_url = shell
        .with_host(async |host| {
            host.begin_sign_in(&id).await.map_err(|e| match e {
                SignInError::UnknownServer => {
                    CommandError::new(ErrorCode::NotFound, "there is no such server")
                }
                SignInError::NotOAuth(why) => CommandError::new(ErrorCode::Refused, why),
                SignInError::StoreClosed => CommandError::new(ErrorCode::Secret, e.to_string()),
                SignInError::Failed(why) => {
                    CommandError::new(ErrorCode::SignIn, "signing in could not start")
                        .with_detail(why)
                }
            })
        })
        .await?;
    // The core gave an https address, or http on this machine for a server
    // that runs here.
    let opened = match tauri_plugin_opener::open_url(&auth_url, None::<&str>) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(error = %e, "the browser could not be opened; the address is shown to copy");
            false
        }
    };
    Ok(SignInStarted { auth_url, opened })
}

/// Stop a sign-in under way. False if there was none.
#[tauri::command]
pub async fn servers_sign_in_cancel(shell: State<'_, Shell>, id: String) -> Answer<bool> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| Ok(host.cancel_sign_in(&id)))
        .await
}

fn secrets_status_of(host: &Host) -> SecretsStatus {
    let state = match host.secrets().status() {
        StoreStatus::Unlocked => StoreState::Unlocked,
        StoreStatus::Locked => StoreState::Locked,
        StoreStatus::Unavailable => StoreState::Unavailable,
    };
    match host.vault() {
        Some(vault) => SecretsStatus {
            backend: SecretBackend::FileVault,
            state,
            vault_exists: vault.exists(),
            vault_path: Some(vault.path().display().to_string()),
        },
        None => {
            // Where a vault would go: moving to it opens this one if it is
            // already there, or creates it.
            let vault = host
                .config_file()
                .parent()
                .map(hub_core::vault::FileVaultStore::for_hub);
            SecretsStatus {
                backend: SecretBackend::Keychain,
                state,
                vault_exists: vault.as_ref().is_some_and(|v| v.exists()),
                vault_path: vault.map(|v| v.path().display().to_string()),
            }
        }
    }
}

#[tauri::command]
pub async fn secrets_status(shell: State<'_, Shell>) -> Answer<SecretsStatus> {
    shell
        .with_host(async |host| Ok(secrets_status_of(host)))
        .await
}

/// Unlock the file vault, or create it with `password` when there is none
/// yet (ADR-0039). The password is used and dropped, never logged.
#[tauri::command]
pub async fn secrets_unlock(shell: State<'_, Shell>, password: String) -> Answer<SecretsStatus> {
    let password = Secret::new(password);
    shell
        .with_host(async |host| {
            let vault = host.vault().ok_or_else(|| {
                CommandError::new(
                    ErrorCode::Refused,
                    "the OS keychain is in use; there is no vault to unlock",
                )
            })?;
            if password.expose().is_empty() {
                return Err(CommandError::new(
                    ErrorCode::Refused,
                    "the master password must not be empty",
                ));
            }
            if vault.exists() {
                vault.unlock(&password).map_err(secret_error)?;
            } else {
                vault.create(&password).map_err(secret_error)?;
            }
            Ok(secrets_status_of(host))
        })
        .await
}
