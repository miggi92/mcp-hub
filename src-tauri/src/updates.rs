//! The updater and What's new (UPDATES.md §3, ADR-0019, ADR-0053).
//!
//! `hub_core::updates` picks the release for the channel; the updater plugin
//! reads that release's `latest.json`, checks the signature against the key
//! in `tauri.conf.json` and installs. A background check that fails is a
//! silent no-op; it never opens a dialog and never touches the hub.
//!
//! Installing restarts the hub, and Claude has to reconnect. So the default
//! is to install when mcp-hub quits; "restart now" first waits for calls in
//! flight.

use std::sync::Mutex;
use std::time::Duration;

use hub_core::config::UpdateChannel;
use hub_core::updates;
use hub_core::whats_new::{ReleaseNotes, WhatsNew};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::commands::Answer;
use crate::dto::{
    AvailableUpdateView, CommandError, ErrorCode, HighlightView, ReleaseNotesView,
    UpdateChannelView, UpdateSettingsPatch, UpdateStatusView,
};
use crate::edit::edit_error;
use crate::shell::Shell;

pub const UPDATE_EVENT: &str = "update:changed";

/// The version running.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// After start, so the first check never slows it down.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// How long "restart now" waits for calls in flight.
const DRAIN: Duration = Duration::from_secs(30);

/// Written by the release workflow before the build; empty in development.
const WHATS_NEW: &str = include_str!("../whats-new.json");

#[derive(Debug, Default, Clone)]
struct Status {
    checking: bool,
    last_checked: Option<String>,
    available: Option<AvailableUpdateView>,
    downloading: bool,
    downloaded: Option<u64>,
    total: Option<u64>,
    ready: bool,
    problem: Option<String>,
}

/// The update found, and its bytes once downloaded.
struct Pending {
    update: Update,
    bytes: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct Updates {
    status: Mutex<Status>,
    pending: tokio::sync::Mutex<Option<Pending>>,
}

impl Updates {
    fn status(&self) -> Status {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn change(&self, app: &AppHandle, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()));
        let shell = app.state::<Shell>();
        let view = view(&self.status(), &settings(&shell));
        if let Err(e) = app.emit(UPDATE_EVENT, view) {
            tracing::warn!(error = %e, "the update status could not be sent to the window");
        }
    }
}

/// Whether this app can install an update itself. A `.deb` or `.rpm` is
/// updated through the package manager, which would need a root password
/// typed into a dialog the app opens; it gets the release page instead. A
/// development build never replaces itself.
fn installable() -> bool {
    if cfg!(debug_assertions) {
        return false;
    }
    if cfg!(target_os = "linux") {
        return matches!(
            tauri::utils::platform::bundle_type(),
            Some(tauri::utils::config::BundleType::AppImage)
        );
    }
    true
}

/// The channel and whether to check by itself, as `config.json` says. While
/// the hub does not run, the defaults.
fn settings(shell: &Shell) -> (UpdateChannel, bool) {
    shell
        .settings_now()
        .map_or((UpdateChannel::Stable, true), |s| {
            (s.update_channel, s.auto_check_updates)
        })
}

fn channel_view(channel: UpdateChannel) -> UpdateChannelView {
    match channel {
        UpdateChannel::Stable => UpdateChannelView::Stable,
        UpdateChannel::Beta => UpdateChannelView::Beta,
    }
}

fn view(status: &Status, (channel, auto_check): &(UpdateChannel, bool)) -> UpdateStatusView {
    UpdateStatusView {
        current: CURRENT.to_owned(),
        channel: channel_view(*channel),
        auto_check: *auto_check,
        checking: status.checking,
        last_checked: status.last_checked.clone(),
        available: status.available.clone(),
        downloading: status.downloading,
        downloaded: status.downloaded,
        total: status.total,
        ready: status.ready,
        problem: status.problem.clone(),
    }
}

fn update_error(message: &str, detail: impl Into<String>) -> CommandError {
    CommandError::new(ErrorCode::Update, message).with_detail(detail)
}

/// Look for a newer version. `asked`: a person pressed the button, so a
/// failure is shown; otherwise it is only logged.
async fn check(app: &AppHandle, asked: bool) -> Result<(), String> {
    let updates = app.state::<Updates>();
    updates.change(app, |s| {
        s.checking = true;
        s.problem = None;
    });
    let result = find(app).await;
    let now = chrono::Utc::now().to_rfc3339();
    match result {
        Ok(found) => {
            // A check the person started shows its result in the window
            // (ADR-0062).
            if !asked && let Some(available) = &found {
                crate::notify::update_available(app, &available.version);
            }
            updates.change(app, |s| {
                s.checking = false;
                s.last_checked = Some(now);
                if found.is_none() {
                    s.available = None;
                    s.ready = false;
                }
                if let Some(available) = found
                    && s.available.as_ref().map(|a| &a.version) != Some(&available.version)
                {
                    s.available = Some(available);
                    s.ready = false;
                    s.downloaded = None;
                    s.total = None;
                }
            });
            Ok(())
        }
        Err(e) => {
            tracing::info!(error = %e, "the update check failed");
            updates.change(app, |s| {
                s.checking = false;
                s.last_checked = Some(now);
                if asked {
                    s.problem = Some(e.clone());
                }
            });
            Err(e)
        }
    }
}

/// Whether this build carries an updater key. Without one (a build from a
/// fork, or before the key was made) a newer version is still shown, with its
/// release page; nothing is downloaded.
fn keyed(app: &AppHandle) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|updater| updater.get("pubkey"))
        .and_then(|key| key.as_str())
        .is_some_and(|key| !key.trim().is_empty())
}

async fn find(app: &AppHandle) -> Result<Option<AvailableUpdateView>, String> {
    let (channel, _) = settings(&app.state::<Shell>());
    let Some(release) = updates::check(CURRENT, channel).await? else {
        return Ok(None);
    };
    if !keyed(app) {
        return Ok(Some(AvailableUpdateView {
            version: release.version.to_string(),
            date: release.published_at.clone(),
            notes: Vec::new(),
            page_url: release.page_url.clone(),
            installable: false,
        }));
    }
    let Some(manifest) = release.manifest_url.as_deref() else {
        return Ok(None);
    };
    let url = manifest
        .parse()
        .map_err(|e| format!("{manifest} is not a URL: {e}"))?;
    let update = app
        .updater_builder()
        .endpoints(vec![url])
        .and_then(|b| b.timeout(Duration::from_secs(30)).build())
        .map_err(|e| format!("the updater cannot be set up: {e}"))?
        .check()
        .await
        .map_err(|e| format!("{manifest} cannot be read: {e}"))?;
    let Some(update) = update else {
        return Ok(None);
    };
    let available = AvailableUpdateView {
        version: update.version.clone(),
        date: update.date.map(|d| d.to_string()),
        notes: crate::dto::note_nodes(update.body.as_deref()),
        page_url: release.page_url.clone(),
        installable: installable(),
    };
    let updates = app.state::<Updates>();
    let mut pending = updates.pending.lock().await;
    let same = pending
        .as_ref()
        .is_some_and(|p| p.update.version == update.version);
    if !same {
        *pending = Some(Pending {
            update,
            bytes: None,
        });
    }
    tracing::info!(version = %available.version, "an update is available");
    Ok(Some(available))
}

/// Check now and then every day, while `autoCheckUpdates` says so. Never in
/// a development build.
pub fn follow(app: &AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            if settings(&app.state::<Shell>()).1 {
                let _ = check(&app, false).await;
            }
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

/// A fresh install has seen what it is: it opens no What's new (ADR-0019).
pub fn first_start(shell: &Shell) {
    if let Some(state) = shell.state()
        && state.last_seen_version().is_none()
    {
        state.set_last_seen_version(CURRENT);
    }
}

/// When mcp-hub quits with an update downloaded, install it. Runs after the
/// hub stopped.
pub fn install_on_exit(app: &AppHandle) {
    let Some(updates) = app.try_state::<Updates>() else {
        return;
    };
    let Ok(mut pending) = updates.pending.try_lock() else {
        return;
    };
    if let Some(Pending {
        update,
        bytes: Some(bytes),
    }) = pending.take()
    {
        tracing::info!(version = %update.version, "installing the update on quit");
        if let Err(e) = update.install(bytes) {
            tracing::error!(error = %e, "the update could not be installed");
        }
    }
}

#[tauri::command]
pub async fn update_status(
    shell: State<'_, Shell>,
    updates: State<'_, Updates>,
) -> Answer<UpdateStatusView> {
    Ok(view(&updates.status(), &settings(&shell)))
}

/// Check now; a failure is in the answer's `problem`.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Answer<UpdateStatusView> {
    let _ = check(&app, true).await;
    let shell = app.state::<Shell>();
    Ok(view(&app.state::<Updates>().status(), &settings(&shell)))
}

/// Download the update found. Its signature is checked against the key
/// built into the app before it is kept.
#[tauri::command]
pub async fn update_download(app: AppHandle) -> Answer<()> {
    let updates = app.state::<Updates>();
    let mut pending = updates.pending.lock().await;
    let Some(found) = pending.as_mut() else {
        return Err(update_error(
            "there is no update to download",
            "check first",
        ));
    };
    if found.bytes.is_some() {
        return Ok(());
    }
    updates.change(&app, |s| {
        s.downloading = true;
        s.downloaded = Some(0);
        s.problem = None;
    });
    let mut so_far: u64 = 0;
    let mut reported: u64 = 0;
    let progress_app = app.clone();
    let result = found
        .update
        .download(
            |chunk, total| {
                so_far += chunk as u64;
                // Every 256 KiB is often enough for a progress bar.
                if so_far - reported >= 256 * 1024 || total == Some(so_far) {
                    reported = so_far;
                    progress_app.state::<Updates>().change(&progress_app, |s| {
                        s.downloaded = Some(so_far);
                        s.total = total;
                    });
                }
            },
            || {},
        )
        .await;
    match result {
        Ok(bytes) => {
            found.bytes = Some(bytes);
            drop(pending);
            tracing::info!("the update was downloaded and its signature checked");
            updates.change(&app, |s| {
                s.downloading = false;
                s.ready = true;
            });
            Ok(())
        }
        Err(e) => {
            drop(pending);
            let e = e.to_string();
            tracing::warn!(error = %e, "the update could not be downloaded");
            updates.change(&app, |s| {
                s.downloading = false;
                s.problem = Some(e.clone());
            });
            Err(update_error("the update could not be downloaded", e))
        }
    }
}

/// Install now and start again. Waits for calls in flight first; refuses
/// while one still runs, so an update is never the reason a call fails.
#[tauri::command]
pub async fn update_install_now(app: AppHandle) -> Answer<()> {
    let shell = app.state::<Shell>();
    let idle = shell
        .with_host(async |host| {
            let registry = host.registry();
            let deadline = tokio::time::Instant::now() + DRAIN;
            for server in registry.snapshot() {
                if let Some(session) = registry.session(&server.config.id) {
                    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if !session.drain(left).await {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        })
        .await
        .unwrap_or(true);
    if !idle {
        return Err(CommandError::new(
            ErrorCode::Refused,
            "a tool call is still running; try again, or let the update install when mcp-hub quits",
        ));
    }
    let updates = app.state::<Updates>();
    let Some(Pending {
        update,
        bytes: Some(bytes),
    }) = updates.pending.lock().await.take()
    else {
        return Err(update_error(
            "there is no downloaded update",
            "download it first",
        ));
    };
    tracing::info!(version = %update.version, "installing the update and restarting");
    shell.stop(&app).await;
    if let Err(e) = update.install(bytes) {
        // The hub is stopped either way: start again, as it was.
        tracing::error!(error = %e, "the update could not be installed");
    }
    app.restart();
}

/// Change the channel or the daily check.
#[tauri::command]
pub async fn update_settings_set(
    app: AppHandle,
    patch: UpdateSettingsPatch,
) -> Answer<UpdateStatusView> {
    let shell = app.state::<Shell>();
    shell
        .with_host(async |host| {
            host.update_settings(|s| {
                if let Some(channel) = patch.channel {
                    s.update_channel = match channel {
                        UpdateChannelView::Stable => UpdateChannel::Stable,
                        UpdateChannelView::Beta => UpdateChannel::Beta,
                    };
                }
                if let Some(auto) = patch.auto_check {
                    s.auto_check_updates = auto;
                }
            })
            .await
            .map_err(edit_error)
        })
        .await?;
    Ok(view(&app.state::<Updates>().status(), &settings(&shell)))
}

fn notes_view(notes: &ReleaseNotes) -> ReleaseNotesView {
    ReleaseNotesView {
        version: notes.version.clone(),
        date: notes.date.clone(),
        highlights: notes
            .highlights
            .iter()
            .map(|h| HighlightView {
                title: h.title.clone(),
                body: h.body.clone(),
                // A route in the app, or a page of the bundled help (ADR-0054).
                link: h
                    .link
                    .clone()
                    .filter(|l| l.starts_with("app://") || l.starts_with("help://")),
            })
            .collect(),
        features: notes.features.clone(),
        fixes: notes.fixes.clone(),
    }
}

/// What changed since the version last seen; empty when nothing did.
#[tauri::command]
pub async fn whats_new_pending(shell: State<'_, Shell>) -> Answer<Vec<ReleaseNotesView>> {
    let seen = shell.state().and_then(|s| s.last_seen_version());
    let notes = WhatsNew::parse(WHATS_NEW);
    Ok(notes
        .since(seen.as_deref(), CURRENT)
        .into_iter()
        .map(notes_view)
        .collect())
}

/// Every release's notes this build carries, for the page in Settings.
#[tauri::command]
pub async fn whats_new_all() -> Answer<Vec<ReleaseNotesView>> {
    Ok(WhatsNew::parse(WHATS_NEW)
        .all()
        .into_iter()
        .map(notes_view)
        .collect())
}

/// The person saw it, or waved it away.
#[tauri::command]
pub async fn whats_new_seen(shell: State<'_, Shell>) -> Answer<()> {
    if let Some(state) = shell.state() {
        state.set_last_seen_version(CURRENT);
    }
    Ok(())
}
