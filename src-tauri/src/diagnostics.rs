//! The diagnostics bundle and autostart for the Settings page (BACKEND.md
//! §8.4, ADR-0021, ADR-0045).

use hub_core::config::ConfigPaths;
use hub_core::diagnostics::{self, Sources};
use hub_core::logs;
use hub_core::registry::Registry;
use tauri::{AppHandle, State};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::commands::Answer;
use crate::dto::{AutostartStatus, CommandError, DiagnosticsSection, ErrorCode};
use crate::edit::edit_error;
use crate::shell::Shell;

/// What the bundle will hold, shown before it is saved.
#[tauri::command]
pub async fn diagnostics_manifest(include_payloads: bool) -> Answer<Vec<DiagnosticsSection>> {
    Ok(diagnostics::manifest(include_payloads)
        .into_iter()
        .map(|s| DiagnosticsSection {
            name: s.name.to_owned(),
            contains: s.contains.to_owned(),
        })
        .collect())
}

/// Build the bundle and save it where the person picks. It is most wanted
/// when the hub did not start, so it is built then too, from the files.
/// `null` when the dialog was cancelled.
#[tauri::command]
pub async fn diagnostics_save(
    app: AppHandle,
    shell: State<'_, Shell>,
    include_payloads: bool,
) -> Answer<Option<String>> {
    let hub = serde_json::to_value(shell.info()).unwrap_or_default();
    let log_dir = logs::log_dir().ok();
    let built = shell
        .with_host(async |host| {
            Ok(diagnostics::bundle(
                host.registry(),
                &Sources {
                    config_file: host.config_file(),
                    log_dir: log_dir.as_deref(),
                    hub: hub.clone(),
                    include_payloads,
                },
            ))
        })
        .await;
    let bundle = match built {
        Ok(bundle) => bundle,
        Err(_) => {
            let config_file = ConfigPaths::for_current_user()
                .map(|p| p.file)
                .unwrap_or_default();
            diagnostics::bundle(
                &Registry::new(Vec::new()),
                &Sources {
                    config_file: &config_file,
                    log_dir: log_dir.as_deref(),
                    hub,
                    include_payloads,
                },
            )
        }
    };

    let (chosen, picked) = oneshot::channel();
    app.dialog()
        .file()
        .set_title("Save diagnostics")
        .add_filter("JSON", &["json"])
        .set_file_name(format!(
            "mcp-hub-diagnostics-{}.json",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        ))
        .save_file(move |path| {
            let _ = chosen.send(path);
        });
    let Some(path) = picked.await.ok().flatten() else {
        return Ok(None);
    };
    let file = |e: String| {
        CommandError::new(ErrorCode::File, "the diagnostics were not saved").with_detail(e)
    };
    let path = path.into_path().map_err(|e| file(e.to_string()))?;
    let text = serde_json::to_vec_pretty(&bundle).map_err(|e| file(e.to_string()))?;
    tokio::fs::write(&path, text)
        .await
        .map_err(|e| file(format!("{}: {e}", path.display())))?;
    tracing::info!(path = %path.display(), payloads = include_payloads, "diagnostics saved");
    Ok(Some(path.display().to_string()))
}

/// A development build never registers itself for login (ADR-0045).
pub const AUTOSTART_AVAILABLE: bool = !cfg!(debug_assertions);

fn current(app: &AppHandle, shell: &Shell) -> AutostartStatus {
    AutostartStatus {
        available: AUTOSTART_AVAILABLE,
        // Without state.json there is nowhere to remember an answer: no offer.
        offered: shell.state().is_none_or(|s| s.autostart_offered()),
        enabled: app.autolaunch().is_enabled().unwrap_or(false),
    }
}

#[tauri::command]
pub async fn autostart_status(app: AppHandle, shell: State<'_, Shell>) -> Answer<AutostartStatus> {
    Ok(current(&app, &shell))
}

/// Turn the login item on or off, and let `autostartOnLogin` follow.
async fn set(app: &AppHandle, shell: &Shell, enabled: bool) -> Answer<()> {
    if !AUTOSTART_AVAILABLE {
        return Err(CommandError::new(
            ErrorCode::Refused,
            "a development build does not start at login",
        ));
    }
    let launcher = app.autolaunch();
    let changed = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    changed.map_err(|e| {
        CommandError::new(ErrorCode::File, "the login item could not be changed")
            .with_detail(e.to_string())
    })?;
    tracing::info!(enabled, "autostart changed");
    shell
        .with_host(async |host| {
            host.update_settings(|s| s.autostart_on_login = enabled)
                .await
                .map(|_| ())
                .map_err(edit_error)
        })
        .await
}

/// The answer to the one-time offer. Any answer ends the offer for good.
#[tauri::command]
pub async fn autostart_answer(
    app: AppHandle,
    shell: State<'_, Shell>,
    enable: bool,
) -> Answer<AutostartStatus> {
    if let Some(state) = shell.state() {
        state.set_autostart_offered();
    }
    if enable {
        set(&app, &shell, true).await?;
    }
    Ok(current(&app, &shell))
}

#[tauri::command]
pub async fn autostart_set(
    app: AppHandle,
    shell: State<'_, Shell>,
    enabled: bool,
) -> Answer<AutostartStatus> {
    set(&app, &shell, enabled).await?;
    if let Some(state) = shell.state() {
        state.set_autostart_offered();
    }
    Ok(current(&app, &shell))
}
