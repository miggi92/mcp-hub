//! The hub assembled from its real pieces for end-to-end tests: `config`
//! entries for `mock-mcp-server` children, the registry and supervisor, the
//! proxy, the IPC listener with its hello, and `rmcp` clients on the other end
//! — everything a bridge connection exercises, minus the bridge's own byte
//! copying (tested in hub-bridge).

#![allow(dead_code)] // each test file uses its own share of these helpers

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use hub_core::config::{ServerConfig, StdioTransport, Transport};
use hub_core::hub::serve_ipc;
use hub_core::proxy::{HubProxy, ProxyOptions};
use hub_core::registry::{Registry, Status};
use hub_core::supervisor::{Supervisor, SupervisorOptions};
use hub_ipc::{Endpoint, Listener, Token, connect, write_hello};
use rmcp::model::{CallToolRequestParams, CallToolResult, JsonObject, ProtocolVersion};
use rmcp::serde_json::Value;
use rmcp::service::{
    ClientLifecycleMode, ClientServiceExt, NotificationContext, RunningService, ServiceExt,
};
use rmcp::{ClientHandler, RoleClient, ServiceError};
use tokio::sync::{Notify, oneshot};

pub const MOCK: &str = env!("CARGO_BIN_EXE_mock-mcp-server");

/// Every bound on "does not hang" in these tests. Generous for slow CI, far
/// below anything a hang would produce.
pub const PROMPT: Duration = Duration::from_secs(10);

/// Bound on a mock process starting. Longer than [`PROMPT`]: the first starts
/// of a freshly built executable can be slowed down a lot by a virus scanner.
pub const STARTUP: Duration = Duration::from_secs(30);

/// A mock server entry with timings short enough for tests: quick backoff,
/// one-second health checks.
pub fn mock(alias: &str) -> ServerConfig {
    mock_with_args(alias, &[])
}

pub fn mock_with_args(alias: &str, args: &[&str]) -> ServerConfig {
    let transport = Transport::Stdio(StdioTransport {
        command: MOCK.to_owned(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        extra: Default::default(),
    });
    let mut config = ServerConfig::new(alias, transport, Utc::now()).unwrap();
    config.restart.initial_backoff_ms = 50;
    config.restart.max_backoff_ms = 200;
    config.health.ping_interval_seconds = 1;
    config.health.failure_threshold = 2;
    config.limits.start_timeout_ms = 30_000;
    config
}

/// `RUST_LOG=debug cargo test -- --nocapture` shows the hub's log, including
/// the mocks' stderr as the hub drained it.
pub fn init_logging() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
}

pub struct TestHub {
    pub registry: Arc<Registry>,
    pub supervisor: Arc<Supervisor>,
    /// The path the clients' calls take, for calls made by hand.
    pub proxy: HubProxy,
    endpoint: Endpoint,
    token: Token,
    stop: Option<oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<()>,
}

impl TestHub {
    /// The hub with `servers`, eager ones started and awaited until they
    /// settle (serving or failed).
    pub async fn start(servers: Vec<ServerConfig>, default_call_timeout: Duration) -> Self {
        Self::start_with(servers, default_call_timeout, SupervisorOptions::default()).await
    }

    /// As [`Self::start`], with the supervisor's options given: a state file,
    /// probe timings.
    pub async fn start_with(
        servers: Vec<ServerConfig>,
        default_call_timeout: Duration,
        options: SupervisorOptions,
    ) -> Self {
        init_logging();
        let eager: Vec<String> = servers
            .iter()
            .filter(|s| s.enabled && s.start_policy == hub_core::config::StartPolicy::Eager)
            .map(|s| s.alias.clone())
            .collect();
        let registry = Registry::new(servers);
        let supervisor = Supervisor::new(registry.clone(), options);
        supervisor.start_eager();
        for alias in &eager {
            wait_until_within(STARTUP, &registry, alias, |s| {
                !matches!(s, Status::Starting | Status::Stopped | Status::Probing)
            })
            .await;
        }

        let proxy = HubProxy::new(
            supervisor.clone(),
            ProxyOptions {
                default_call_timeout,
                catalog: None,
            },
        );
        let for_clients = proxy.clone();
        let endpoint = unique_endpoint();
        let token = Token::generate().unwrap();
        let listener = Listener::bind(&endpoint).unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let server_token = token.clone();
        let wind_down = supervisor.clone();
        let server = tokio::spawn(async move {
            serve_ipc(
                listener,
                server_token,
                move || for_clients.for_new_session(),
                async {
                    let _ = stopped.await;
                },
                async move { wind_down.shutdown().await },
            )
            .await;
        });
        Self {
            registry,
            supervisor,
            proxy,
            endpoint,
            token,
            stop: Some(stop),
            server,
        }
    }

    /// One mock server called `mock`.
    pub async fn single(default_call_timeout: Duration) -> Self {
        Self::start(vec![mock("mock")], default_call_timeout).await
    }

    pub async fn client(&self) -> RunningService<RoleClient, ()> {
        self.client_with_token(&self.token)
            .await
            .expect("client connects")
    }

    pub async fn client_with_token(
        &self,
        token: &Token,
    ) -> Result<RunningService<RoleClient, ()>, String> {
        self.client_with(token, (), None).await
    }

    /// A client that counts the `tools/list_changed` notifications it gets.
    /// With a `version`, it uses the `server/discover` lifecycle on that
    /// revision; without, `initialize` with the SDK's default.
    pub async fn counting_client(
        &self,
        version: Option<ProtocolVersion>,
    ) -> (RunningService<RoleClient, Counting>, Counter) {
        let (client, heard) = self.listening_client(version).await;
        (client, heard.tools)
    }

    /// A client that counts every kind of `list_changed` it gets.
    pub async fn listening_client(
        &self,
        version: Option<ProtocolVersion>,
    ) -> (RunningService<RoleClient, Counting>, Heard) {
        let heard = Heard::default();
        let handler = Counting {
            heard: heard.clone(),
        };
        let lifecycle = version.map(|v| ClientLifecycleMode::Discover {
            preferred_versions: vec![v],
        });
        let client = self
            .client_with(&self.token, handler, lifecycle)
            .await
            .expect("client connects");
        (client, heard)
    }

    async fn client_with<H: ClientHandler>(
        &self,
        token: &Token,
        handler: H,
        lifecycle: Option<ClientLifecycleMode>,
    ) -> Result<RunningService<RoleClient, H>, String> {
        let stream = connect(&self.endpoint).await.map_err(|e| e.to_string())?;
        let (read, mut write) = tokio::io::split(stream);
        write_hello(&mut write, "test", token)
            .await
            .map_err(|e| e.to_string())?;
        let serving = async {
            match lifecycle {
                None => handler.serve((read, write)).await,
                Some(mode) => handler.serve_with_lifecycle((read, write), mode).await,
            }
        };
        tokio::time::timeout(PROMPT, serving)
            .await
            .map_err(|_| "handshake hung".to_owned())?
            .map_err(|e| e.to_string())
    }

    pub fn status(&self, alias: &str) -> Status {
        status_of(&self.registry, alias)
    }

    /// Wait for a state that may involve starting a process.
    pub async fn wait_for(&self, alias: &str, wanted: Status) {
        wait_until_within(STARTUP, &self.registry, alias, |s| s == wanted).await;
    }

    /// Ask the hub to shut down and wait until it has.
    pub async fn stop(mut self) {
        self.request_stop();
        let _ = tokio::time::timeout(PROMPT, &mut self.server).await;
    }

    /// Ask the hub to shut down without waiting.
    pub fn request_stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }

    pub async fn stopped(&mut self) {
        let _ = tokio::time::timeout(PROMPT, &mut self.server).await;
    }
}

/// How many `list_changed` notifications of one kind a client got.
#[derive(Clone, Default)]
pub struct Counter(Arc<(AtomicUsize, Notify)>);

impl Counter {
    pub fn count(&self) -> usize {
        self.0.0.load(Ordering::SeqCst)
    }

    /// Wait until at least `n` arrived, or fail after [`PROMPT`].
    pub async fn wait_for(&self, n: usize) {
        let deadline = tokio::time::Instant::now() + PROMPT;
        loop {
            let notified = self.0.1.notified();
            if self.count() >= n {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                panic!("expected {n} list_changed, got {}", self.count());
            }
        }
    }

    fn bump(&self) {
        self.0.0.fetch_add(1, Ordering::SeqCst);
        self.0.1.notify_waiters();
    }
}

/// One [`Counter`] per kind of `list_changed`.
#[derive(Clone, Default)]
pub struct Heard {
    pub tools: Counter,
    pub resources: Counter,
    pub prompts: Counter,
}

pub struct Counting {
    heard: Heard,
}

impl ClientHandler for Counting {
    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.heard.tools.bump();
    }

    async fn on_resource_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.heard.resources.bump();
    }

    async fn on_prompt_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.heard.prompts.bump();
    }
}

pub fn status_of(registry: &Registry, alias: &str) -> Status {
    let id = registry.find_alias(alias).expect("alias configured");
    registry.get(&id).unwrap().state.status
}

/// Poll the registry until `alias` satisfies `done`, or fail after
/// [`PROMPT`].
pub async fn wait_until(registry: &Registry, alias: &str, done: impl Fn(Status) -> bool) {
    wait_until_within(PROMPT, registry, alias, done).await;
}

pub async fn wait_until_within(
    bound: Duration,
    registry: &Registry,
    alias: &str,
    done: impl Fn(Status) -> bool,
) {
    let deadline = Instant::now() + bound;
    loop {
        let status = status_of(registry, alias);
        if done(status) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{alias} stuck in {status:?}; last error: {:?}",
            registry
                .get(&registry.find_alias(alias).unwrap())
                .unwrap()
                .state
                .last_error
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A plain client of a hub started some other way, such as a `Host`.
pub async fn client_at(endpoint: &Endpoint, token: &Token) -> RunningService<RoleClient, ()> {
    let stream = connect(endpoint).await.expect("the hub listens");
    let (read, mut write) = tokio::io::split(stream);
    write_hello(&mut write, "test", token).await.unwrap();
    tokio::time::timeout(PROMPT, ().serve((read, write)))
        .await
        .expect("handshake hung")
        .expect("client connects")
}

pub fn unique_endpoint() -> Endpoint {
    let id = Token::generate().unwrap();
    let id = &id.expose()[..12];
    #[cfg(windows)]
    return Endpoint::from_raw(format!(r"\\.\pipe\mcp-hub-it-{id}"));
    #[cfg(unix)]
    return Endpoint::from_raw(
        std::env::temp_dir()
            .join(format!("mcp-hub-it-{id}.sock"))
            .to_string_lossy()
            .into_owned(),
    );
}

pub fn args(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => panic!("arguments must be an object"),
    }
}

pub async fn call<H: ClientHandler>(
    client: &RunningService<RoleClient, H>,
    name: &str,
    arguments: Value,
) -> Result<CallToolResult, ServiceError> {
    let params = CallToolRequestParams::new(name.to_owned()).with_arguments(args(arguments));
    tokio::time::timeout(PROMPT, client.peer().call_tool(params))
        .await
        .expect("the call must not hang")
}

pub async fn tool_names<H: ClientHandler>(client: &RunningService<RoleClient, H>) -> Vec<String> {
    let mut names: Vec<String> = client
        .peer()
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.into_owned())
        .collect();
    names.sort();
    names
}

pub fn text_of(result: &CallToolResult) -> String {
    rmcp::serde_json::to_value(&result.content)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn is_error(result: &CallToolResult) -> bool {
    result.is_error == Some(true)
}
