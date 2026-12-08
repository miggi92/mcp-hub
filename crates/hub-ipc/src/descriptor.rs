//! `runtime.json`: how a bridge finds the running hub (DATA-MODEL.md §1).
//!
//! Written after a successful bind and never before (ADR-0026), rewritten each
//! run, removed on a clean exit. Owner-only: it holds the per-run token.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{APP_IDENTIFIER, Endpoint, RUNTIME_DIR_ENV, Token};

const FILE_NAME: &str = "runtime.json";
const SCHEMA_VERSION: u32 = 1;

/// `%LOCALAPPDATA%\de.miggi92.mcp-hub` on Windows, and the platform's
/// equivalent elsewhere. Matches Tauri's app-local-data directory.
pub fn app_local_dir() -> io::Result<PathBuf> {
    dirs::data_local_dir()
        .map(|d| d.join(APP_IDENTIFIER))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no local app data directory"))
}

/// Where `runtime.json` lives: [`RUNTIME_DIR_ENV`] if set, else the app dir.
pub fn runtime_dir() -> io::Result<PathBuf> {
    match std::env::var_os(RUNTIME_DIR_ENV) {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => app_local_dir(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DescriptorError {
    #[error("no runtime descriptor at {0}: mcp-hub is not running")]
    Missing(PathBuf),
    #[error("could not read {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path} is not a runtime descriptor this version understands: {reason}")]
    Invalid { path: PathBuf, reason: String },
}

#[derive(Debug, Clone)]
pub struct RuntimeDescriptor {
    pub pid: u32,
    pub version: String,
    pub endpoint: Endpoint,
    pub token: Token,
}

/// The on-disk shape. Kept separate so the token is checked for shape on the
/// way in and never travels as a plain `String` inside the program.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OnDisk {
    schema_version: u32,
    pid: u32,
    version: String,
    ipc: String,
    token: String,
}

impl RuntimeDescriptor {
    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join(FILE_NAME)
    }

    pub fn read_from(dir: &Path) -> Result<Self, DescriptorError> {
        let path = Self::path_in(dir);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(DescriptorError::Missing(path));
            }
            Err(source) => return Err(DescriptorError::Io { path, source }),
        };
        let invalid = |reason: String| DescriptorError::Invalid {
            path: path.clone(),
            reason,
        };
        let disk: OnDisk = serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()))?;
        if disk.schema_version != SCHEMA_VERSION {
            return Err(invalid(format!(
                "schemaVersion {} (expected {SCHEMA_VERSION})",
                disk.schema_version
            )));
        }
        let token = Token::parse(&disk.token).ok_or_else(|| invalid("malformed token".into()))?;
        Ok(Self {
            pid: disk.pid,
            version: disk.version,
            endpoint: Endpoint::from_raw(disk.ipc),
            token,
        })
    }

    /// Write atomically: a temporary file in the same directory, flushed, then
    /// renamed over the old one, so a bridge never reads half a descriptor.
    pub fn write_to(&self, dir: &Path) -> io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = Self::path_in(dir);
        let tmp = dir.join(format!("{FILE_NAME}.{}.tmp", self.pid));
        let body = serde_json::to_vec_pretty(&OnDisk {
            schema_version: SCHEMA_VERSION,
            pid: self.pid,
            version: self.version.clone(),
            ipc: self.endpoint.as_str().to_owned(),
            token: self.token.expose().to_owned(),
        })
        .map_err(io::Error::other)?;

        {
            let mut file = owner_only_create(&tmp)?;
            file.write_all(&body)?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(path)
    }

    /// Remove the descriptor, but only if it is still ours: a newer hub that
    /// took over must not lose its descriptor to an older one shutting down.
    pub fn remove_from(&self, dir: &Path) -> io::Result<()> {
        match Self::read_from(dir) {
            Ok(current) if current.pid == self.pid && current.token == self.token => {
                std::fs::remove_file(Self::path_in(dir))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(unix)]
fn owner_only_create(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

#[cfg(windows)]
fn owner_only_create(path: &Path) -> io::Result<std::fs::File> {
    // %LOCALAPPDATA% is already owner-only by its inherited ACL; a file
    // created inside it inherits that. Nothing more to do without unsafe code.
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let t = Token::generate().unwrap();
        let dir = std::env::temp_dir().join(format!("mcp-hub-desc-{}", &t.expose()[..12]));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample(pid: u32) -> RuntimeDescriptor {
        RuntimeDescriptor {
            pid,
            version: "0.1.0".into(),
            endpoint: Endpoint::from_raw("x"),
            token: Token::generate().unwrap(),
        }
    }

    #[test]
    fn round_trips() {
        let dir = temp_dir();
        let d = sample(42);
        d.write_to(&dir).unwrap();
        let back = RuntimeDescriptor::read_from(&dir).unwrap();
        assert_eq!(back.pid, 42);
        assert_eq!(back.endpoint, d.endpoint);
        assert_eq!(back.token, d.token);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_says_the_hub_is_not_running() {
        let dir = temp_dir();
        let err = RuntimeDescriptor::read_from(&dir).unwrap_err();
        assert!(matches!(err, DescriptorError::Missing(_)));
        assert!(err.to_string().contains("not running"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn remove_leaves_someone_elses_descriptor_alone() {
        let dir = temp_dir();
        let old = sample(1);
        let new = sample(2);
        old.write_to(&dir).unwrap();
        new.write_to(&dir).unwrap();
        old.remove_from(&dir).unwrap();
        assert_eq!(RuntimeDescriptor::read_from(&dir).unwrap().pid, 2);
        new.remove_from(&dir).unwrap();
        assert!(matches!(
            RuntimeDescriptor::read_from(&dir),
            Err(DescriptorError::Missing(_))
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_malformed_token_is_rejected() {
        let dir = temp_dir();
        std::fs::write(
            RuntimeDescriptor::path_in(&dir),
            r#"{"schemaVersion":1,"pid":1,"version":"x","ipc":"x","token":"nope"}"#,
        )
        .unwrap();
        assert!(matches!(
            RuntimeDescriptor::read_from(&dir),
            Err(DescriptorError::Invalid { .. })
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        let path = sample(7).write_to(&dir).unwrap();
        let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
