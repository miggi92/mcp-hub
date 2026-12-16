//! Reading and writing `config.json` (BACKEND.md §2, DATA-MODEL.md §2 and §8).
//!
//! Load: strip a BOM, parse, check `schemaVersion`, migrate (backing up the
//! original first), read into the typed model, validate. Save: validate, copy
//! the current file into `config.backups/`, write a temp file, `fsync`,
//! rename, prune old backups. A file that fails to load is never overwritten:
//! [`ConfigStore`] refuses to save until it loads again.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde_json::Value;

use super::migrate::{self, MigrationError};
use super::model::{ConfigFile, SCHEMA_VERSION};
use super::validate::{Issue, validate};

/// Overrides the directory holding `config.json` (DATA-MODEL.md §1).
pub const CONFIG_DIR_ENV: &str = "MCP_HUB_CONFIG_DIR";

/// How many `config-<ts>.json` snapshots a save leaves behind.
pub const BACKUPS_KEPT: usize = 10;

const FILE_NAME: &str = "config.json";
const BACKUP_DIR: &str = "config.backups";
const STATE_FILE_NAME: &str = "state.json";
const SAVE_BACKUP_PREFIX: &str = "config-";
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// The roaming config directory for this app, or [`CONFIG_DIR_ENV`] if set.
pub fn config_dir() -> io::Result<PathBuf> {
    match std::env::var_os(CONFIG_DIR_ENV) {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => dirs::config_dir()
            .map(|d| d.join(hub_ipc::APP_IDENTIFIER))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config directory")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    pub file: PathBuf,
    pub backups: PathBuf,
    /// `state.json`, next to the configuration (DATA-MODEL.md §1, §4.1).
    pub state: PathBuf,
}

impl ConfigPaths {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            file: dir.join(FILE_NAME),
            backups: dir.join(BACKUP_DIR),
            state: dir.join(STATE_FILE_NAME),
        }
    }

    pub fn for_current_user() -> io::Result<Self> {
        Ok(Self::in_dir(&config_dir()?))
    }
}

/// Why `config.json` could not be loaded. Every message names the file, and
/// where it can, the value inside it.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("could not read {path}: {source}", path = .path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{path} is not valid JSON: {message}", path = .path.display())]
    Syntax { path: PathBuf, message: String },
    #[error("{path} has no schemaVersion, so it is not a mcp-hub configuration", path = .path.display())]
    NoVersion { path: PathBuf },
    #[error(
        "{path} was written by a newer mcp-hub (schema version {found}; this one reads up to \
         {supported}). Update mcp-hub, or restore an older copy from {backups}",
        path = .path.display(),
        backups = .backups.display()
    )]
    TooNew {
        path: PathBuf,
        found: u64,
        supported: u32,
        backups: PathBuf,
    },
    #[error("could not back up {path} before migrating it: {source}", path = .path.display())]
    Backup { path: PathBuf, source: io::Error },
    #[error("{path}: {source}", path = .path.display())]
    Migration {
        path: PathBuf,
        source: MigrationError,
    },
    #[error("{path}: {at}: {message}", path = .path.display())]
    Shape {
        path: PathBuf,
        at: String,
        message: String,
    },
    #[error("{path}: {}", join(.issues), path = .path.display())]
    Invalid { path: PathBuf, issues: Vec<Issue> },
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("the configuration was not saved: {}", join(.issues))]
    Invalid { issues: Vec<Issue> },
    #[error(
        "the configuration was not saved, because {} could not be loaded; fix or restore it first",
        .0.display()
    )]
    LoadFailed(PathBuf),
    #[error("could not write {path}: {source}", path = .path.display())]
    Io { path: PathBuf, source: io::Error },
}

fn join(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// Where a loaded configuration came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadSource {
    /// No file yet: the defaults, not written until the first save.
    Missing,
    File,
    /// Migrated in memory from an older version; the original is at `backup`.
    Migrated {
        from: u32,
        backup: PathBuf,
    },
}

#[derive(Debug)]
pub struct Loaded {
    pub config: ConfigFile,
    pub source: LoadSource,
}

/// Read, migrate and validate `config.json`. Writes nothing but a pre-migration
/// backup.
pub fn load(paths: &ConfigPaths) -> Result<Loaded, LoadError> {
    let path = || paths.file.clone();
    let bytes = match fs::read(&paths.file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Loaded {
                config: ConfigFile::default(),
                source: LoadSource::Missing,
            });
        }
        Err(source) => {
            return Err(LoadError::Io {
                path: path(),
                source,
            });
        }
    };
    let text = bytes.strip_prefix(UTF8_BOM).unwrap_or(&bytes);

    let mut value: Value = serde_json::from_slice(text).map_err(|e| LoadError::Syntax {
        path: path(),
        message: e.to_string(),
    })?;
    let found = value
        .get("schemaVersion")
        .and_then(Value::as_u64)
        .ok_or_else(|| LoadError::NoVersion { path: path() })?;
    if found > u64::from(SCHEMA_VERSION) {
        return Err(LoadError::TooNew {
            path: path(),
            found,
            supported: SCHEMA_VERSION,
            backups: paths.backups.clone(),
        });
    }
    let found = u32::try_from(found).expect("found is at most SCHEMA_VERSION");

    let mut source = LoadSource::File;
    if found < SCHEMA_VERSION {
        let backup = write_backup(&paths.backups, &format!("pre-migration-v{found}-"), text)
            .map_err(|source| LoadError::Backup {
                path: path(),
                source,
            })?;
        migrate::migrate(&mut value, found, SCHEMA_VERSION, migrate::STEPS).map_err(|source| {
            LoadError::Migration {
                path: path(),
                source,
            }
        })?;
        source = LoadSource::Migrated {
            from: found,
            backup,
        };
    }

    let config: ConfigFile =
        serde_path_to_error::deserialize(value).map_err(|e| LoadError::Shape {
            path: path(),
            at: e.path().to_string(),
            message: e.inner().to_string(),
        })?;
    let issues = validate(&config);
    if !issues.is_empty() {
        return Err(LoadError::Invalid {
            path: path(),
            issues,
        });
    }
    Ok(Loaded { config, source })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The copy of the previous file, if there was one.
    pub backup: Option<PathBuf>,
}

/// Validate and write `config`, keeping a copy of what it replaces.
pub fn save(paths: &ConfigPaths, config: &ConfigFile) -> Result<Saved, SaveError> {
    persist(paths, config, true)
}

fn persist(paths: &ConfigPaths, config: &ConfigFile, backup: bool) -> Result<Saved, SaveError> {
    let issues = validate(config);
    if !issues.is_empty() {
        return Err(SaveError::Invalid { issues });
    }
    let mut text =
        serde_json::to_string_pretty(config).expect("the config model always serialises");
    text.push('\n');

    let io_err = |path: &Path| {
        let path = path.to_path_buf();
        move |source| SaveError::Io { path, source }
    };
    if let Some(dir) = paths.file.parent() {
        fs::create_dir_all(dir).map_err(io_err(dir))?;
    }

    let mut saved = Saved { backup: None };
    if backup {
        match fs::read(&paths.file) {
            Ok(current) => {
                saved.backup = Some(
                    write_backup(&paths.backups, SAVE_BACKUP_PREFIX, &current)
                        .map_err(io_err(&paths.backups))?,
                );
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(&paths.file)(e)),
        }
    }

    write_atomically(&paths.file, text.as_bytes()).map_err(io_err(&paths.file))?;

    if backup && let Err(e) = prune_backups(&paths.backups, BACKUPS_KEPT) {
        tracing::warn!(dir = %paths.backups.display(), error = %e, "could not prune old config backups");
    }
    Ok(saved)
}

/// Write `bytes` into a new file `<prefix><timestamp>.json` in `dir`.
fn write_backup(dir: &Path, prefix: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let stamp = Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
    let path = free_name(dir, prefix, &stamp);
    write_atomically(&path, bytes)?;
    Ok(path)
}

/// `<prefix><stamp>.json`, or for a second backup in the same millisecond
/// `<prefix><stamp>_0001.json` and on. The names sort in the order they were
/// written: `_` sorts after `.`, and the counter has a fixed width, so pruning
/// keeps the newest.
fn free_name(dir: &Path, prefix: &str, stamp: &str) -> PathBuf {
    let mut path = dir.join(format!("{prefix}{stamp}.json"));
    let mut n = 1u32;
    while path.exists() {
        path = dir.join(format!("{prefix}{stamp}_{n:04}.json"));
        n += 1;
    }
    path
}

/// Keep the newest `keep` save backups. Pre-migration copies are left alone.
fn prune_backups(dir: &Path, keep: usize) -> io::Result<()> {
    let mut backups: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(SAVE_BACKUP_PREFIX) && n.ends_with(".json"))
        })
        .collect();
    // The timestamp in the name sorts chronologically.
    backups.sort();
    let excess = backups.len().saturating_sub(keep);
    for old in &backups[..excess] {
        fs::remove_file(old)?;
    }
    Ok(())
}

/// Temp file in the same directory, `fsync`, rename over the target. A reader
/// sees the old file or the new one, never half of either.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);

    let result = (|| {
        let mut file =
            owner_only(OpenOptions::new().write(true).create(true).truncate(true)).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        sync_dir(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(unix)]
fn owner_only(options: &mut OpenOptions) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600)
}

/// On Windows the profile directory's inherited ACL already limits the file
/// to its owner (DATA-MODEL.md §1).
#[cfg(not(unix))]
fn owner_only(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

#[cfg(unix)]
fn sync_dir(path: &Path) -> io::Result<()> {
    match path.parent() {
        Some(dir) => fs::File::open(dir)?.sync_all(),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn sync_dir(_: &Path) -> io::Result<()> {
    // NTFS journals the rename; a directory handle cannot be flushed this way.
    Ok(())
}

/// The configuration the hub runs on, and the guard that a file which failed
/// to load is never overwritten.
#[derive(Debug)]
pub struct ConfigStore {
    paths: ConfigPaths,
    state: State,
}

#[derive(Debug)]
enum State {
    // Boxed: the config is large and the store holds one or the other.
    Ready {
        config: Box<ConfigFile>,
        source: LoadSource,
    },
    Broken(LoadError),
}

impl ConfigStore {
    /// Load `config.json`. Never fails: a broken file leaves the store without
    /// a configuration and with the error to show.
    pub fn open(paths: ConfigPaths) -> Self {
        let state = Self::load_state(&paths);
        Self { paths, state }
    }

    fn load_state(paths: &ConfigPaths) -> State {
        match load(paths) {
            Ok(Loaded { config, source }) => {
                // ADR-0039: say where a credential sits in the file, never what.
                for server in &config.servers {
                    crate::redact::warn_about_literals(server);
                }
                if let LoadSource::Migrated { from, backup } = &source {
                    // Write the migrated form now, so the next start does not
                    // migrate (and back up) all over again.
                    match persist(paths, &config, false) {
                        Ok(_) => tracing::info!(
                            from, to = SCHEMA_VERSION, backup = %backup.display(),
                            "config.json migrated"
                        ),
                        Err(e) => tracing::warn!(
                            error = %e,
                            "config.json was migrated in memory but could not be written back"
                        ),
                    }
                }
                State::Ready {
                    config: Box::new(config),
                    source,
                }
            }
            Err(e) => {
                tracing::error!(
                    error = %e,
                    "config.json could not be loaded; running with no servers and refusing to save"
                );
                State::Broken(e)
            }
        }
    }

    pub fn paths(&self) -> &ConfigPaths {
        &self.paths
    }

    /// The configuration, or `None` when the file could not be loaded.
    pub fn config(&self) -> Option<&ConfigFile> {
        match &self.state {
            State::Ready { config, .. } => Some(config),
            State::Broken(_) => None,
        }
    }

    pub fn source(&self) -> Option<&LoadSource> {
        match &self.state {
            State::Ready { source, .. } => Some(source),
            State::Broken(_) => None,
        }
    }

    pub fn load_error(&self) -> Option<&LoadError> {
        match &self.state {
            State::Broken(e) => Some(e),
            State::Ready { .. } => None,
        }
    }

    /// Validate and write `config`, then make it the current one.
    pub fn save(&mut self, config: ConfigFile) -> Result<Saved, SaveError> {
        if let State::Broken(_) = self.state {
            return Err(SaveError::LoadFailed(self.paths.file.clone()));
        }
        let saved = save(&self.paths, &config)?;
        self.state = State::Ready {
            config: Box::new(config),
            source: LoadSource::File,
        };
        Ok(saved)
    }

    /// Load the file again, after the user fixed or restored it.
    pub fn reload(&mut self) -> Option<&LoadError> {
        self.state = Self::load_state(&self.paths);
        self.load_error()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Backups written in the same millisecond still sort in the order they
    /// were written, so pruning removes the oldest.
    #[test]
    fn backups_in_one_millisecond_are_pruned_oldest_first() {
        let dir = std::env::temp_dir().join(format!("mcp-hub-backups-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stamp = "20261216T084949.973Z";
        for i in 0..(BACKUPS_KEPT + 3) {
            let path = free_name(&dir, SAVE_BACKUP_PREFIX, stamp);
            fs::write(&path, format!("save {i}")).unwrap();
        }
        prune_backups(&dir, BACKUPS_KEPT).unwrap();
        let mut left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
            .collect();
        left.sort_by_key(|s| s[5..].parse::<usize>().unwrap());
        let wanted: Vec<String> = (3..BACKUPS_KEPT + 3).map(|i| format!("save {i}")).collect();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(left, wanted);
    }
}
