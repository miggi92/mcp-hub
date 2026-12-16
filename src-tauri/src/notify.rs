//! Desktop notifications (ADR-0062), sent from Rust only: the WebView has no
//! notification permission. `hub_core::notices` decides which changes are
//! worth one and what it says; this collects them and sends them.

use std::collections::BTreeMap;
use std::time::Duration;

use hub_core::notices::{self, Notice};
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::mpsc;

use crate::shell::Shell;

/// Changes within this time after the first are told together, such as the
/// servers of one account blocked at once (ADR-0061).
const TOGETHER: Duration = Duration::from_secs(2);

/// Where the shell puts the changes worth a notice. The task behind it ends
/// when the last sender is dropped, with the hub it followed.
#[derive(Clone)]
pub struct Notes(mpsc::UnboundedSender<(Notice, String)>);

impl Notes {
    pub fn start(app: &AppHandle) -> Self {
        let (sender, mut received) = mpsc::unbounded_channel::<(Notice, String)>();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(first) = received.recv().await {
                let mut batch = vec![first];
                let until = tokio::time::Instant::now() + TOGETHER;
                while let Ok(Some(next)) = tokio::time::timeout_at(until, received.recv()).await {
                    batch.push(next);
                }
                send_batch(&app, batch);
            }
        });
        Self(sender)
    }

    /// The server `alias` is worth `notice`.
    pub fn send(&self, notice: Notice, alias: String) {
        let _ = self.0.send((notice, alias));
    }
}

fn send_batch(app: &AppHandle, batch: Vec<(Notice, String)>) {
    let Some(settings) = app.state::<Shell>().settings_now() else {
        return;
    };
    let mut by_kind: BTreeMap<Notice, Vec<String>> = BTreeMap::new();
    for (notice, alias) in batch {
        if notice.wanted(&settings.notifications) {
            let aliases = by_kind.entry(notice).or_default();
            if !aliases.contains(&alias) {
                aliases.push(alias);
            }
        }
    }
    if by_kind.is_empty() || in_front(app) {
        return;
    }
    for (notice, aliases) in by_kind {
        let (title, body) = notices::text(notice, &aliases);
        show(app, &title, &body);
    }
}

/// The automatic update check found `version`: told once per version, and
/// remembered in `state.json` so a start at the next login does not repeat
/// it.
pub fn update_available(app: &AppHandle, version: &str) {
    let shell = app.state::<Shell>();
    let Some(settings) = shell.settings_now() else {
        return;
    };
    let Some(state) = shell.state() else {
        return;
    };
    if !settings.notifications.update_available
        || state.last_notified_update().as_deref() == Some(version)
        || in_front(app)
    {
        return;
    }
    let (title, body) = notices::update_text(version);
    if show(app, &title, &body) {
        state.set_last_notified_update(version);
    }
}

/// The window is in front: it shows the change already.
fn in_front(app: &AppHandle) -> bool {
    app.get_webview_window(crate::MAIN).is_some_and(|window| {
        window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false)
    })
}

fn show(app: &AppHandle, title: &str, body: &str) -> bool {
    match app.notification().builder().title(title).body(body).show() {
        Ok(()) => true,
        Err(e) => {
            tracing::info!(error = %e, "a notification could not be shown");
            false
        }
    }
}
