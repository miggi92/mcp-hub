//! What the app reads before the hub starts: the settings for logging and
//! for a start at login, and the file log itself (BACKEND.md §8.1,
//! ADR-0045).

use std::path::Path;
use std::time::SystemTime;

use hub_core::config::{ConfigPaths, ConfigStore, LogLevel, Settings};
use hub_core::logs;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// `settings` from `config.json`; the defaults when it does not load, which
/// the hub reports once it starts.
pub fn startup_settings() -> Settings {
    ConfigPaths::for_current_user()
        .ok()
        .map(ConfigStore::open)
        .and_then(|store| store.config().map(|c| c.settings.clone()))
        .unwrap_or_default()
}

fn level(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Error => "error",
        LogLevel::Warn => "warn",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
        LogLevel::Trace => "trace",
    }
}

/// `RUST_LOG` when it is set, else the level from the settings. rmcp's own
/// chatter stays at `warn` unless asked for.
fn filter(settings: &Settings) -> EnvFilter {
    EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("{},rmcp=warn", level(settings.log_level))))
}

/// Log to stderr, and to the daily file under the local app directory. A
/// file log that cannot be opened leaves stderr, and says so there.
pub fn init(settings: &Settings) {
    let file = logs::log_dir().and_then(|dir| {
        create_owner_only(&dir)?;
        let pruned = logs::prune(
            &dir,
            settings.log_retention_days,
            logs::MAX_TOTAL_BYTES,
            SystemTime::now(),
        );
        RollingFileAppender::builder()
            .rotation(Rotation::DAILY)
            .filename_prefix(logs::PREFIX)
            .filename_suffix(logs::SUFFIX)
            .max_log_files(usize::try_from(settings.log_retention_days.max(1)).unwrap_or(1))
            .build(&dir)
            .map(|appender| (appender, dir, pruned))
            .map_err(std::io::Error::other)
    });
    let stderr = tracing_subscriber::fmt::layer().with_filter(filter(settings));
    match file {
        Ok((appender, dir, pruned)) => {
            let file = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(appender)
                .with_filter(filter(settings));
            tracing_subscriber::registry()
                .with(stderr)
                .with(file)
                .init();
            tracing::info!(dir = %dir.display(), pruned, "logging to a file");
        }
        Err(e) => {
            tracing_subscriber::registry().with(stderr).init();
            tracing::warn!(error = %e, "no file log: only stderr is written");
        }
    }
}

#[cfg(unix)]
fn create_owner_only(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// On Windows the profile directory's inherited ACL already limits it to its
/// owner (DATA-MODEL.md §1).
#[cfg(not(unix))]
fn create_owner_only(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}
