//! One task per started server: spawn, handshake, health checks, restart with
//! backoff, and stop (BACKEND.md §2 `supervisor`, ARCHITECTURE.md §4).
//!
//! What this milestone leaves out: the reachability probe in front of every
//! start (ADR-0016) and the failure classification with its auth budget
//! (ADR-0017) arrive in a later M2 step. Until then every failure is a
//! transport failure, and a server goes from `Stopped` straight to `Starting`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use rmcp::ServiceError;
use rmcp::model::{ClientRequest, PingRequest};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::config::{ConfigValue, ServerConfig, StartPolicy, Transport};
use crate::downstream::{Downstream, StdioSpec};
use crate::ids::ServerId;
use crate::registry::{ErrorRecord, ReadyInfo, Registry, Session, Status};

/// How long one health check may take at most. A server busy with a long
/// call still answers a ping, so a few seconds are plenty. With a shorter
/// `pingIntervalSeconds` the interval is the bound: an answer has to arrive
/// before the next check is due.
pub const PING_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a running server is checked for having exited. Cheap: it reads a
/// flag the transport sets.
const EXIT_POLL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub struct SupervisorOptions {
    /// Per-server working directories go under `<work_root>/servers/<id>`
    /// unless a server sets its own `cwd`. `None` leaves the hub's own working
    /// directory, which only tests should rely on.
    pub work_root: Option<PathBuf>,
}

/// Why a server is being stopped. Both drain in-flight calls for
/// `drainGraceMs` first (ADR-0022); a crash or failed health check does not
/// get here, it cancels at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The user disabled, restarted or removed the server.
    User,
    /// The hub is shutting down.
    HubShutdown,
}

impl StopReason {
    fn describe(self) -> &'static str {
        match self {
            Self::User => "stopped by the user",
            Self::HubShutdown => "the hub is shutting down",
        }
    }
}

pub struct Supervisor {
    registry: Arc<Registry>,
    options: SupervisorOptions,
    tasks: Mutex<HashMap<ServerId, Task>>,
}

struct Task {
    stop: watch::Sender<Option<StopReason>>,
    handle: JoinHandle<()>,
}

impl Supervisor {
    pub fn new(registry: Arc<Registry>, options: SupervisorOptions) -> Arc<Self> {
        Arc::new(Self {
            registry,
            options,
            tasks: Mutex::new(HashMap::new()),
        })
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    /// Start every enabled server whose policy is `eager` (hub startup,
    /// ARCHITECTURE.md §3.1).
    pub fn start_eager(&self) {
        self.start_where(StartPolicy::Eager);
    }

    /// Start every enabled `lazy` server that has not run yet. Called when a
    /// client connects (ADR-0031); later connections find them running.
    pub fn start_lazy(&self) {
        self.start_where(StartPolicy::Lazy);
    }

    fn start_where(&self, policy: StartPolicy) {
        for view in self.registry.snapshot() {
            if view.config.enabled
                && view.config.start_policy == policy
                && view.state.status == Status::Stopped
            {
                self.start(&view.config.id);
            }
        }
    }

    /// Start one server's task unless one is already running. Returns whether
    /// a task was started.
    pub fn start(&self, id: &ServerId) -> bool {
        let Some(view) = self.registry.get(id) else {
            return false;
        };
        if !view.config.enabled {
            return false;
        }
        let mut tasks = self.lock_tasks();
        if tasks.get(id).is_some_and(|t| !t.handle.is_finished()) {
            return false;
        }
        let (stop, stop_rx) = watch::channel(None);
        let handle = tokio::spawn(run(
            self.registry.clone(),
            view.config,
            self.options.clone(),
            stop_rx,
        ));
        tasks.insert(id.clone(), Task { stop, handle });
        true
    }

    /// Stop one server, draining its in-flight calls first, and wait until
    /// it has stopped.
    pub async fn stop(&self, id: &ServerId, reason: StopReason) {
        let task = self.lock_tasks().remove(id);
        if let Some(task) = task {
            let _ = task.stop.send(Some(reason));
            if let Err(e) = task.handle.await {
                tracing::error!(error = %e, "a server task ended abnormally");
            }
        }
    }

    /// Stop every server, all at once, each draining for its own grace.
    pub async fn shutdown(&self) {
        let tasks: Vec<(ServerId, Task)> = self.lock_tasks().drain().collect();
        for (_, task) in &tasks {
            let _ = task.stop.send(Some(StopReason::HubShutdown));
        }
        for (id, task) in tasks {
            if let Err(e) = task.handle.await {
                tracing::error!(id = %id, error = %e, "a server task ended abnormally");
            }
        }
    }

    fn lock_tasks(&self) -> std::sync::MutexGuard<'_, HashMap<ServerId, Task>> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One server's life, from `Starting` until stopped or out of attempts.
async fn run(
    registry: Arc<Registry>,
    config: ServerConfig,
    options: SupervisorOptions,
    mut stop: watch::Receiver<Option<StopReason>>,
) {
    let id = config.id.clone();

    // A configuration this milestone cannot run will not get better by
    // retrying: fail once, with the reason, and wait for a stop.
    let spec = match stdio_spec(&config, &options) {
        Ok(spec) => spec,
        Err(message) => {
            registry.transition(&id, Status::Failed, |s| {
                s.next_retry_at = None;
                s.last_error = Some(ErrorRecord {
                    message,
                    at: Utc::now(),
                });
            });
            let _ = stopped(&mut stop).await;
            registry.transition(&id, Status::Stopped, |_| {});
            return;
        }
    };

    let mut failures: u32 = 0;
    loop {
        registry.transition(&id, Status::Starting, |s| s.next_retry_at = None);

        let start_timeout = Duration::from_millis(config.limits.start_timeout_ms);
        let started = tokio::select! {
            reason = stopped(&mut stop) => {
                registry.transition(&id, Status::Stopped, |_| {});
                tracing::debug!(alias = %config.alias, reason = reason.describe(), "stopped while starting");
                return;
            }
            started = tokio::time::timeout(start_timeout, start(&config, &spec)) => started,
        };

        let error = match started {
            Ok(Ok((downstream, session, info))) => {
                registry.ready(&id, session.clone(), info);
                failures = 0;
                match watch_running(&registry, &config, downstream, &session, &mut stop).await {
                    Ended::Stopped => {
                        registry.transition(&id, Status::Stopped, |_| {});
                        return;
                    }
                    Ended::Failed(message) => message,
                }
            }
            Ok(Err(message)) => message,
            Err(_) => format!(
                "did not finish starting within {} s",
                start_timeout.as_secs_f32()
            ),
        };

        failures += 1;
        let limit = config.restart.max_consecutive_failures;
        let backoff = (failures < limit).then(|| {
            full_jitter(
                config.restart.initial_backoff_ms,
                config.restart.max_backoff_ms,
                failures,
            )
        });
        registry.transition(&id, Status::Failed, |s| {
            s.consecutive_failures = failures;
            s.next_retry_at = backoff.map(|b| Instant::now() + b);
            s.last_error = Some(ErrorRecord {
                message: error,
                at: Utc::now(),
            });
        });

        let Some(backoff) = backoff else {
            tracing::warn!(alias = %config.alias, failures, "giving up until restarted by hand");
            // Stay `Failed`, but still honour a stop.
            let _ = stopped(&mut stop).await;
            registry.transition(&id, Status::Stopped, |_| {});
            return;
        };
        tokio::select! {
            _ = stopped(&mut stop) => {
                registry.transition(&id, Status::Stopped, |_| {});
                return;
            }
            () = tokio::time::sleep(backoff) => {}
        }
    }
}

/// Resolves once a stop is requested. If the sender is gone the hub is going
/// away without a word; treat that as a shutdown.
async fn stopped(stop: &mut watch::Receiver<Option<StopReason>>) -> StopReason {
    loop {
        if let Some(reason) = *stop.borrow_and_update() {
            return reason;
        }
        if stop.changed().await.is_err() {
            return StopReason::HubShutdown;
        }
    }
}

async fn start(
    config: &ServerConfig,
    spec: &StdioSpec,
) -> Result<(Downstream, Arc<Session>, ReadyInfo), String> {
    let downstream = Downstream::start(spec).await.map_err(|e| e.to_string())?;
    let tools = downstream.list_tools().await.map_err(|e| e.to_string())?;
    let session = Arc::new(Session::new(&config.alias, downstream.peer(), tools));
    let info = ReadyInfo {
        server_info: downstream.server_info(),
        protocol_version: downstream.protocol_version(),
    };
    tracing::info!(alias = %config.alias, tools = session.tools().len(), "exposed view built");
    Ok((downstream, session, info))
}

/// The process to start for a stdio server. Remote transports and secret
/// references are refused with a message rather than half-supported.
fn stdio_spec(config: &ServerConfig, options: &SupervisorOptions) -> Result<StdioSpec, String> {
    let stdio = match &config.transport {
        Transport::Stdio(stdio) => stdio,
        Transport::Http(_) | Transport::Sse(_) => {
            return Err(
                "remote (HTTP) servers are not supported yet; they arrive later in M2".to_owned(),
            );
        }
    };
    let mut env = Vec::with_capacity(stdio.env.len());
    for (key, value) in &stdio.env {
        match value {
            ConfigValue::Literal(literal) => {
                env.push((OsString::from(key), OsString::from(&literal.value)));
            }
            ConfigValue::Secret(secret) => {
                return Err(format!(
                    "env {key} refers to the secret {:?}, but the secret store arrives with M3; use a literal value until then",
                    secret.reference.0
                ));
            }
        }
    }
    let cwd = stdio.cwd.clone().or_else(|| {
        options
            .work_root
            .as_ref()
            .map(|root| root.join("servers").join(config.id.as_str()))
    });
    Ok(StdioSpec {
        alias: config.alias.clone(),
        command: stdio.command.clone(),
        args: stdio.args.iter().map(OsString::from).collect(),
        env,
        cwd,
    })
}

enum Ended {
    Stopped,
    Failed(String),
}

/// A running server until it is stopped or fails: exits are noticed within
/// [`EXIT_POLL`], and an MCP ping every `pingIntervalSeconds` checks that it
/// still answers.
async fn watch_running(
    registry: &Registry,
    config: &ServerConfig,
    downstream: Downstream,
    session: &Session,
    stop: &mut watch::Receiver<Option<StopReason>>,
) -> Ended {
    let id = &config.id;
    let interval = Duration::from_secs(u64::from(config.health.ping_interval_seconds.max(1)));
    let ping_timeout = interval.min(PING_TIMEOUT);
    let threshold = config.health.failure_threshold.max(1);
    let mut pings = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    pings.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut exits = tokio::time::interval(EXIT_POLL);
    let mut missed: u32 = 0;

    loop {
        tokio::select! {
            reason = stopped(stop) => {
                registry.transition(id, Status::Stopping, |_| {});
                let grace = Duration::from_millis(config.limits.drain_grace_ms);
                let running = session.calls_in_flight();
                if running > 0 {
                    tracing::info!(alias = %config.alias, calls = running, reason = reason.describe(), "waiting for calls to finish");
                }
                if !session.drain(grace).await {
                    tracing::warn!(alias = %config.alias, calls = session.calls_in_flight(), "calls still running after the grace period; cancelling them");
                }
                downstream.shutdown().await;
                return Ended::Stopped;
            }
            _ = exits.tick() => {
                if downstream.is_closed() {
                    // Dropping the downstream kills whatever is left of it;
                    // calls still waiting get a closed-transport error.
                    return Ended::Failed(
                        "the connection to the server closed; the process exited or stopped answering on stdio".to_owned(),
                    );
                }
            }
            _ = pings.tick() => {
                match ping(&downstream, ping_timeout).await {
                    Ok(()) => {
                        missed = 0;
                        let degraded = registry.get(id).is_some_and(|v| v.state.status == Status::Degraded);
                        if degraded {
                            registry.transition(id, Status::Ready, |_| {});
                        }
                    }
                    Err(reason) => {
                        missed += 1;
                        if missed >= threshold {
                            return Ended::Failed(format!(
                                "did not answer {missed} health checks in a row: {reason}"
                            ));
                        }
                        tracing::warn!(alias = %config.alias, missed, reason = %reason, "health check failed");
                        registry.degrade(id);
                    }
                }
            }
        }
    }
}

/// An MCP ping. Under protocol `2026-07-28`, which drops `ping`, the server's
/// method-not-found answer proves just as well that it is alive: any JSON-RPC
/// response passes, only silence or a closed transport fails.
async fn ping(downstream: &Downstream, timeout: Duration) -> Result<(), String> {
    let request = ClientRequest::PingRequest(PingRequest::default());
    match tokio::time::timeout(timeout, downstream.peer().send_request(request)).await {
        Ok(Ok(_) | Err(ServiceError::McpError(_))) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("no answer within {} s", timeout.as_secs_f32())),
    }
}

/// Exponential backoff with full jitter (BACKEND.md §2 `supervisor`): a random
/// delay between zero and `initial · 2^(attempt-1)`, capped at `max`.
fn full_jitter(initial_ms: u64, max_ms: u64, attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(32);
    let ceiling = initial_ms.saturating_mul(1u64 << exponent).min(max_ms);
    Duration::from_millis(random_below(ceiling.saturating_add(1)))
}

fn random_below(bound: u64) -> u64 {
    let mut bytes = [0u8; 8];
    // Jitter needs no cryptographic quality; without randomness, no jitter.
    if getrandom::fill(&mut bytes).is_err() {
        return bound.saturating_sub(1);
    }
    u64::from_le_bytes(bytes) % bound.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_is_capped() {
        for _ in 0..100 {
            assert!(full_jitter(1000, 60_000, 1) <= Duration::from_millis(1000));
            assert!(full_jitter(1000, 60_000, 3) <= Duration::from_millis(4000));
            assert!(full_jitter(1000, 60_000, 40) <= Duration::from_millis(60_000));
        }
        assert_eq!(full_jitter(0, 0, 5), Duration::ZERO);
    }

    #[test]
    fn jitter_spreads() {
        let samples: std::collections::HashSet<Duration> =
            (0..50).map(|_| full_jitter(1000, 60_000, 4)).collect();
        assert!(samples.len() > 10, "{samples:?}");
    }
}
