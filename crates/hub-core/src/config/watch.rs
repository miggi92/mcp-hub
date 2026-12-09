//! Noticing that `config.json` changed on disk (ADR-0032).
//!
//! Until the UI exists, editing the file by hand is how servers are added,
//! removed, enabled and disabled while the hub runs. The file is polled
//! rather than watched with OS notifications: it is small, a read a second
//! costs nothing, and polling behaves the same for every editor's way of
//! saving (in place, rename over, delete and recreate) on every platform.

use std::fs;
use std::io;
use std::time::Duration;

use super::ConfigFile;
use super::store::{ConfigPaths, LoadError, load};

/// How often `config.json` is read to check for a change.
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// What a poll found.
#[derive(Debug)]
pub enum ConfigChange {
    /// The file changed and loads: this is the configuration now.
    Loaded(Box<ConfigFile>),
    /// The file changed but does not load. The running configuration stays
    /// as it is; the error says why.
    Invalid(LoadError),
    /// The file is gone. The running configuration stays: an editor that
    /// deletes before it writes must not stop every server for a moment.
    Missing,
}

pub struct ConfigWatcher {
    paths: ConfigPaths,
    interval: Duration,
    /// The bytes last seen; `None` while there is no file.
    last: Option<Vec<u8>>,
}

impl ConfigWatcher {
    /// Remember the file as it is now. Create the watcher before loading the
    /// configuration it is to follow: a change in between is then reported
    /// rather than missed.
    pub fn new(paths: ConfigPaths, interval: Duration) -> Self {
        let last = read(&paths).unwrap_or_default();
        Self {
            paths,
            interval,
            last,
        }
    }

    /// Wait until the file's content differs from the last seen, then say
    /// what it is now.
    pub async fn changed(&mut self) -> ConfigChange {
        let mut ticks = tokio::time::interval(self.interval);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            let paths = self.paths.clone();
            // A read that blocks (a file on a network drive) must not hold up
            // the runtime's workers.
            let now = match tokio::task::spawn_blocking(move || read(&paths)).await {
                Ok(Ok(now)) => now,
                // Unreadable this time, or the runtime is going away: look
                // again at the next tick.
                Ok(Err(())) | Err(_) => continue,
            };
            if now == self.last {
                continue;
            }
            self.last = now;
            if self.last.is_none() {
                return ConfigChange::Missing;
            }
            let paths = self.paths.clone();
            let loaded = tokio::task::spawn_blocking(move || load(&paths)).await;
            return match loaded {
                Ok(Ok(loaded)) => ConfigChange::Loaded(Box::new(loaded.config)),
                Ok(Err(e)) => ConfigChange::Invalid(e),
                // Only on runtime shutdown; the next poll tries again.
                Err(_) => {
                    self.last = None;
                    continue;
                }
            };
        }
    }
}

/// The file's bytes, or `None` if it does not exist. `Err` when it exists but
/// cannot be read right now: a file being replaced can be briefly locked on
/// Windows.
fn read(paths: &ConfigPaths) -> Result<Option<Vec<u8>>, ()> {
    match fs::read(&paths.file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => {
            tracing::debug!(error = %e, "config.json could not be read this time");
            Err(())
        }
    }
}
