//! The client side towards one downstream stdio server (ARCHITECTURE.md §2.1
//! `client`, BACKEND.md §5).
//!
//! Spawning follows the rules that cannot be relaxed later without an ADR: an
//! argv vector and no shell, an environment built from scratch, a working
//! directory of its own, and a job object or process group so the child dies
//! with the hub.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use process_wrap::tokio::CommandWrap;
use rmcp::model::Tool;
use rmcp::service::{RunningService, ServiceExt};
use rmcp::transport::TokioChildProcess;
use rmcp::{Peer, RoleClient};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::AliasError;
use crate::naming::validate_alias;

/// How long the MCP handshake with a freshly started server may take.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest stderr line the hub keeps; the rest of an over-long line is dropped.
const STDERR_LINE_MAX: usize = 4096;

/// What to start. In M1 this comes from the spike's argv; from M2 on it is
/// rendered from `config.json`.
#[derive(Debug, Clone)]
pub struct StdioSpec {
    pub alias: String,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// The server's own declared environment, on top of the minimal base.
    pub env: Vec<(OsString, OsString)>,
    /// Working directory; created if missing. `None` keeps the hub's own, which
    /// only tests should rely on.
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum DownstreamError {
    #[error("invalid alias {alias:?}: {source}")]
    Alias { alias: String, source: AliasError },
    #[error("[{alias}] {program} was not found; is it installed and on PATH?")]
    NotFound { alias: String, program: String },
    #[error("[{alias}] could not start {program}: {source}")]
    Spawn {
        alias: String,
        program: String,
        source: std::io::Error,
    },
    #[error("[{alias}] did not complete the MCP handshake within {}s", HANDSHAKE_TIMEOUT.as_secs())]
    HandshakeTimeout { alias: String },
    #[error("[{alias}] MCP handshake failed: {message}")]
    Handshake { alias: String, message: String },
    #[error("[{alias}] listing tools failed: {message}")]
    ListTools { alias: String, message: String },
}

/// A running downstream server with the MCP session established.
pub struct Downstream {
    alias: String,
    service: RunningService<RoleClient, ()>,
}

impl Downstream {
    /// Spawn the process and complete the handshake.
    pub async fn start(spec: &StdioSpec) -> Result<Self, DownstreamError> {
        validate_alias(&spec.alias).map_err(|source| DownstreamError::Alias {
            alias: spec.alias.clone(),
            source,
        })?;
        let alias = spec.alias.clone();
        let program = spec.program.display().to_string();

        let command = build_command(spec).map_err(|source| DownstreamError::Spawn {
            alias: alias.clone(),
            program: program.clone(),
            source,
        })?;

        let (transport, stderr) = TokioChildProcess::builder(command)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| {
                if source.kind() == std::io::ErrorKind::NotFound {
                    DownstreamError::NotFound {
                        alias: alias.clone(),
                        program: program.clone(),
                    }
                } else {
                    DownstreamError::Spawn {
                        alias: alias.clone(),
                        program: program.clone(),
                        source,
                    }
                }
            })?;

        if let Some(stderr) = stderr {
            tokio::spawn(drain_stderr(alias.clone(), stderr));
        }

        let service = match tokio::time::timeout(HANDSHAKE_TIMEOUT, ().serve(transport)).await {
            Ok(Ok(service)) => service,
            Ok(Err(e)) => {
                return Err(DownstreamError::Handshake {
                    alias,
                    message: e.to_string(),
                });
            }
            // Dropping the half-finished service drops the transport, and the
            // transport's cleanup guard kills the child.
            Err(_) => return Err(DownstreamError::HandshakeTimeout { alias }),
        };

        tracing::info!(
            alias = %alias,
            server = ?service
                .peer_info()
                .and_then(|i| i.server_info.as_ref().map(|s| s.name.clone())),
            "downstream ready"
        );
        Ok(Self { alias, service })
    }

    pub fn alias(&self) -> &str {
        &self.alias
    }

    /// The handle requests go through. Cheap to clone, safe to share.
    pub fn peer(&self) -> Peer<RoleClient> {
        self.service.peer().clone()
    }

    /// Every tool the server offers, following pagination.
    pub async fn list_tools(&self) -> Result<Vec<Tool>, DownstreamError> {
        self.service
            .peer()
            .list_all_tools()
            .await
            .map_err(|e| DownstreamError::ListTools {
                alias: self.alias.clone(),
                message: e.to_string(),
            })
    }

    /// Close the session; the transport then shuts the child down the way the
    /// MCP stdio transport prescribes: close stdin, wait, terminate, kill.
    pub async fn shutdown(self) {
        if let Err(e) = self.service.cancel().await {
            tracing::warn!(alias = %self.alias, error = %e, "downstream shutdown did not finish cleanly");
        }
    }
}

/// argv only, no shell, explicit environment (BACKEND.md §5).
fn build_command(spec: &StdioSpec) -> std::io::Result<CommandWrap> {
    let mut command = tokio::process::Command::new(&spec.program);
    command.args(&spec.args).env_clear();
    for (key, value) in inherited_env() {
        command.env(key, value);
    }
    for (key, value) in &spec.env {
        command.env(key, value);
    }
    if let Some(cwd) = &spec.cwd {
        std::fs::create_dir_all(cwd)?;
        command.current_dir(cwd);
    }

    let mut wrapped = CommandWrap::from(command);
    wrapped.wrap(process_wrap::tokio::KillOnDrop);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: a console child must not flash a window on screen.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        wrapped.wrap(process_wrap::tokio::CreationFlags(CREATE_NO_WINDOW));
        wrapped.wrap(process_wrap::tokio::JobObject);
    }
    #[cfg(unix)]
    wrapped.wrap(process_wrap::tokio::ProcessGroup::leader());
    Ok(wrapped)
}

/// The minimal base every child gets (BACKEND.md §5). Everything else the hub
/// happens to have in its own environment stays out.
fn inherited_env() -> Vec<(OsString, OsString)> {
    #[cfg(windows)]
    const KEYS: &[&str] = &[
        "PATH",
        "PATHEXT",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "TEMP",
        "TMP",
        "SystemRoot",
        "windir",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramData",
        "LANG",
        "LC_ALL",
    ];
    #[cfg(not(windows))]
    const KEYS: &[&str] = &["PATH", "HOME", "TMPDIR", "TEMP", "TMP", "LANG", "LC_ALL"];

    KEYS.iter()
        .filter_map(|key| std::env::var_os(key).map(|value| (OsString::from(key), value)))
        .collect()
}

/// stderr is opaque text from an untrusted process (ARCHITECTURE.md §6): it is
/// logged, never parsed, and stripped of control characters so it cannot
/// rewrite the terminal or forge log lines.
async fn drain_stderr(alias: String, stderr: tokio::process::ChildStderr) {
    let mut lines = BufReader::new(stderr).split(b'\n');
    loop {
        match lines.next_segment().await {
            Ok(Some(raw)) => {
                let line = sanitize_line(&raw);
                if !line.is_empty() {
                    tracing::debug!(target: "downstream.stderr", alias = %alias, "{line}");
                }
            }
            Ok(None) => break,
            Err(e) => {
                tracing::debug!(alias = %alias, error = %e, "stderr closed");
                break;
            }
        }
    }
}

fn sanitize_line(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(STDERR_LINE_MAX)]);
    text.trim_end_matches('\r')
        .chars()
        .map(|c| {
            if c.is_control() && c != '\t' {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_lines_lose_control_characters() {
        assert_eq!(sanitize_line(b"plain\r"), "plain");
        assert_eq!(sanitize_line(b"\x1b[2Jcleared"), "\u{fffd}[2Jcleared");
        assert_eq!(sanitize_line(b"tab\tkept"), "tab\tkept");
    }

    #[test]
    fn stderr_lines_are_capped() {
        let long = vec![b'x'; STDERR_LINE_MAX * 3];
        assert_eq!(sanitize_line(&long).len(), STDERR_LINE_MAX);
    }
    // That the hub's own environment stays out is asserted end to end in
    // tests/proxy.rs, against what the spawned child actually sees.
}
