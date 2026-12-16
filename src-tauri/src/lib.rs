//! The Tauri shell. Deliberately thin: it owns the window, the tray and the
//! updater, starts the hub from `hub-core` and exposes it to the WebView as
//! IPC commands. No domain logic lives here (`.agents/ARCHITECTURE.md` §2.2).

#![forbid(unsafe_code)]

mod accounts;
mod calls;
mod catalog;
mod clients;
mod commands;
mod diagnostics;
mod dto;
mod edit;
mod help;
mod logging;
mod notify;
mod runner;
mod servers;
mod shell;
mod templates;
mod updates;

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

use crate::shell::Shell;

const MAIN: &str = "main";
const SHOW: &str = "show";
const HIDE: &str = "hide";
const QUIT: &str = "quit";

/// Size, position and maximised state, but not visibility: a window closed
/// to the tray must come back visible on the next start.
fn window_flags() -> StateFlags {
    StateFlags::all() - StateFlags::VISIBLE
}

/// Whether the tray icon exists. Without one, closing minimises instead
/// (ADR-0021).
struct Tray(AtomicBool);

/// What the login item passes, so a start at login can stay in the tray
/// (ADR-0045).
const AT_LOGIN: &str = "--autostart";

pub fn run() {
    let settings = logging::startup_settings();
    logging::init(&settings);
    // At login the window stays in the tray when the settings say so.
    let stay_hidden = std::env::args().any(|a| a == AT_LOGIN) && settings.start_minimised_to_tray;

    let app = tauri::Builder::default()
        // First, so a second launch goes no further than focusing this one
        // (ADR-0026).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_window(app);
        }))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_flags())
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        // Updates only from a release this project signed (ADR-0053).
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![AT_LOGIN]),
        ))
        .invoke_handler(tauri::generate_handler![
            commands::hub_runtime_info,
            commands::servers_list,
            commands::servers_get,
            commands::servers_capabilities,
            commands::servers_logs,
            commands::servers_set_enabled,
            commands::servers_restart,
            commands::servers_clear_auth_block,
            commands::servers_sign_in,
            commands::servers_sign_in_cancel,
            commands::secrets_status,
            commands::secrets_unlock,
            edit::servers_form,
            edit::servers_check,
            edit::servers_add,
            edit::servers_update,
            edit::servers_remove,
            edit::settings_get,
            edit::settings_set,
            edit::hub_restart,
            edit::secrets_migrate,
            calls::calls_list,
            calls::calls_get,
            calls::calls_stream,
            calls::calls_pin,
            calls::calls_clear,
            calls::calls_set_persistence,
            calls::calls_status,
            calls::calls_set_capture_level,
            calls::calls_export,
            runner::servers_call_tool,
            runner::servers_read_resource,
            runner::servers_get_prompt,
            runner::servers_ping,
            runner::servers_cancel_run,
            runner::saved_calls_list,
            runner::saved_calls_save,
            runner::saved_calls_run,
            runner::saved_calls_remove,
            clients::clients_detect,
            clients::clients_plan,
            clients::clients_apply,
            clients::clients_snippet,
            clients::clients_connected,
            clients::servers_import_scan,
            clients::servers_import,
            accounts::accounts_list,
            accounts::accounts_create,
            accounts::accounts_update,
            accounts::accounts_delete,
            catalog::catalog_entries,
            catalog::catalog_entry,
            catalog::catalog_preview,
            catalog::catalog_instantiate,
            catalog::catalog_sources_list,
            catalog::catalog_sources_add,
            catalog::catalog_sources_remove,
            catalog::catalog_refresh,
            catalog::catalog_updates,
            catalog::catalog_update_start,
            catalog::catalog_update_preview,
            catalog::catalog_update_apply,
            catalog::catalog_update_ignore,
            templates::templates_list,
            templates::templates_import,
            templates::templates_import_file,
            templates::templates_export,
            templates::templates_delete,
            templates::templates_proposal,
            templates::templates_save_as,
            diagnostics::diagnostics_manifest,
            diagnostics::diagnostics_save,
            diagnostics::autostart_status,
            diagnostics::autostart_answer,
            diagnostics::autostart_set,
            updates::update_status,
            updates::update_check,
            updates::update_download,
            updates::update_install_now,
            updates::update_settings_set,
            updates::whats_new_pending,
            updates::whats_new_all,
            updates::whats_new_seen,
        ])
        .setup(move |app| {
            // The window starts hidden (tauri.conf.json). Every start but one
            // at login shows it at once, while the hub starts behind it.
            if !stay_hidden {
                show_window(app.handle());
            }
            let shell = tauri::async_runtime::block_on(Shell::start());
            updates::first_start(&shell);
            app.manage(shell);
            app.manage(updates::Updates::default());
            app.manage(runner::Runs::default());
            app.manage(clients::ClientsState::for_current_user());
            // After manage: the task reads the shell from the app.
            app.state::<Shell>().follow(app.handle());
            updates::follow(app.handle());
            app.set_menu(window_menu(app.handle())?)?;
            let tray = match tray(app.handle()) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "no tray icon: closing the window minimises it instead");
                    false
                }
            };
            app.manage(Tray(AtomicBool::new(tray)));
            // At login without a tray, a minimised window is the only way
            // back to it.
            if stay_hidden
                && !tray
                && let Some(window) = app.get_webview_window(MAIN)
            {
                let _ = window.show();
                let _ = window.minimize();
            }
            Ok(())
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            SHOW => show_window(app),
            HIDE => {
                if let Some(window) = app.get_webview_window(MAIN) {
                    close_window(app, &window);
                }
            }
            QUIT => quit(app),
            _ => {}
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Claude's servers exist only while the hub runs: closing the
                // window must not end it (ADR-0021).
                api.prevent_close();
                if let Some(window) = window.app_handle().get_webview_window(window.label()) {
                    close_window(window.app_handle(), &window);
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building mcp-hub");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            // Quit stopped the hub already; this is for every other way out.
            tauri::async_runtime::block_on(app.state::<Shell>().stop(app));
            // With the hub stopped, a downloaded update goes in (ADR-0053).
            updates::install_on_exit(app);
        }
    });
}

fn window_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let hide = MenuItem::with_id(
        app,
        HIDE,
        "Close window (mcp-hub keeps running)",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, QUIT, "Quit mcp-hub…", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Submenu::with_items(app, "mcp-hub", true, &[&hide, &separator, &quit])?;
    Menu::with_items(app, &[&menu])
}

fn tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, SHOW, "Open mcp-hub", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit mcp-hub…", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &separator, &quit])?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("mcp-hub")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Hide the window to the tray, or minimise it where there is none. The
/// first time, say where it went (ADR-0021).
fn close_window(app: &AppHandle, window: &tauri::WebviewWindow) {
    if let Err(e) = app.save_window_state(window_flags()) {
        tracing::warn!(error = %e, "the window's size and position could not be saved");
    }
    let tray = app.state::<Tray>().0.load(Ordering::SeqCst);
    let hidden = if tray {
        window.hide()
    } else {
        window.minimize()
    };
    if let Err(e) = hidden {
        tracing::warn!(error = %e, "the window could not be closed");
    }

    let shell = app.state::<Shell>();
    let Some(state) = shell.state() else {
        return;
    };
    if state.tray_notice_shown() {
        return;
    }
    state.set_tray_notice_shown();
    let text = if tray {
        "mcp-hub keeps running in the tray, so Claude keeps its servers. Open it again from \
         the tray icon; quit it from the tray menu or the mcp-hub menu."
    } else {
        "mcp-hub was minimised, not closed: Claude's servers need it running. Quit it from \
         the mcp-hub menu."
    };
    app.dialog()
        .message(text)
        .title("mcp-hub is still running")
        .kind(MessageDialogKind::Info)
        .show(|_| {});
}

/// Quit, after warning how many servers Claude is about to lose
/// (ADR-0021).
fn quit(app: &AppHandle) {
    let serving = app.state::<Shell>().info().serving;
    if serving == 0 {
        stop_and_exit(app.clone());
        return;
    }
    let servers = if serving == 1 {
        "the server".to_owned()
    } else {
        format!("all {serving} servers")
    };
    let app = app.clone();
    app.dialog()
        .message(format!(
            "Claude loses {servers} mcp-hub is running for it, until mcp-hub starts again."
        ))
        .title("Quit mcp-hub?")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Quit".into(),
            "Keep running".into(),
        ))
        .show({
            let app = app.clone();
            move |quit| {
                if quit {
                    stop_and_exit(app);
                }
            }
        });
}

fn stop_and_exit(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        app.state::<Shell>().stop(&app).await;
        app.exit(0);
    });
}
