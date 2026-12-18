//! The commands that change things (M4.3): adding, editing and removing a
//! server, the settings, and moving the secrets to another backend. Values
//! the person types for a secret go straight to the store; none comes back.

use hub_core::config::{self, ServerConfig, Settings, Transport};
use hub_core::host::{EditError, Host, MigrateError};
use hub_core::ids::ServerId;
use hub_core::redact::{Redactor, credential_literals};
use hub_core::secrets::{Secret, SecretError, SecretStore};
use hub_core::secrets_admin::AdminError;
use hub_core::server_admin::{self, Checked, Draft};
use tauri::{AppHandle, State};

use crate::commands::{Answer, secret_error, server_id};
use crate::dto::{
    AuthKind, CaptureLevel, CommandError, DraftCheck, DraftTransport, ErrorCode, FieldIssue,
    FormAuth, FormTransport, FormValue, Migration, NotificationsView, SecretBackend, ServerDraft,
    ServerForm, SettingsPatch, SettingsView, StartPolicy, ValueInput,
};
use crate::servers::shown_url;
use crate::shell::Shell;

pub(crate) fn edit_error(e: EditError) -> CommandError {
    match e {
        EditError::UnknownServer => {
            CommandError::new(ErrorCode::NotFound, "there is no such server")
        }
        EditError::UnknownAccount => {
            CommandError::new(ErrorCode::NotFound, "there is no such account")
        }
        EditError::AccountInUse(aliases) => CommandError::new(
            ErrorCode::Invalid,
            "the account is used by a server, so it cannot be deleted",
        )
        .with_detail(aliases.join(", ")),
        EditError::Invalid(issues) => {
            CommandError::new(ErrorCode::Invalid, "the server cannot be saved like this")
                .with_detail(
                    issues
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
        }
        EditError::Secret(e) => secret_error(e),
        other => CommandError::new(ErrorCode::Config, "config.json was not changed")
            .with_detail(other.to_string()),
    }
}

fn start_policy(policy: StartPolicy) -> config::StartPolicy {
    match policy {
        StartPolicy::Eager => config::StartPolicy::Eager,
        StartPolicy::Lazy => config::StartPolicy::Lazy,
        StartPolicy::Manual => config::StartPolicy::Manual,
    }
}

pub(crate) fn start_policy_dto(policy: config::StartPolicy) -> StartPolicy {
    match policy {
        config::StartPolicy::Eager => StartPolicy::Eager,
        config::StartPolicy::Lazy => StartPolicy::Lazy,
        config::StartPolicy::Manual => StartPolicy::Manual,
    }
}

fn backend(backend: SecretBackend) -> config::SecretBackend {
    match backend {
        SecretBackend::Keychain => config::SecretBackend::Keychain,
        SecretBackend::FileVault => config::SecretBackend::FileVault,
    }
}

fn backend_dto(backend: config::SecretBackend) -> SecretBackend {
    match backend {
        config::SecretBackend::Keychain => SecretBackend::Keychain,
        config::SecretBackend::FileVault => SecretBackend::FileVault,
    }
}

pub(crate) fn capture(level: CaptureLevel) -> config::CaptureLevel {
    match level {
        CaptureLevel::Off => config::CaptureLevel::Off,
        CaptureLevel::Summary => config::CaptureLevel::Summary,
        CaptureLevel::Full => config::CaptureLevel::Full,
        CaptureLevel::Trace => config::CaptureLevel::Trace,
    }
}

pub(crate) fn capture_dto(level: config::CaptureLevel) -> CaptureLevel {
    match level {
        config::CaptureLevel::Off => CaptureLevel::Off,
        config::CaptureLevel::Summary => CaptureLevel::Summary,
        config::CaptureLevel::Full => CaptureLevel::Full,
        config::CaptureLevel::Trace => CaptureLevel::Trace,
    }
}

fn not_empty(text: Option<String>) -> Option<String> {
    text.filter(|t| !t.trim().is_empty())
}

/// The core's draft. Arguments or a URL left `null` are taken from
/// `current`, the server being edited.
fn draft(input: ServerDraft, current: Option<&ServerConfig>) -> Answer<Draft> {
    let transport = match input.transport {
        DraftTransport::Stdio { command, args, cwd } => {
            let args = match (args, current.map(|c| &c.transport)) {
                (Some(args), _) => args,
                (None, Some(Transport::Stdio(stdio))) => stdio.args.clone(),
                (None, _) => Vec::new(),
            };
            server_admin::DraftTransport::Stdio {
                command,
                args,
                cwd: not_empty(cwd).map(Into::into),
            }
        }
        DraftTransport::Http { url, auth } => {
            let url = match (url, current.map(|c| &c.transport)) {
                (Some(url), _) => url,
                (None, Some(Transport::Http(http) | Transport::Sse(http))) => http.url.clone(),
                (None, _) => String::new(),
            };
            server_admin::DraftTransport::Http {
                url,
                auth: auth.map(|a| server_admin::DraftAuth {
                    oauth: a.oauth,
                    scopes: a.scopes,
                    client_id: a.client_id,
                }),
            }
        }
    };
    let values = input
        .values
        .into_iter()
        .map(|v| {
            Ok(server_admin::DraftValue {
                name: v.name,
                value: new_value(v.value)?,
            })
        })
        .collect::<Answer<Vec<_>>>()?;
    Ok(Draft {
        alias: input.alias,
        display_name: input.display_name,
        description: input.description,
        enabled: input.enabled,
        start_policy: start_policy(input.start_policy),
        transport,
        values,
        hint: input.hint,
        bearer: input.bearer.map(new_value).transpose()?,
    })
}

fn new_value(value: ValueInput) -> Answer<server_admin::NewValue> {
    Ok(match value {
        ValueInput::Literal { text } => server_admin::NewValue::Literal(text),
        ValueInput::Secret { value } => server_admin::NewValue::Secret(Secret::new(value)),
        ValueInput::Keep => server_admin::NewValue::Keep,
        ValueInput::ToSecret => server_admin::NewValue::ToSecret,
        ValueInput::Account { account, field } => server_admin::NewValue::Account {
            account: hub_core::ids::AccountId::parse(&account).map_err(|e| {
                CommandError::new(ErrorCode::Invalid, "there is no such account").with_detail(e)
            })?,
            field: crate::accounts::field(field),
        },
    })
}

fn current(host: &Host, id: &ServerId) -> Answer<ServerConfig> {
    host.registry()
        .get(id)
        .map(|v| v.config)
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "there is no such server"))
}

/// The server as the edit form starts from.
#[tauri::command]
pub async fn servers_form(shell: State<'_, Shell>, id: String) -> Answer<ServerForm> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            let config = current(host, &id)?;
            let transport = match &config.transport {
                Transport::Stdio(stdio) => {
                    let mask =
                        Redactor::new(credential_literals(&config).into_iter().map(|(_, v)| v));
                    let args: Vec<String> = stdio.args.iter().map(|a| mask.apply(a)).collect();
                    FormTransport::Stdio {
                        command: stdio.command.clone(),
                        args_masked: args != stdio.args,
                        args,
                        cwd: stdio.cwd.as_ref().map(|c| c.display().to_string()),
                    }
                }
                Transport::Http(http) | Transport::Sse(http) => {
                    let shown = shown_url(&http.url);
                    let same = url::Url::parse(&http.url).is_ok_and(|u| u.as_str() == shown);
                    let held =
                        http.auth.token_ref.as_ref().is_some_and(|r| {
                            host.secrets().list().is_ok_and(|held| held.contains(r))
                        });
                    let signed_in = http.auth.kind == config::AuthKind::Oauth && held;
                    let token_set = http.auth.kind == config::AuthKind::Bearer && held;
                    FormTransport::Http {
                        url: shown,
                        url_masked: !same,
                        auth: FormAuth {
                            kind: match http.auth.kind {
                                config::AuthKind::None => AuthKind::None,
                                config::AuthKind::Bearer => AuthKind::Bearer,
                                config::AuthKind::Oauth => AuthKind::Oauth,
                            },
                            scopes: http.auth.scopes.clone(),
                            client_id: http.auth.client_id.clone(),
                            signed_in,
                            token_set,
                        },
                    }
                }
            };
            let values = host
                .shown_values(&id)
                .map_err(edit_error)?
                .into_iter()
                .map(|v| FormValue {
                    name: v.name,
                    literal: v.literal,
                    secret: v.secret,
                    set: v.set,
                    credential: v.credential,
                    account: v.account.map(|a| a.to_string()),
                })
                .collect();
            Ok(ServerForm {
                id: id.to_string(),
                alias: config.alias.clone(),
                display_name: config.display_name.clone(),
                description: config.description.clone(),
                enabled: config.enabled,
                start_policy: start_policy_dto(config.start_policy),
                transport,
                values,
                hint: config.reachability.as_ref().and_then(|r| r.hint.clone()),
            })
        })
        .await
}

/// What is wrong with a draft, as the person types. `id` is `null` for a new
/// server.
#[tauri::command]
pub async fn servers_check(
    shell: State<'_, Shell>,
    id: Option<String>,
    draft: ServerDraft,
) -> Answer<DraftCheck> {
    let id = id.as_deref().map(server_id).transpose()?;
    shell
        .with_host(async |host| {
            let config = id.as_ref().map(|id| current(host, id)).transpose()?;
            let draft = self::draft(draft, config.as_ref())?;
            let Checked {
                issues,
                credential_literals,
            } = host.check_server(id.as_ref(), draft).map_err(edit_error)?;
            Ok(DraftCheck {
                issues: issues
                    .into_iter()
                    .map(|i| FieldIssue {
                        path: i.path,
                        message: i.message,
                    })
                    .collect(),
                credential_literals,
            })
        })
        .await
}

/// Add a server; it starts as its start policy says. Returns its id.
#[tauri::command]
pub async fn servers_add(shell: State<'_, Shell>, draft: ServerDraft) -> Answer<String> {
    shell
        .with_host(async |host| {
            let draft = self::draft(draft, None)?;
            host.add_server(draft)
                .await
                .map(|id| id.to_string())
                .map_err(edit_error)
        })
        .await
}

#[tauri::command]
pub async fn servers_update(shell: State<'_, Shell>, id: String, draft: ServerDraft) -> Answer<()> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            let config = current(host, &id)?;
            let draft = self::draft(draft, Some(&config))?;
            host.update_server(&id, draft).await.map_err(edit_error)
        })
        .await
}

/// Remove a server; with `withSecrets`, the values the store holds for it.
#[tauri::command]
pub async fn servers_remove(shell: State<'_, Shell>, id: String, with_secrets: bool) -> Answer<()> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            host.remove_server(&id, with_secrets)
                .await
                .map_err(edit_error)
        })
        .await
}

fn settings_view(settings: &Settings, waits_for_restart: bool) -> SettingsView {
    let clamp = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
    SettingsView {
        secret_backend: backend_dto(settings.secret_backend),
        default_call_timeout_ms: clamp(settings.default_call_timeout_ms),
        probe_timeout_ms: clamp(settings.reachability.probe_timeout_ms),
        reprobe_interval_seconds: settings.reachability.reprobe_interval_seconds,
        default_capture_level: capture_dto(settings.call_log.default_capture_level),
        notifications: NotificationsView {
            update_available: settings.notifications.update_available,
            login_blocked: settings.notifications.login_blocked,
            sign_in_needed: settings.notifications.sign_in_needed,
        },
        waits_for_restart,
    }
}

#[tauri::command]
pub async fn settings_get(shell: State<'_, Shell>) -> Answer<SettingsView> {
    shell
        .with_host(async |host| {
            let (settings, waiting) = host.settings().map_err(edit_error)?;
            Ok(settings_view(&settings, waiting))
        })
        .await
}

#[tauri::command]
pub async fn settings_set(shell: State<'_, Shell>, patch: SettingsPatch) -> Answer<SettingsView> {
    shell
        .with_host(async |host| {
            host.update_settings(|s| {
                if let Some(ms) = patch.default_call_timeout_ms {
                    s.default_call_timeout_ms = ms.into();
                }
                if let Some(ms) = patch.probe_timeout_ms {
                    s.reachability.probe_timeout_ms = ms.into();
                }
                if let Some(seconds) = patch.reprobe_interval_seconds {
                    s.reachability.reprobe_interval_seconds = seconds;
                }
                if let Some(level) = patch.default_capture_level {
                    s.call_log.default_capture_level = capture(level);
                }
                if let Some(n) = patch.notifications {
                    let to = &mut s.notifications;
                    to.update_available = n.update_available.unwrap_or(to.update_available);
                    to.login_blocked = n.login_blocked.unwrap_or(to.login_blocked);
                    to.sign_in_needed = n.sign_in_needed.unwrap_or(to.sign_in_needed);
                }
            })
            .await
            .map_err(edit_error)?;
            let (settings, waiting) = host.settings().map_err(edit_error)?;
            Ok(settings_view(&settings, waiting))
        })
        .await
}

/// Stop the hub and start it again from `config.json`. Claude loses the
/// servers until they are ready again.
#[tauri::command]
pub async fn hub_restart(app: AppHandle, shell: State<'_, Shell>) -> Answer<()> {
    shell.restart(&app, |_| {}).await
}

fn migrate_error(e: MigrateError) -> CommandError {
    match e {
        MigrateError::NeedsPassword => CommandError::new(
            ErrorCode::Refused,
            "the file vault needs its master password",
        ),
        MigrateError::Admin(AdminError::Store(e)) => match e {
            SecretError::Locked => CommandError::new(
                ErrorCode::Refused,
                "unlock the vault first: its secrets cannot be read while it is locked",
            ),
            other => secret_error(other),
        },
        MigrateError::Admin(AdminError::SameBackend(_)) => {
            CommandError::new(ErrorCode::Refused, "that backend is already in use")
        }
        MigrateError::Admin(AdminError::Migration(e)) => CommandError::new(
            ErrorCode::Secret,
            format!(
                "{} secret(s) moved, then one did not; the backend in use did not change. Try again to move the rest.",
                e.moved.len()
            ),
        )
        .with_detail(e.to_string()),
        MigrateError::Admin(other) => CommandError::new(ErrorCode::Config, "nothing was moved")
            .with_detail(other.to_string()),
    }
}

/// Move every secret to `target` and restart the hub on it. Moving to the
/// file vault takes its master password, or one to create it with; the new
/// hub's vault is unlocked with it, and the password is dropped.
#[tauri::command]
pub async fn secrets_migrate(
    app: AppHandle,
    shell: State<'_, Shell>,
    target: SecretBackend,
    password: Option<String>,
) -> Answer<Migration> {
    let password = password.map(Secret::new);
    let migrated = shell
        .with_host(async |host| {
            host.migrate_secrets(backend(target), password.as_ref())
                .map_err(migrate_error)
        })
        .await?;
    shell
        .restart(&app, |host| {
            if let (Some(vault), Some(password)) = (host.vault(), password.as_ref())
                && let Err(e) = vault.unlock(password)
            {
                tracing::warn!(error = %e, "the new vault did not unlock; the app asks for its password");
            }
        })
        .await?;
    Ok(Migration {
        moved: u32::try_from(migrated.moved).unwrap_or(u32::MAX),
        backend: backend_dto(migrated.backend),
    })
}
