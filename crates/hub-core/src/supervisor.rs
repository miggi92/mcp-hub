//! One task per started server: probe, spawn, handshake, health checks,
//! restart with backoff, and stop (BACKEND.md §2 `supervisor`,
//! ARCHITECTURE.md §4).
//!
//! Every start and every retry is preceded by a credential-free reachability
//! probe when the server declares one (ADR-0016); an unreachable server waits
//! in `Unreachable` and is probed again until it answers. Every failure is
//! classified before it is retried (ADR-0017, ADR-0034): a login failure
//! blocks the server, and so does a failure the hub cannot place once the
//! server's budget of possible login failures is spent. The budget lives in
//! `state.json`, so a hub restart neither resets nor spends it.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use rmcp::ServiceError;
use rmcp::model::{ClientRequest, PingRequest};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::auth::{self, Class, LoginWatch, Stage};
use crate::calls::{CallKind, CallLog, NewCall, Origin, Outcome};
use crate::config::{
    AuthKind, ConfigChange, ConfigValue, ConfigWatcher, SecretRef, ServerConfig, Settings,
    StartPolicy, Transport,
};
use crate::downstream::{Downstream, DownstreamError, FrameTap, StdioSpec};
use crate::ids::ServerId;
use crate::probe::{self, ProbeTarget};
use crate::redact::{self, Redactor};
use crate::registry::{
    Catalog, ErrorRecord, ProbeRecord, ReadyInfo, Registry, Session, Status, StderrTail,
};
use crate::remote::HttpSpec;
use crate::secrets::{MemoryStore, Secret, SecretError, SecretStore, StoreStatus};
use crate::state::{AuthRecord, StateStore};

/// How long one health check may take at most. A server busy with a long
/// call still answers a ping, so a few seconds are plenty. With a shorter
/// `pingIntervalSeconds` the interval is the bound: an answer has to arrive
/// before the next check is due.
pub const PING_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a running server is checked for having exited. Cheap: it reads a
/// flag the transport sets.
const EXIT_POLL: Duration = Duration::from_millis(200);

/// How long re-listing a server's tools after its `list_changed` may take.
const RELIST_TIMEOUT: Duration = Duration::from_secs(30);

/// The least time between two re-lists of one server. A server that floods
/// `list_changed` gets one re-list per period, not one per notification.
const RELIST_SPACING: Duration = Duration::from_millis(250);

/// How long a failed run's stderr may take to arrive before the failure is
/// classified without the rest of it.
const STDERR_SETTLE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct SupervisorOptions {
    /// Per-server working directories go under `<work_root>/servers/<id>`
    /// unless a server sets its own `cwd`. `None` leaves the hub's own working
    /// directory, which only tests should rely on.
    pub work_root: Option<PathBuf>,
    /// `settings.reachability.probeTimeoutMs`, for probes that set none.
    pub probe_timeout: Duration,
    /// `settings.reachability.reprobeIntervalSeconds`.
    pub reprobe_interval: Duration,
    /// Each server's login budget (ADR-0034).
    pub state: Arc<StateStore>,
    /// Where `kind: secret` values come from (ADR-0039).
    pub secrets: Arc<dyn SecretStore>,
}

impl Default for SupervisorOptions {
    fn default() -> Self {
        Self {
            work_root: None,
            probe_timeout: Duration::from_millis(3000),
            reprobe_interval: Duration::from_secs(60),
            state: Arc::new(StateStore::in_memory()),
            secrets: Arc::new(MemoryStore::default()),
        }
    }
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
    /// A server that uses the same secret was blocked after a failed login
    /// (ADR-0061): this one stops before it tries the same credential.
    SharedLogin,
}

impl StopReason {
    fn describe(self) -> &'static str {
        match self {
            Self::User => "stopped by the user",
            Self::HubShutdown => "the hub is shutting down",
            Self::SharedLogin => "a server with the same credential failed to log in",
        }
    }
}

/// The running servers' tasks, shared with them so a blocked server can stop
/// the ones that use its credential (ADR-0061).
type Tasks = Arc<Mutex<HashMap<ServerId, Task>>>;

fn lock(tasks: &Tasks) -> std::sync::MutexGuard<'_, HashMap<ServerId, Task>> {
    tasks.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Supervisor {
    registry: Arc<Registry>,
    options: SupervisorOptions,
    tasks: Tasks,
    /// Set once a client has connected: from then on `lazy` servers start
    /// like `eager` ones, including ones added later (ADR-0031).
    lazy_released: AtomicBool,
}

struct Task {
    stop: watch::Sender<Option<StopReason>>,
    handle: JoinHandle<()>,
}

impl Supervisor {
    /// Login blocks recorded in `state.json` are restored here, before any
    /// server starts (ARCHITECTURE.md §3.1 step 4).
    pub fn new(registry: Arc<Registry>, options: SupervisorOptions) -> Arc<Self> {
        let supervisor = Arc::new(Self {
            registry,
            options,
            tasks: Arc::new(Mutex::new(HashMap::new())),
            lazy_released: AtomicBool::new(false),
        });
        for view in supervisor.registry.snapshot() {
            supervisor.restore_auth(&view.config);
        }
        supervisor
    }

    /// Mirror a server's login budget into the registry, and block it if the
    /// record says so. If `state.json` could not be read, a server with
    /// credentials is blocked: its earlier failures are unknown (ADR-0034).
    fn restore_auth(&self, config: &ServerConfig) {
        let state = &self.options.state;
        let mut record = state.auth(&config.id);
        if let Some(why) = state.unreadable()
            && !record.is_blocked()
            && auth::has_credentials(config)
        {
            record = state.update_auth(&config.id, |r| {
                r.blocked_since = Some(Utc::now());
                r.reason = Some(format!(
                    "{why}, so earlier failed logins are unknown. Fix or delete that file and \
                     restart the hub, or change this server's arguments or environment"
                ));
            });
        }
        let blocked = record.is_blocked();
        self.registry.update_state(&config.id, |s| s.auth = record);
        if blocked && config.enabled {
            self.registry
                .transition(&config.id, Status::AuthBlocked, |_| {});
        }
    }

    fn is_blocked(&self, id: &ServerId) -> bool {
        self.options.state.auth(id).is_blocked()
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
    /// client connects (ADR-0031); later connections find them running. Cheap
    /// to call again: only the first call does anything.
    pub fn start_lazy(&self) {
        if !self.lazy_released.swap(true, Ordering::SeqCst) {
            self.start_where(StartPolicy::Lazy);
        }
    }

    /// Whether a server with this configuration starts without being asked:
    /// enabled, and `eager`, or `lazy` once a client has connected.
    fn starts_by_itself(&self, config: &ServerConfig) -> bool {
        config.enabled
            && match config.start_policy {
                StartPolicy::Eager => true,
                StartPolicy::Lazy => self.lazy_released.load(Ordering::SeqCst),
                StartPolicy::Manual => false,
            }
    }

    fn has_task(&self, id: &ServerId) -> bool {
        self.lock_tasks()
            .get(id)
            .is_some_and(|t| !t.handle.is_finished())
    }

    /// Stop a server and start it again, with its failure count reset. False
    /// if there is no such server, it is disabled, or it is blocked after a
    /// failed login: only a change to its credential lifts that (ADR-0034).
    pub async fn restart(&self, id: &ServerId) -> bool {
        match self.registry.get(id) {
            Some(view) if view.config.enabled && !self.is_blocked(id) => {}
            _ => return false,
        }
        self.stop(id, StopReason::User).await;
        self.start(id)
    }

    /// The user's explicit "try again" for a server blocked after a failed
    /// login (ADR-0017, ADR-0034): its login budget starts afresh and it
    /// starts once more, spending one attempt. False if it is not blocked,
    /// is disabled, or does not exist.
    pub async fn try_again(&self, id: &ServerId) -> bool {
        match self.registry.get(id) {
            Some(view) if view.config.enabled && self.is_blocked(id) => {}
            _ => return false,
        }
        tracing::info!(id = %id, "try again: the login budget starts afresh");
        self.stop(id, StopReason::User).await;
        self.options.state.forget(id);
        self.registry
            .update_state(id, |s| s.auth = AuthRecord::default());
        self.registry.transition(id, Status::Stopped, |s| {
            s.consecutive_failures = 0;
            s.next_retry_at = None;
        });
        self.start(id)
    }

    /// A sign-in for a server that signs in with OAuth has completed (ADR-0055):
    /// it starts again with the new tokens, and a login block it had from
    /// before is lifted, since signing in is the person's own action. False
    /// if it is disabled or does not exist.
    pub async fn signed_in(&self, id: &ServerId) -> bool {
        match self.registry.get(id) {
            Some(view) if view.config.enabled => {}
            _ => return false,
        }
        if self.is_blocked(id) {
            self.try_again(id).await
        } else {
            self.stop(id, StopReason::User).await;
            self.start(id)
        }
    }

    /// Bring the running set in line with `servers`, the `servers` of a
    /// freshly loaded `config.json` (ARCHITECTURE.md §3.3, ADR-0032):
    ///
    /// - a removed server is stopped, then forgotten;
    /// - an added one starts if its policy says so;
    /// - a disabled one is stopped, an enabled one started;
    /// - a change to what runs (command, environment, health, …) restarts a
    ///   running server; a change to its name or notes does not.
    ///
    /// Stops drain in-flight calls first (ADR-0022), so this can take up to
    /// the longest `drainGraceMs` involved.
    pub async fn apply(&self, servers: Vec<ServerConfig>) {
        let mut wanted: BTreeMap<ServerId, ServerConfig> = servers
            .into_iter()
            .map(|config| (config.id.clone(), config))
            .collect();
        let current = self.registry.snapshot();

        let mut stops = Vec::new();
        let mut starts = Vec::new();
        for view in &current {
            let id = &view.config.id;
            let Some(new) = wanted.remove(id) else {
                stops.push((id.clone(), Change::Remove));
                continue;
            };
            let old = &view.config;
            if *old == new {
                continue;
            }
            let restart = needs_restart(old, &new);
            let enabled = new.enabled;
            let was_enabled = old.enabled;
            self.registry.update_config(new.clone());
            // Editing what the login is made of lifts a login block; any
            // other edit leaves the budget as it is (ADR-0034, ADR-0057).
            if login_inputs_changed(&old.transport, &new.transport)
                && self.options.state.auth(id) != AuthRecord::default()
            {
                tracing::info!(alias = %new.alias, "what the login is made of changed; the login budget starts afresh");
                self.options.state.forget(id);
                self.registry
                    .update_state(id, |s| s.auth = AuthRecord::default());
                if enabled && view.state.status == Status::AuthBlocked {
                    self.registry.transition(id, Status::Stopped, |s| {
                        s.consecutive_failures = 0;
                        s.next_retry_at = None;
                    });
                }
            }
            if was_enabled && !enabled {
                stops.push((id.clone(), Change::Disable));
            } else if !was_enabled && enabled {
                if self.is_blocked(id) {
                    self.registry.transition(id, Status::AuthBlocked, |_| {});
                    continue;
                }
                self.registry.transition(id, Status::Stopped, |s| {
                    s.consecutive_failures = 0;
                    s.next_retry_at = None;
                });
                starts.push((new, false));
            } else if enabled && restart && self.has_task(id) {
                // It was running, so it runs again, whatever its policy.
                stops.push((id.clone(), Change::Restart));
                starts.push((new, true));
            } else if enabled && !self.has_task(id) {
                // A policy change, say from manual to eager.
                starts.push((new, false));
            }
        }
        for (_, new) in wanted {
            self.registry.insert(new.clone());
            self.restore_auth(&new);
            starts.push((new, false));
        }

        let stopping = stops.iter().map(|(id, _)| self.stop(id, StopReason::User));
        for_all(stopping).await;
        for (id, change) in stops {
            match change {
                Change::Remove => {
                    self.registry.remove(&id);
                    self.options.state.forget(&id);
                }
                Change::Disable => self.registry.transition(&id, Status::Disabled, |s| {
                    s.next_retry_at = None;
                }),
                Change::Restart => {}
            }
        }
        for (config, was_running) in starts {
            let stopped = self
                .registry
                .get(&config.id)
                .is_some_and(|v| v.state.status == Status::Stopped);
            if stopped && (was_running || self.starts_by_itself(&config)) {
                self.start(&config.id);
            }
        }
    }

    /// Apply every change to `config.json` as it happens. Runs until dropped.
    pub async fn follow_config(&self, mut watcher: ConfigWatcher, mut settings: Settings) {
        loop {
            match watcher.changed().await {
                ConfigChange::Loaded(config) => {
                    tracing::info!("config.json changed; applying it");
                    self.registry.set_config_issue(None);
                    // The call log follows at once (ADR-0014); the other
                    // settings at the next start.
                    if config.settings.call_log != settings.call_log {
                        tracing::info!("call log settings changed; applying them");
                        self.registry
                            .calls()
                            .configure(config.settings.call_log.clone());
                    }
                    let mut rest = config.settings.clone();
                    rest.call_log.clone_from(&settings.call_log);
                    if rest != settings {
                        tracing::warn!("changed settings take effect when the hub starts next");
                    }
                    settings = config.settings;
                    self.apply(config.servers).await;
                }
                ConfigChange::Invalid(e) => {
                    tracing::error!(error = %e, "config.json changed but cannot be loaded; the servers keep running as before");
                    self.registry.set_config_issue(Some(ErrorRecord {
                        message: format!(
                            "config.json was changed but cannot be loaded, so the servers keep running as configured before. {e}"
                        ),
                        at: Utc::now(),
                    }));
                }
                ConfigChange::Missing => {
                    tracing::warn!("config.json is gone; the servers keep running as before");
                    self.registry.set_config_issue(Some(ErrorRecord {
                        message:
                            "config.json is gone, so the servers keep running as configured before"
                                .to_owned(),
                        at: Utc::now(),
                    }));
                }
            }
        }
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
        if !view.config.enabled || self.is_blocked(id) {
            return false;
        }
        let mut tasks = self.lock_tasks();
        if tasks.get(id).is_some_and(|t| !t.handle.is_finished()) {
            return false;
        }
        let (stop, stop_rx) = watch::channel(None);
        let stderr = self.registry.stderr(id);
        let registry = self.registry.clone();
        let state = self.options.state.clone();
        let task_id = id.clone();
        let run = run(
            self.registry.clone(),
            view.config,
            self.options.clone(),
            stderr,
            stop_rx,
            self.tasks.clone(),
        );
        let handle = tokio::spawn(async move {
            run.await;
            // Stopped because a server with the same credential was blocked
            // (ADR-0061): it ends blocked too, not merely stopped.
            end_blocked(&registry, &state, &task_id);
        });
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
        lock(&self.tasks)
    }
}

#[derive(Debug, Clone, Copy)]
enum Change {
    Remove,
    Disable,
    Restart,
}

/// Whether running `new` means running something else than `old`. What only
/// describes a server, or is read afresh on every call, does not count.
fn needs_restart(old: &ServerConfig, new: &ServerConfig) -> bool {
    let mut same = new.clone();
    same.display_name.clone_from(&old.display_name);
    same.description.clone_from(&old.description);
    same.tags.clone_from(&old.tags);
    same.origin.clone_from(&old.origin);
    same.created_at = old.created_at;
    same.updated_at = old.updated_at;
    same.enabled = old.enabled;
    same.start_policy = old.start_policy;
    same.limits.call_timeout_ms = old.limits.call_timeout_ms;
    // The call log reads the level per call (ADR-0014).
    same.call_log.clone_from(&old.call_log);
    same != *old
}

/// Run futures concurrently and wait for all of them.
async fn for_all<F: std::future::Future<Output = ()>>(futures: impl IntoIterator<Item = F>) {
    let mut pending: Vec<std::pin::Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    std::future::poll_fn(|cx| {
        pending.retain_mut(|f| f.as_mut().poll(cx).is_pending());
        if pending.is_empty() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
}

/// One server's life, from `Starting` until stopped or out of attempts.
async fn run(
    registry: Arc<Registry>,
    config: ServerConfig,
    options: SupervisorOptions,
    stderr: Option<Arc<StderrTail>>,
    mut stop: watch::Receiver<Option<StopReason>>,
    tasks: Tasks,
) {
    let id = config.id.clone();

    // A configuration this milestone cannot run will not get better by
    // retrying: fail once, with the reason, and wait for a stop. That
    // includes a secret that is not set, before anything is probed. The
    // values read here are dropped at once; each start reads them again. A
    // locked store is not a failure: the server waits for it (ADR-0039).
    let secrets = loop {
        let secrets = resolve_secrets(&config, options.secrets.clone()).await;
        if !is_locked(&secrets) {
            break secrets;
        }
        drop(secrets);
        if let Some(reason) = wait_for_unlock(&registry, &id, &options, &mut stop).await {
            registry.transition(&id, Status::Stopped, |_| {});
            tracing::debug!(alias = %config.alias, reason = reason.describe(), "stopped while waiting for the secret store");
            return;
        }
    };
    let is_process = match spec_for(&config, &options, stderr.clone(), Arc::default(), &secrets) {
        Ok(spec) => matches!(spec, Spec::Stdio(_)),
        Err(NotRunnable::Fails(message)) => {
            return fail_for_good(&registry, &id, message, &mut stop).await;
        }
        Err(NotRunnable::NeedsAuth(message)) => {
            return wait_for_sign_in(&registry, &id, message, &mut stop).await;
        }
    };
    drop(secrets);

    let target = probe::target_for(&config);
    // Only a process has stderr to read; a remote server's failure is all in
    // its error.
    let stderr = stderr.filter(|_| is_process);
    let patterns = auth::failure_patterns(&config);
    let credentials = auth::has_credentials(&config);
    let state = options.state.clone();
    if credentials && patterns.is_empty() {
        tracing::warn!(
            alias = %config.alias,
            "this server has credentials but no auth.failurePatterns: a failed login while it \
             runs cannot be recognised, so nothing stops it from spending more attempts (ADR-0038)"
        );
    }

    let mut redactor = RunRedactor::new(registry.calls().clone(), id.clone());
    let mut failures: u32 = 0;
    loop {
        // Probe first, every start and every retry (ADR-0016).
        if let Some(target) = &target
            && let Some(reason) =
                probe_until_reachable(&registry, &config, target, &options, &mut stop).await
        {
            registry.transition(&id, Status::Stopped, |s| s.next_probe_at = None);
            tracing::debug!(alias = %config.alias, reason = reason.describe(), "stopped while probing");
            return;
        }

        registry.transition(&id, Status::Starting, |s| s.next_retry_at = None);
        // Marks where one run's output ends and the next begins.
        let run_no = stderr.as_ref().map_or(0, |stderr| {
            stderr.begin_run(format!(
                "--- starting at {} ---",
                Utc::now().format("%Y-%m-%d %H:%M:%S UTC")
            ))
        });

        // Secrets are read for this start only, and dropped with `spec` at the
        // end of this pass (ADR-0039). What the run must not show is masked
        // from here on, the handshake included.
        let secrets = resolve_secrets(&config, options.secrets.clone()).await;
        if is_locked(&secrets) {
            // Locked since the last start: wait, then probe and start afresh.
            drop(secrets);
            if let Some(reason) = wait_for_unlock(&registry, &id, &options, &mut stop).await {
                registry.transition(&id, Status::Stopped, |_| {});
                tracing::debug!(alias = %config.alias, reason = reason.describe(), "stopped while waiting for the secret store");
                return;
            }
            continue;
        }
        redactor.set(Arc::new(redactor_for(&config, &secrets)));
        let spec = match spec_for(
            &config,
            &options,
            stderr.clone(),
            redactor.current(),
            &secrets,
        ) {
            Ok(spec) => spec,
            Err(NotRunnable::Fails(message)) => {
                return fail_for_good(&registry, &id, message, &mut stop).await;
            }
            Err(NotRunnable::NeedsAuth(message)) => {
                return wait_for_sign_in(&registry, &id, message, &mut stop).await;
            }
        };
        drop(secrets);

        let start_timeout = Duration::from_millis(config.limits.start_timeout_ms);
        let started = tokio::select! {
            reason = stopped(&mut stop) => {
                registry.transition(&id, Status::Stopped, |_| {});
                tracing::debug!(alias = %config.alias, reason = reason.describe(), "stopped while starting");
                return;
            }
            started = tokio::time::timeout(start_timeout, start(registry.calls(), &config, &spec)) => started,
        };

        let (stage, error, hint) = match started {
            Ok(Ok((downstream, session, info, catalog))) => {
                registry.ready(&id, session.clone(), info);
                failures = 0;
                // A good start: whatever failed before was not the login.
                if state.auth(&id).failures > 0 {
                    let record = state.update_auth(&id, |r| r.failures = 0);
                    registry.update_state(&id, |s| s.auth = record);
                }
                let watched = stderr.as_ref().map(|stderr| (stderr.as_ref(), run_no));
                match watch_running(
                    &registry,
                    &config,
                    downstream,
                    &session,
                    catalog,
                    RunOutput {
                        stderr: watched,
                        redactor: &redactor.current(),
                    },
                    &mut stop,
                )
                .await
                {
                    Ended::Stopped => {
                        registry.transition(&id, Status::Stopped, |_| {});
                        return;
                    }
                    Ended::Failed(message) => (Stage::Running, message, None),
                    // ADR-0038: a failed login while running is one attempt,
                    // and the last one.
                    // A server that signs in with OAuth sent no password:
                    // nothing is counted, the person signs in again (ADR-0055).
                    Ended::LoginRefused(reason) if auth::signs_in(&config) => {
                        return wait_for_sign_in(
                            &registry,
                            &id,
                            format!("{reason}. Sign in to this server again"),
                            &mut stop,
                        )
                        .await;
                    }
                    Ended::LoginRefused(reason) => {
                        state.update_auth(&id, |r| r.failures += 1);
                        block(
                            &registry,
                            &state,
                            &config,
                            &redactor.current(),
                            reason,
                            &tasks,
                        );
                        return;
                    }
                }
            }
            Ok(Err(failed)) => (failed.stage(), failed.to_string(), failed.hint()),
            Err(_) => (
                Stage::Startup,
                format!(
                    "did not finish starting within {} s",
                    start_timeout.as_secs_f32()
                ),
                None,
            ),
        };

        // ADR-0017, ADR-0034: classify before anything is retried.
        let output = match &stderr {
            Some(stderr) => stderr.run_output(run_no, STDERR_SETTLE).await,
            None => Vec::new(),
        };
        let class = match (hint, auth::classify(stage, &error, &output, &patterns)) {
            // A remote server's 401 or 403 needs no pattern.
            (Some(Class::Auth), _) => Class::Auth,
            // Its other HTTP errors are not about the login, unless a pattern
            // says they are.
            (Some(Class::Transport), Class::Unknown) => Class::Transport,
            (_, class) => class,
        };
        // The server's own words may carry what it must not show.
        let mut error = redactor.current().apply(&error);
        // A server that signs in with OAuth and is refused: no password was
        // tried, so nothing is counted; the person signs in again (ADR-0055).
        if class == Class::Auth && auth::signs_in(&config) {
            return wait_for_sign_in(
                &registry,
                &id,
                format!("{error}. Sign in to this server again"),
                &mut stop,
            )
            .await;
        }
        let possible_login = class == Class::Auth || (class == Class::Unknown && credentials);
        if possible_login {
            let record = state.update_auth(&id, |r| r.failures += 1);
            let limit = config.restart.max_auth_failures;
            let reason = match class {
                Class::Auth if !credentials => Some(format!(
                    "{error}. The server wants a login, and none is configured for it. Add the \
                     header it expects, or have it sign in with OAuth in its settings"
                )),
                Class::Auth => Some(format!(
                    "{error}. The server reported a failed login{}",
                    matched_line(&output, &patterns)
                        .map(|line| format!(": {line}"))
                        .unwrap_or_default()
                )),
                _ if record.failures > limit => Some(format!(
                    "{error}. The hub cannot tell whether this was a failed login, and the \
                     server has credentials configured"
                )),
                _ => None,
            };
            if let Some(reason) = reason {
                block(
                    &registry,
                    &state,
                    &config,
                    &redactor.current(),
                    reason,
                    &tasks,
                );
                return;
            }
            error = format!(
                "{error} (this may have been a failed login: {} of {} such failures before the \
                 hub stops trying)",
                record.failures,
                limit + 1
            );
            registry.update_state(&id, |s| s.auth = record);
        }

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

/// Block a server after a login failure (ADR-0017): recorded in `state.json`
/// first, so not even a crash of the hub right after can lose it.
fn block(
    registry: &Registry,
    state: &StateStore,
    config: &ServerConfig,
    redactor: &Redactor,
    reason: String,
    tasks: &Tasks,
) {
    // Kept in state.json and shown to clients: masked first (ADR-0039).
    let reason = redactor.apply(&reason);
    let record = state.update_auth(&config.id, |r| {
        r.blocked_since = Some(Utc::now());
        r.reason = Some(reason.clone());
    });
    tracing::warn!(alias = %config.alias, attempts = record.failures, reason = %reason, "blocked to protect the account; a change to its credential lifts this");
    registry.transition(&config.id, Status::AuthBlocked, |s| {
        s.next_retry_at = None;
        s.auth = record;
        s.last_error = Some(ErrorRecord {
            message: reason.clone(),
            at: Utc::now(),
        });
    });
    block_siblings(registry, state, config, &reason, tasks);
}

/// Block every other enabled server that refers to one of `config`'s secrets
/// (ADR-0061): the same password must not be tried once per server. Each is
/// recorded in `state.json` first; a running one is stopped, and ends blocked.
fn block_siblings(
    registry: &Registry,
    state: &StateStore,
    config: &ServerConfig,
    reason: &str,
    tasks: &Tasks,
) {
    let shared = secret_refs(config);
    if shared.is_empty() {
        return;
    }
    for view in registry.snapshot() {
        let sibling = &view.config;
        if sibling.id == config.id || !sibling.enabled || state.auth(&sibling.id).is_blocked() {
            continue;
        }
        let Some(common) = secret_refs(sibling)
            .into_iter()
            .find(|r| shared.contains(r))
        else {
            continue;
        };
        let why = format!(
            "blocked with {}, which uses the same secret {:?} and failed to log in: {reason}. \
             A new password lifts this for both, or try this server again",
            config.alias, common.0
        );
        let record = state.update_auth(&sibling.id, |r| {
            r.blocked_since = Some(Utc::now());
            r.reason = Some(why.clone());
        });
        tracing::warn!(alias = %sibling.alias, with = %config.alias, "blocked with a server that uses the same credential");
        registry.update_state(&sibling.id, |s| {
            s.auth = record.clone();
            s.next_retry_at = None;
            s.last_error = Some(ErrorRecord {
                message: why.clone(),
                at: Utc::now(),
            });
        });
        let running = lock(tasks)
            .get(&sibling.id)
            .filter(|t| !t.handle.is_finished())
            .map(|t| t.stop.send(Some(StopReason::SharedLogin)))
            .is_some();
        if !running {
            registry.transition(&sibling.id, Status::AuthBlocked, |_| {});
        }
    }
}

/// After a server's task has ended: if `state.json` says it is blocked, it
/// shows as blocked, whatever the task left (ADR-0061).
fn end_blocked(registry: &Registry, state: &StateStore, id: &ServerId) {
    let record = state.auth(id);
    if !record.is_blocked() {
        return;
    }
    match registry.get(id) {
        Some(view)
            if view.config.enabled
                && !matches!(view.state.status, Status::AuthBlocked | Status::Disabled) =>
        {
            registry.transition(id, Status::AuthBlocked, |s| {
                s.auth = record;
                s.next_retry_at = None;
            });
        }
        _ => {}
    }
}

/// The first stderr line a login pattern matched, to say why in the server's
/// own words.
fn matched_line<'a>(output: &'a [String], patterns: &[regex::Regex]) -> Option<&'a str> {
    output
        .iter()
        .find(|line| patterns.iter().any(|p| p.is_match(line)))
        .map(String::as_str)
}

/// Probe until the target answers. `None` once it does; the stop reason if a
/// stop came first. While it does not answer, the server is `Unreachable`, and
/// no credential is touched (ADR-0016).
async fn probe_until_reachable(
    registry: &Registry,
    config: &ServerConfig,
    target: &ProbeTarget,
    options: &SupervisorOptions,
    stop: &mut watch::Receiver<Option<StopReason>>,
) -> Option<StopReason> {
    let id = &config.id;
    let timeout = config
        .reachability
        .as_ref()
        .and_then(|r| r.probe.as_ref())
        .and_then(|p| p.timeout_ms)
        .map_or(options.probe_timeout, Duration::from_millis);
    loop {
        registry.transition(id, Status::Probing, |s| {
            s.next_retry_at = None;
            s.next_probe_at = None;
        });
        let outcome = tokio::select! {
            reason = stopped(stop) => return Some(reason),
            outcome = probe::probe(target, timeout) => outcome,
        };
        let record = ProbeRecord {
            target: target.to_string(),
            outcome: outcome.clone(),
            at: Utc::now(),
        };
        match outcome {
            Ok(rtt) => {
                tracing::debug!(alias = %config.alias, target = %target, rtt_ms = rtt.as_millis(), "reachable");
                registry.update_state(id, |s| s.last_probe = Some(record));
                return None;
            }
            Err(why) => {
                tracing::info!(alias = %config.alias, target = %target, reason = %why, "unreachable; probing again later");
                registry.transition(id, Status::Unreachable, |s| {
                    s.last_probe = Some(record);
                    s.next_probe_at = Some(Instant::now() + options.reprobe_interval);
                });
                tokio::select! {
                    reason = stopped(stop) => return Some(reason),
                    () = tokio::time::sleep(options.reprobe_interval) => {}
                }
            }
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
    calls: &Arc<CallLog>,
    config: &ServerConfig,
    spec: &Spec,
) -> Result<(Downstream, Arc<Session>, ReadyInfo, Catalog), DownstreamError> {
    // The handshake as one record, at `trace` (ADR-0036).
    let call = calls.begin::<()>(
        &config.id,
        &config.alias,
        NewCall {
            origin: Origin::Hub,
            kind: CallKind::Initialize,
            method: "initialize",
            target: None,
            original_target: None,
        },
        None,
    );
    // Raw frames, from the handshake on, kept at `trace` (ADR-0042).
    let tap = |redactor: &Arc<Redactor>| {
        Some(FrameTap::new(
            calls.clone(),
            config.id.clone(),
            redactor.clone(),
        ))
    };
    let connected = match spec {
        Spec::Stdio(spec) => Downstream::start(spec, tap(&spec.redactor)).await,
        Spec::Http(spec) => Downstream::connect(spec, tap(&spec.redactor)).await,
    };
    let mut downstream = match connected {
        Ok(downstream) => {
            if let Some(call) = call {
                call.answered(Outcome::Ok, &downstream.initialized());
            }
            downstream
        }
        Err(e) => {
            if let Some(call) = call {
                let outcome = match e {
                    DownstreamError::HandshakeTimeout { .. } => Outcome::Timeout,
                    _ => Outcome::TransportError,
                };
                call.failed(outcome, e.to_string());
            }
            return Err(e);
        }
    };
    downstream.record_into(calls.clone(), config.id.clone());
    let catalog = downstream.catalog().await?;
    let session = Arc::new(
        Session::new(&config.alias, downstream.peer(), catalog.clone())
            .watching(Arc::new(LoginWatch::new(auth::failure_patterns(config)))),
    );
    let info = ReadyInfo {
        server_info: downstream.server_info(),
        protocol_version: downstream.protocol_version(),
    };
    tracing::info!(alias = %config.alias, counts = ?session.counts(), "exposed view built");
    Ok((downstream, session, info, catalog))
}

/// What a server's entry starts: a process, or a connection.
#[derive(Debug)]
enum Spec {
    Stdio(StdioSpec),
    Http(HttpSpec),
}

/// Why a server's entry cannot start as it is.
enum NotRunnable {
    /// It will not get better by retrying: fail once, with the reason.
    Fails(String),
    /// It signs in with OAuth and has no sign-in the hub can use (ADR-0055).
    NeedsAuth(String),
}

impl From<String> for NotRunnable {
    fn from(message: String) -> Self {
        Self::Fails(message)
    }
}

/// Wait in `NeedsAuth` until the person has signed in, which restarts the
/// server (ARCHITECTURE.md §3.5). Not a failure: nothing is counted, and
/// nothing is retried by itself.
async fn wait_for_sign_in(
    registry: &Registry,
    id: &ServerId,
    message: String,
    stop: &mut watch::Receiver<Option<StopReason>>,
) {
    registry.transition(id, Status::NeedsAuth, |s| {
        s.next_retry_at = None;
        s.next_probe_at = None;
        s.consecutive_failures = 0;
        s.last_error = Some(ErrorRecord {
            message,
            at: Utc::now(),
        });
    });
    let _ = stopped(stop).await;
    registry.transition(id, Status::Stopped, |_| {});
}

/// Fail a server whose entry cannot run as it is, and wait for a stop:
/// retrying would not change anything. Only an edit, or a stop, moves on.
async fn fail_for_good(
    registry: &Registry,
    id: &ServerId,
    message: String,
    stop: &mut watch::Receiver<Option<StopReason>>,
) {
    registry.transition(id, Status::Failed, |s| {
        s.next_retry_at = None;
        s.last_error = Some(ErrorRecord {
            message,
            at: Utc::now(),
        });
    });
    let _ = stopped(stop).await;
    registry.transition(id, Status::Stopped, |_| {});
}

/// What each secret a server's entry refers to resolved to.
type Resolved = HashMap<SecretRef, Result<Secret, SecretError>>;

/// Whether a secret could not be read because the store is locked.
fn is_locked(secrets: &Resolved) -> bool {
    secrets
        .values()
        .any(|value| matches!(value, Err(SecretError::Locked)))
}

/// Wait in `NeedsUnlock` until the secret store is unlocked (ARCHITECTURE.md
/// §3.1). Not a failure: nothing is counted. The stop reason if a stop comes
/// first.
async fn wait_for_unlock(
    registry: &Registry,
    id: &ServerId,
    options: &SupervisorOptions,
    stop: &mut watch::Receiver<Option<StopReason>>,
) -> Option<StopReason> {
    registry.transition(id, Status::NeedsUnlock, |s| {
        s.next_retry_at = None;
        s.next_probe_at = None;
    });
    let Some(mut status) = options.secrets.watch_status() else {
        // A store that cannot change will not unlock.
        return Some(stopped(stop).await);
    };
    // The borrow `wait_for` returns must not be held across an await.
    let unlocked = async {
        status
            .wait_for(|s| *s == StoreStatus::Unlocked)
            .await
            .is_ok()
    };
    tokio::select! {
        reason = stopped(stop) => Some(reason),
        unlocked = unlocked => if unlocked { None } else { Some(stopped(stop).await) },
    }
}

/// What one run must not show: the secrets resolved for it and the literal
/// credentials in its entry (ADR-0039).
fn redactor_for(config: &ServerConfig, secrets: &Resolved) -> Redactor {
    // A stored OAuth sign-in is masked by its tokens, which is what a server
    // could echo (ADR-0055).
    let values: Vec<String> = secrets
        .values()
        .filter_map(|value| value.as_ref().ok())
        .flat_map(|value| {
            crate::oauth::secrets_in(value.expose())
                .unwrap_or_else(|| vec![value.expose().to_owned()])
        })
        .collect();
    redact::for_run(config, values.iter().map(String::as_str))
}

/// The current run's redactor, in the call log for as long as the run can
/// record anything. Dropped with the server's task, it leaves the call log,
/// unless a newer run has put its own there already.
struct RunRedactor {
    calls: Arc<CallLog>,
    id: ServerId,
    current: Arc<Redactor>,
}

impl RunRedactor {
    fn new(calls: Arc<CallLog>, id: ServerId) -> Self {
        Self {
            calls,
            id,
            current: Arc::default(),
        }
    }

    fn set(&mut self, redactor: Arc<Redactor>) {
        self.calls.set_redactor(&self.id, Some(redactor.clone()));
        self.current = redactor;
    }

    fn current(&self) -> Arc<Redactor> {
        self.current.clone()
    }
}

impl Drop for RunRedactor {
    fn drop(&mut self) {
        self.calls.clear_redactor(&self.id, &self.current);
    }
}

/// The secret references in a server's entry: `env`, `headers`, and the
/// bearer `tokenRef`.
fn secret_refs(config: &ServerConfig) -> Vec<SecretRef> {
    let values: Vec<&ConfigValue> = match &config.transport {
        Transport::Stdio(stdio) => stdio.env.values().collect(),
        Transport::Http(http) | Transport::Sse(http) => http.headers.values().collect(),
    };
    let mut refs: Vec<SecretRef> = values
        .into_iter()
        .filter_map(|value| match value {
            ConfigValue::Secret(secret) => Some(secret.reference.clone()),
            ConfigValue::Literal(_) => None,
        })
        .collect();
    if let Transport::Http(http) | Transport::Sse(http) = &config.transport
        && let Some(token) = &http.auth.token_ref
    {
        refs.push(token.clone());
    }
    refs.sort();
    refs.dedup();
    refs
}

/// Read a server's secrets from the store, on a blocking thread: a native
/// keychain may block (ADR-0039).
async fn resolve_secrets(config: &ServerConfig, store: Arc<dyn SecretStore>) -> Resolved {
    let refs = secret_refs(config);
    if refs.is_empty() {
        return Resolved::new();
    }
    let lookup = refs.clone();
    match tokio::task::spawn_blocking(move || {
        lookup
            .into_iter()
            .map(|r| {
                let value = store.get(&r);
                (r, value)
            })
            .collect::<Resolved>()
    })
    .await
    {
        Ok(resolved) => resolved,
        Err(e) => refs
            .into_iter()
            .map(|r| (r, Err(SecretError::Store(e.to_string()))))
            .collect(),
    }
}

/// Render a server's entry into what to start, or say why this build cannot
/// run it: a secret that cannot be read, OAuth, or the legacy SSE transport,
/// which has no client in rmcp (ADR-0035).
fn spec_for(
    config: &ServerConfig,
    options: &SupervisorOptions,
    stderr: Option<Arc<StderrTail>>,
    redactor: Arc<Redactor>,
    secrets: &Resolved,
) -> Result<Spec, NotRunnable> {
    let secret = |what: &str, reference: &SecretRef| match secrets.get(reference) {
        Some(Ok(value)) => Ok(value.expose().to_owned()),
        Some(Err(SecretError::NotSet(_))) | None => {
            // An env or header entry can be set from a terminal (ADR-0039).
            let hint = what
                .split_once(' ')
                .map(|(_, name)| {
                    format!(
                        "; set it with `mcp-hub-secrets set {} {name}`",
                        config.alias
                    )
                })
                .unwrap_or_default();
            Err(format!(
                "{what} refers to the secret {:?}, which is not set in the secret store{hint}",
                reference.0
            ))
        }
        Some(Err(e)) => Err(format!(
            "{what} refers to the secret {:?}, which could not be read: {e}",
            reference.0
        )),
    };
    let literal = |what: String, value: &ConfigValue| match value {
        ConfigValue::Literal(literal) => Ok(literal.value.clone()),
        ConfigValue::Secret(s) => secret(&what, &s.reference),
    };
    let stdio = match &config.transport {
        Transport::Stdio(stdio) => stdio,
        Transport::Sse(_) => {
            return Err(NotRunnable::Fails(
                "this server uses the legacy SSE transport, which this version of the hub cannot \
                 connect to. If the server also speaks streamable HTTP, change \"type\" to \"http\""
                    .to_owned(),
            ));
        }
        Transport::Http(http) => {
            let mut headers = Vec::with_capacity(http.headers.len() + 1);
            for (name, value) in &http.headers {
                headers.push((name.clone(), literal(format!("header {name}"), value)?));
            }
            let has_authorization = http
                .headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("authorization"));
            let mut oauth = None;
            if http.auth.kind == AuthKind::Oauth {
                if has_authorization {
                    return Err(NotRunnable::Fails(
                        "auth kind \"oauth\" sets the Authorization header itself; remove it \
                         from \"headers\""
                            .to_owned(),
                    ));
                }
                let Some(reference) = &http.auth.token_ref else {
                    return Err(NotRunnable::Fails(
                        "auth kind \"oauth\" needs a tokenRef".to_owned(),
                    ));
                };
                let stored = match secrets.get(reference) {
                    Some(Ok(value)) => value,
                    Some(Err(SecretError::NotSet(_))) | None => {
                        return Err(NotRunnable::NeedsAuth(
                            "This server signs in with OAuth, and nobody has signed in yet"
                                .to_owned(),
                        ));
                    }
                    Some(Err(e)) => {
                        return Err(NotRunnable::Fails(format!(
                            "the sign-in of this server, kept as the secret {:?}, could not be \
                             read: {e}",
                            reference.0
                        )));
                    }
                };
                oauth = Some(
                    crate::oauth::run_from(stored, options.secrets.clone(), reference.clone())
                        .ok_or_else(|| {
                            NotRunnable::NeedsAuth(
                                "This server's sign-in cannot be used; sign in again".to_owned(),
                            )
                        })?,
                );
            }
            if http.auth.kind == AuthKind::Bearer {
                if has_authorization {
                    return Err(NotRunnable::Fails(
                        "auth kind \"bearer\" sets the Authorization header itself; remove it \
                         from \"headers\""
                            .to_owned(),
                    ));
                }
                let Some(reference) = &http.auth.token_ref else {
                    return Err(NotRunnable::Fails(
                        "auth kind \"bearer\" needs a tokenRef".to_owned(),
                    ));
                };
                let token = secret("auth.tokenRef", reference)?;
                headers.push(("Authorization".to_owned(), format!("Bearer {token}")));
            }
            return Ok(Spec::Http(HttpSpec {
                alias: config.alias.clone(),
                url: http.url.clone(),
                headers,
                redactor,
                oauth,
            }));
        }
    };
    let mut env = Vec::with_capacity(stdio.env.len());
    for (key, value) in &stdio.env {
        let value = literal(format!("env {key}"), value)?;
        env.push((OsString::from(key), OsString::from(value)));
    }
    let cwd = stdio.cwd.clone().or_else(|| {
        options
            .work_root
            .as_ref()
            .map(|root| root.join("servers").join(config.id.as_str()))
    });
    Ok(Spec::Stdio(StdioSpec {
        alias: config.alias.clone(),
        command: stdio.command.clone(),
        args: stdio.args.iter().map(OsString::from).collect(),
        env,
        cwd,
        stderr,
        redactor,
    }))
}

/// What a running server writes, and what it must not show (ADR-0039).
struct RunOutput<'a> {
    stderr: Option<(&'a StderrTail, u64)>,
    redactor: &'a Redactor,
}

enum Ended {
    Stopped,
    Failed(String),
    /// The server reported a failed login while it ran (ADR-0038). It has
    /// been stopped already.
    LoginRefused(String),
}

/// The next stderr line of the watched run. A line that arrived while the
/// watcher lagged behind is looked for again in what the run wrote, so none
/// is skipped. Pending forever without a stderr to read.
async fn next_line(
    arrived: &mut Option<tokio::sync::broadcast::Receiver<(u64, String)>>,
    stderr: Option<(&StderrTail, u64)>,
) -> Option<String> {
    use tokio::sync::broadcast::error::RecvError;
    let (Some(receiver), Some((tail, run))) = (arrived.as_mut(), stderr) else {
        return std::future::pending().await;
    };
    loop {
        match receiver.recv().await {
            Ok((from, line)) if from == run => return Some(line),
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => return Some(tail.run_lines(run).join("\n")),
            Err(RecvError::Closed) => {
                *arrived = None;
                return std::future::pending().await;
            }
        }
    }
}

/// A running server until it is stopped or fails: exits are noticed within
/// [`EXIT_POLL`], an MCP ping every `pingIntervalSeconds` checks that it
/// still answers, and a list is read again when it says that list changed.
async fn watch_running(
    registry: &Registry,
    config: &ServerConfig,
    downstream: Downstream,
    session: &Arc<Session>,
    mut catalog: Catalog,
    output: RunOutput<'_>,
    stop: &mut watch::Receiver<Option<StopReason>>,
) -> Ended {
    let RunOutput { stderr, redactor } = output;
    let mut session = session.clone();
    // ADR-0038: every line this run writes, and the answers to calls, are
    // checked for a failed login; the first one ends the run.
    let mut refused = session.login().refused();
    let mut arrived = stderr.map(|(tail, _)| tail.subscribe());
    if let Some((tail, run)) = stderr {
        for line in tail.run_lines(run) {
            session.login().check("its stderr", &line);
        }
    }
    let mut last_relist = tokio::time::Instant::now();
    let id = &config.id;
    let interval = Duration::from_secs(u64::from(config.health.ping_interval_seconds.max(1)));
    let ping_timeout = interval.min(PING_TIMEOUT);
    let threshold = config.health.failure_threshold.max(1);
    let mut pings = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    pings.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut exits = tokio::time::interval(EXIT_POLL);
    let mut missed: u32 = 0;

    loop {
        // Cloned out first: the borrow must not be held across an await.
        let refusal = refused.borrow_and_update().clone();
        if let Some(reason) = refusal {
            let reason = redactor.apply(&reason);
            tracing::warn!(alias = %config.alias, reason = %reason, "stopping the server: it reported a failed login");
            downstream.shutdown().await;
            return Ended::LoginRefused(reason);
        }
        tokio::select! {
            _ = refused.changed() => {}
            line = next_line(&mut arrived, stderr) => {
                if let Some(line) = line {
                    session.login().check("its stderr", &line);
                }
            }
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
            () = downstream.changes().notified() => {
                tokio::time::sleep_until(last_relist + RELIST_SPACING).await;
                // Everything announced up to now, the wait included: one
                // re-list per kind, however many notifications came.
                let kinds = downstream.changes().take();
                if kinds.is_empty() {
                    continue;
                }
                last_relist = tokio::time::Instant::now();
                match tokio::time::timeout(RELIST_TIMEOUT, downstream.refresh(kinds, &mut catalog)).await {
                    Ok(Ok(())) => {
                        let refreshed = Arc::new(session.with_catalog(catalog.clone()));
                        tracing::info!(alias = %config.alias, counts = ?refreshed.counts(), "lists changed");
                        registry.replace_session(id, refreshed.clone());
                        session = refreshed;
                    }
                    // The old view stays; the next ping tells whether the
                    // server is still there.
                    Ok(Err(e)) => tracing::warn!(alias = %config.alias, error = %redactor.apply(&e.to_string()), "listing again failed"),
                    Err(_) => tracing::warn!(alias = %config.alias, "listing again timed out"),
                }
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
                match ping(&downstream, ping_timeout, session.login()).await {
                    Ok(()) => {
                        missed = 0;
                        let degraded = registry.get(id).is_some_and(|v| v.state.status == Status::Degraded);
                        if degraded {
                            registry.transition(id, Status::Ready, |_| {});
                        }
                    }
                    // The login watch ends the run at the top of the loop.
                    Err(_) if refused.borrow().is_some() => {}
                    Err(reason) => {
                        let reason = redactor.apply(&reason.to_string());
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
/// A refused login is told to `login`, which ends the run before the next
/// ping can send the credential again (ADR-0057).
async fn ping(
    downstream: &Downstream,
    timeout: Duration,
    login: &LoginWatch,
) -> Result<(), String> {
    let request = ClientRequest::PingRequest(PingRequest::default());
    let call = downstream.record_hub(CallKind::Ping, "ping");
    let answer = tokio::time::timeout(timeout, downstream.peer().send_request(request)).await;
    if let Some(call) = call {
        match &answer {
            Ok(Ok(result)) => call.answered(Outcome::Ok, result),
            Ok(Err(ServiceError::McpError(e))) => call.failed(
                Outcome::ProtocolError,
                format!("error {}: {}", e.code.0, e.message),
            ),
            Ok(Err(e)) => call.failed(Outcome::TransportError, e.to_string()),
            Err(_) => call.failed(Outcome::Timeout, "no answer".to_owned()),
        }
    }
    match answer {
        Ok(Ok(_) | Err(ServiceError::McpError(_))) => Ok(()),
        Ok(Err(e)) => {
            if let Some(status) = crate::remote::refused_login(&e) {
                login.refuse(crate::remote::refusal(status));
            }
            Err(e.to_string())
        }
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

/// Whether an edit changed what a login can be made of: a process's
/// arguments or environment, a remote server's address, headers or way of
/// signing in, or the kind of transport. A new working directory or command
/// leaves the same credential, so it does not lift a block: that is "try
/// again" in the UI (ADR-0057).
fn login_inputs_changed(old: &Transport, new: &Transport) -> bool {
    match (old, new) {
        (Transport::Stdio(a), Transport::Stdio(b)) => a.args != b.args || a.env != b.env,
        (Transport::Http(a), Transport::Http(b)) | (Transport::Sse(a), Transport::Sse(b)) => {
            a.url != b.url || a.headers != b.headers || a.auth != b.auth
        }
        _ => true,
    }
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
