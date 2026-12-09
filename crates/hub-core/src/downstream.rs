//! The client side towards one downstream stdio server (ARCHITECTURE.md §2.1
//! `client`, BACKEND.md §5).
//!
//! Spawning follows the rules that cannot be relaxed later without an ADR: an
//! argv vector and no shell, an environment built from scratch, a program the
//! hub resolved itself (`launch`, ADR-0030), a working directory of its own,
//! and a job object or process group so the child dies with the hub.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use process_wrap::tokio::CommandWrap;
use rmcp::model::{Implementation, ServerNotification, SubscriptionFilter, Tool};
use rmcp::service::{NotificationContext, RunningService, ServiceExt};
use rmcp::transport::TokioChildProcess;
use rmcp::{ClientHandler, Peer, RoleClient};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::AliasError;
use crate::launch::{self, Launch, LaunchError, RunNpmPrefix};
use crate::naming::validate_alias;
use crate::registry::StderrTail;

/// How long the MCP handshake with a freshly started server may take.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest stderr line the hub keeps; the rest of an over-long line is dropped.
const STDERR_LINE_MAX: usize = 4096;

/// What to start, rendered from a server's `config.json` entry by the
/// supervisor.
#[derive(Debug, Clone)]
pub struct StdioSpec {
    pub alias: String,
    /// A bare program name looked up on the child's `PATH`, or an absolute
    /// path (`launch::resolve`).
    pub command: String,
    pub args: Vec<OsString>,
    /// The server's own declared environment, on top of the minimal base.
    pub env: Vec<(OsString, OsString)>,
    /// Working directory; created if missing. `None` keeps the hub's own, which
    /// only tests should rely on.
    pub cwd: Option<PathBuf>,
    /// Where stderr lines are kept, besides the debug log.
    pub stderr: Option<Arc<StderrTail>>,
}

#[derive(Debug, thiserror::Error)]
pub enum DownstreamError {
    #[error("invalid alias {alias:?}: {source}")]
    Alias { alias: String, source: AliasError },
    #[error("[{alias}] {source}")]
    Launch { alias: String, source: LaunchError },
    #[error("[{alias}] starting was interrupted: the hub is shutting down")]
    Interrupted { alias: String },
    #[error("[{alias}] could not create the working directory {}: {source}", cwd.display())]
    WorkDir {
        alias: String,
        cwd: PathBuf,
        source: std::io::Error,
    },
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
    service: RunningService<RoleClient, Events>,
    tools_changed: Arc<Notify>,
    /// Protocol `2026-07-28` delivers `list_changed` on a subscription.
    _listener: Option<AbortOnDrop>,
}

/// What the hub listens to from a downstream server. Everything else it may
/// send is left to the SDK's defaults.
#[derive(Clone)]
struct Events {
    tools_changed: Arc<Notify>,
}

impl ClientHandler for Events {
    /// Untrusted like everything else the server sends: a flood of these
    /// collapses into one pending re-list, never a queue.
    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.tools_changed.notify_one();
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Downstream {
    /// Spawn the process and complete the handshake.
    pub async fn start(spec: &StdioSpec) -> Result<Self, DownstreamError> {
        validate_alias(&spec.alias).map_err(|source| DownstreamError::Alias {
            alias: spec.alias.clone(),
            source,
        })?;
        let alias = spec.alias.clone();

        let mut env = inherited_env();
        env.extend(spec.env.iter().cloned());
        if let Some(cwd) = &spec.cwd {
            std::fs::create_dir_all(cwd).map_err(|source| DownstreamError::WorkDir {
                alias: alias.clone(),
                cwd: cwd.clone(),
                source,
            })?;
        }

        // Resolution reads files and, for Node's bundled npx.cmd, runs node
        // once; keep it off the async workers.
        let launch = {
            let (command, env, cwd) = (spec.command.clone(), env.clone(), spec.cwd.clone());
            tokio::task::spawn_blocking(move || {
                let npm_prefix = RunNpmPrefix::new(env.clone(), cwd);
                launch::resolve(&command, &env, &npm_prefix)
            })
            .await
            // Cancelled when the runtime shuts down mid-start.
            .map_err(|_| DownstreamError::Interrupted {
                alias: alias.clone(),
            })?
            .map_err(|source| DownstreamError::Launch {
                alias: alias.clone(),
                source,
            })?
        };
        let program = launch.program.display().to_string();
        tracing::info!(
            alias = %alias,
            program = %program,
            shim = ?launch.shim,
            "starting downstream"
        );

        let command = build_command(&launch, spec, env);
        let (transport, stderr) = TokioChildProcess::builder(command)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| DownstreamError::Spawn {
                alias: alias.clone(),
                program,
                source,
            })?;

        if let Some(stderr) = stderr {
            tokio::spawn(drain_stderr(alias.clone(), stderr, spec.stderr.clone()));
        }

        let tools_changed = Arc::new(Notify::new());
        let events = Events {
            tools_changed: tools_changed.clone(),
        };
        let service = match tokio::time::timeout(HANDSHAKE_TIMEOUT, events.serve(transport)).await {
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
        let listener = listen_for_changes(&alias, &service, &tools_changed);
        Ok(Self {
            alias,
            service,
            tools_changed,
            _listener: listener,
        })
    }

    /// Signalled when the server says its tools changed. Notifications that
    /// arrive while nobody waits are kept as one.
    pub fn tools_changed(&self) -> &Notify {
        &self.tools_changed
    }

    pub fn alias(&self) -> &str {
        &self.alias
    }

    /// The handle requests go through. Cheap to clone, safe to share.
    pub fn peer(&self) -> Peer<RoleClient> {
        self.service.peer().clone()
    }

    /// Name and version the server reported in its handshake.
    pub fn server_info(&self) -> Option<Implementation> {
        self.service
            .peer_info()
            .and_then(|info| info.server_info.clone())
    }

    /// The protocol revision negotiated in the handshake.
    pub fn protocol_version(&self) -> Option<String> {
        self.service
            .peer_info()
            .map(|info| info.protocol_version.as_str().to_owned())
    }

    /// Whether the connection is gone: the process exited or closed stdio.
    pub fn is_closed(&self) -> bool {
        self.service.peer().is_transport_closed()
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

/// argv only, no shell, explicit environment (BACKEND.md §5): the resolved
/// program, the shim's leading arguments, then the configured ones; the base
/// environment, the server's own, then what the shim would have changed.
fn build_command(launch: &Launch, spec: &StdioSpec, env: Vec<(OsString, OsString)>) -> CommandWrap {
    let mut command = tokio::process::Command::new(&launch.program);
    command
        .args(&launch.leading_args)
        .args(&spec.args)
        .env_clear()
        .envs(env)
        .envs(launch.env.iter().cloned());
    if let Some(cwd) = &spec.cwd {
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
    wrapped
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

/// Under protocol `2026-07-28` a server sends `list_changed` only on a
/// `subscriptions/listen` request, and only if it advertised the capability.
/// Earlier revisions send it unasked, to [`Events`].
fn listen_for_changes(
    alias: &str,
    service: &RunningService<RoleClient, Events>,
    tools_changed: &Arc<Notify>,
) -> Option<AbortOnDrop> {
    let info = service.peer_info()?;
    if info.protocol_version.has_initialize() {
        return None;
    }
    let announces = info
        .capabilities
        .tools
        .as_ref()
        .and_then(|t| t.list_changed)
        .unwrap_or(false);
    if !announces {
        return None;
    }
    let (alias, peer, tools_changed) = (
        alias.to_owned(),
        service.peer().clone(),
        tools_changed.clone(),
    );
    Some(AbortOnDrop(tokio::spawn(async move {
        let filter = SubscriptionFilter::builder().tools_list_changed().build();
        let mut subscription = match peer.listen(filter).await {
            Ok(subscription) => subscription,
            Err(e) => {
                tracing::warn!(alias = %alias, error = %e, "could not subscribe to tool list changes; its tools stay as first listed");
                return;
            }
        };
        while let Ok(Some(notification)) = subscription.next().await {
            if matches!(
                notification,
                ServerNotification::ToolListChangedNotification(_)
            ) {
                tools_changed.notify_one();
            }
        }
    })))
}

/// stderr is opaque text from an untrusted process (ARCHITECTURE.md §6): it is
/// kept and logged, never parsed, and stripped of control characters so it
/// cannot rewrite the terminal or forge log lines.
async fn drain_stderr(
    alias: String,
    stderr: tokio::process::ChildStderr,
    tail: Option<Arc<StderrTail>>,
) {
    let mut lines = BufReader::new(stderr).split(b'\n');
    loop {
        match lines.next_segment().await {
            Ok(Some(raw)) => {
                let line = sanitize_line(&raw);
                if !line.is_empty() {
                    tracing::debug!(target: "downstream.stderr", alias = %alias, "{line}");
                    if let Some(tail) = &tail {
                        tail.push(line);
                    }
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
