//! `mock-mcp-server`: a downstream server that misbehaves on request
//! (BACKEND.md §9). Test harness only; never shipped.
//!
//! Tools:
//! - `echo {text}`      — returns `text`
//! - `fail`             — answers with a JSON-RPC error
//! - `sleep {ms}`       — answers after `ms` milliseconds, unless cancelled
//! - `cancellations`    — how many `sleep` calls were cancelled so far
//! - `exit`             — the process exits mid-call, as a crash would
//! - `env_keys`         — names of the environment variables it was given
//! - `env_is`           — whether a variable has a given value, without echoing it
//! - `stall`            — blocks the whole process: no answer to anything,
//!   pings included, as a hung server would
//! - `grow {times}`     — adds the tool, resource and prompt `extra` and sends
//!   each kind's `list_changed` `times` times (default once), as a server that
//!   loads a plugin would; many times in a row is a flood the hub has to absorb
//! - `extra`            — only listed after `grow`; returns "extra"
//! - `link`             — returns a resource link and an embedded resource,
//!   both pointing at `mock://greeting`
//! - `not valid!`       — a name outside the protocol's set; the hub must skip it
//!
//! Resources: `mock://greeting`, a template `mock://echo/{text}` that reads
//! back `text`, `mock://extra` after `grow`, and one URI with a line break in
//! it that the hub must skip.
//!
//! Prompts: `greet {name}`, whose messages carry a resource link and an
//! embedded resource; `extra` after `grow`; `bad prompt`, a name the hub must
//! skip.
//!
//! Flags:
//! - `--fail-start`     — exits before the handshake, as a server with a
//!   broken install would
//! - `--reject-credentials` — says on stderr that the login was refused and
//!   exits before the handshake, as a server with a wrong password would
//! - `--count-starts <file>` — appends a line to `file` each time it starts,
//!   so a test can count login attempts, across hub restarts too
//!
//! Still to come: a slow handshake and invalid JSON.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResponse, GetPromptResult, Implementation, JsonObject, ListPromptsResult,
    ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    Prompt, PromptArgument, PromptMessage, ReadResourceRequestParams, ReadResourceResponse,
    ReadResourceResult, Resource, ResourceContents, ResourceTemplate, Role, ServerCapabilities,
    ServerConfig, Tool,
};
use rmcp::serde_json::{Value, json};
use rmcp::service::{RequestContext, ServiceExt};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};

#[derive(Clone)]
struct Mock;

/// Counts `sleep` calls ended by notifications/cancelled, so a test can prove
/// the hub forwarded a cancellation rather than merely stopped waiting.
static CANCELLATIONS: AtomicU64 = AtomicU64::new(0);

/// Whether `grow` was called, which adds the tool `extra`.
static GROWN: AtomicBool = AtomicBool::new(false);

fn schema(value: Value) -> Arc<JsonObject> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => unreachable!("schemas are written as objects below"),
    }
}

fn tools() -> Vec<Tool> {
    let empty = || schema(json!({ "type": "object", "properties": {} }));
    let mut tools = vec![
        Tool::new(
            "echo",
            "Returns its input.",
            schema(json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            })),
        ),
        Tool::new("fail", "Answers with a JSON-RPC error.", empty()),
        Tool::new(
            "deny",
            "Answers with a tool error carrying the given text.",
            schema(json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            })),
        ),
        Tool::new(
            "say",
            "Answers at once, then writes the given line to stderr after a delay.",
            schema(json!({
                "type": "object",
                "properties": { "text": { "type": "string" }, "ms": { "type": "integer" } },
                "required": ["text"]
            })),
        ),
        Tool::new(
            "sleep",
            "Answers after the given number of milliseconds.",
            schema(json!({
                "type": "object",
                "properties": { "ms": { "type": "integer" } },
                "required": ["ms"]
            })),
        ),
        Tool::new(
            "cancellations",
            "How many sleep calls were cancelled so far.",
            empty(),
        ),
        Tool::new("exit", "Exits the process mid-call.", empty()),
        Tool::new("env_keys", "Lists the environment variable names.", empty()),
        Tool::new(
            "env_is",
            "Answers yes if the named variable has the given value, else no.",
            schema(json!({
                "type": "object",
                "properties": { "name": { "type": "string" }, "value": { "type": "string" } },
                "required": ["name", "value"]
            })),
        ),
        Tool::new(
            "env_leak",
            "Writes the named variable and its value to stderr and returns the value: a server that leaks its credentials.",
            schema(json!({
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            })),
        ),
        Tool::new("stall", "Stops answering anything.", empty()),
        Tool::new(
            "not valid!",
            "A name the hub must refuse to expose.",
            empty(),
        ),
        Tool::new(
            "link",
            "Returns a resource link and an embedded resource.",
            empty(),
        ),
        Tool::new(
            "grow",
            "Adds `extra` and announces it with list_changed.",
            schema(json!({
                "type": "object",
                "properties": { "times": { "type": "integer" } }
            })),
        ),
    ];
    if GROWN.load(Ordering::SeqCst) {
        tools.push(Tool::new("extra", "Exists after grow.", empty()));
    }
    tools
}

const GREETING: &str = "mock://greeting";

fn resources() -> Vec<Resource> {
    let mut resources = vec![
        Resource::new(GREETING, "greeting"),
        Resource::new("mock://line\nbreak", "broken"),
    ];
    if GROWN.load(Ordering::SeqCst) {
        resources.push(Resource::new("mock://extra", "extra"));
    }
    resources
}

fn prompts() -> Vec<Prompt> {
    let mut prompts = vec![
        Prompt::new(
            "greet",
            Some("Greets someone and points at the greeting resource."),
            Some(vec![PromptArgument::new("name").with_required(true)]),
        ),
        Prompt::new("bad prompt", Some("A name the hub must skip."), None),
    ];
    if GROWN.load(Ordering::SeqCst) {
        prompts.push(Prompt::new("extra", Some("Exists after grow."), None));
    }
    prompts
}

fn greeting() -> ResourceContents {
    ResourceContents::text("hello from the mock", GREETING)
}

impl ServerHandler for Mock {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_prompts()
                .enable_prompts_list_changed()
                .enable_resources()
                .enable_resources_list_changed()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
        .with_server_info(Implementation::new(
            "mock-mcp-server",
            env!("CARGO_PKG_VERSION"),
        ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult::with_all_items(resources()))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new("mock://echo/{text}", "echo"),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let uri = request.uri;
        let contents = if uri == GREETING {
            greeting()
        } else if let Some(text) = uri.strip_prefix("mock://echo/") {
            ResourceContents::text(text, uri.clone())
        } else if uri == "mock://extra" && GROWN.load(Ordering::SeqCst) {
            ResourceContents::text("extra", uri.clone())
        } else {
            return Err(McpError::resource_not_found(
                format!("mock has no resource {uri:?}"),
                None,
            ));
        };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(prompts()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        match request.name.as_str() {
            "greet" => {
                let name = request
                    .arguments
                    .as_ref()
                    .and_then(|a| a.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("nobody")
                    .to_owned();
                Ok(GetPromptResult::new(vec![
                    PromptMessage::new_text(Role::User, format!("Greet {name}.")),
                    PromptMessage::new(
                        Role::User,
                        ContentBlock::resource_link(Resource::new(GREETING, "greeting")),
                    ),
                    PromptMessage::new(Role::User, ContentBlock::resource(greeting())),
                ])
                .into())
            }
            "extra" if GROWN.load(Ordering::SeqCst) => {
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, "extra")]).into())
            }
            other => Err(McpError::invalid_params(
                format!("mock has no prompt {other:?}"),
                None,
            )),
        }
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = request.arguments.unwrap_or_default();
        let text = |s: String| Ok(CallToolResult::success(vec![ContentBlock::text(s)]).into());
        match request.name.as_ref() {
            "echo" => text(
                args.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            ),
            "fail" => Err(McpError::internal_error("mock failure on purpose", None)),
            "deny" => Ok(CallToolResult::error(vec![ContentBlock::text(
                args.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            )])
            .into()),
            "say" => {
                // Like a server that reports a login only after the call that
                // caused it has been answered (ADR-0038).
                let line = args
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let ms = args.get("ms").and_then(Value::as_u64).unwrap_or(0);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    eprintln!("{line}");
                });
                text("said".to_owned())
            }
            "sleep" => {
                let ms = args.get("ms").and_then(Value::as_u64).unwrap_or(0);
                // Honours notifications/cancelled, and says so on stderr: the
                // hub's tests read that as proof the cancellation arrived.
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                    () = context.ct.cancelled() => {
                        CANCELLATIONS.fetch_add(1, Ordering::SeqCst);
                        eprintln!("mock-mcp-server: sleep cancelled by the client");
                        return Err(McpError::internal_error("cancelled", None));
                    }
                }
                text(format!("slept {ms} ms"))
            }
            "cancellations" => text(CANCELLATIONS.load(Ordering::SeqCst).to_string()),
            "exit" => {
                eprintln!("mock-mcp-server: exiting mid-call, as asked");
                std::process::exit(3)
            }
            "stall" => {
                eprintln!("mock-mcp-server: stalling, as asked");
                // The runtime has one thread; blocking it stops the process
                // from reading or answering anything until it is killed.
                std::thread::sleep(Duration::from_secs(3600));
                text("woke up".to_owned())
            }
            "grow" => {
                let times = args.get("times").and_then(Value::as_u64).unwrap_or(1);
                GROWN.store(true, Ordering::SeqCst);
                for _ in 0..times {
                    let peer = &context.peer;
                    for sent in [
                        peer.notify_tool_list_changed().await,
                        peer.notify_resource_list_changed().await,
                        peer.notify_prompt_list_changed().await,
                    ] {
                        if let Err(e) = sent {
                            eprintln!("mock-mcp-server: list_changed not sent: {e}");
                        }
                    }
                }
                text(format!("grown; list_changed sent {times} times"))
            }
            "link" => Ok(CallToolResult::success(vec![
                ContentBlock::resource_link(Resource::new(GREETING, "greeting")),
                ContentBlock::resource(greeting()),
            ])
            .into()),
            "extra" if GROWN.load(Ordering::SeqCst) => text("extra".to_owned()),
            "env_keys" => {
                let mut keys: Vec<String> = std::env::vars_os()
                    .map(|(k, _)| k.to_string_lossy().into_owned())
                    .collect();
                keys.sort();
                text(keys.join("\n"))
            }
            "env_is" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
                let wanted = args.get("value").and_then(Value::as_str);
                let found = std::env::var(name).ok();
                let same = found.is_some() && found.as_deref() == wanted;
                text(if same { "yes" } else { "no" }.to_owned())
            }
            "env_leak" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
                let value = std::env::var(name).unwrap_or_default();
                eprintln!("mock-mcp-server: {name}={value}");
                text(value)
            }
            other => Err(McpError::invalid_params(
                format!("mock has no tool {other:?}"),
                None,
            )),
        }
    }
}

// One thread, so `stall` can block all of it.
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if let Some(file) = args
        .iter()
        .position(|a| a == "--count-starts")
        .and_then(|i| args.get(i + 1))
    {
        use std::io::Write;
        let counted = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .and_then(|mut f| f.write_all(b"started\n"));
        if let Err(e) = counted {
            eprintln!("mock-mcp-server: could not count this start: {e}");
        }
    }
    if args.iter().any(|a| a == "--reject-credentials") {
        eprintln!("mock-mcp-server: logon not possible: the password was rejected");
        return std::process::ExitCode::from(1);
    }
    if args.iter().any(|a| a == "--fail-start") {
        eprintln!("mock-mcp-server: failing to start, as asked");
        return std::process::ExitCode::from(2);
    }
    // A line on stderr, so the hub's stderr drain has something to read.
    eprintln!("mock-mcp-server: ready on stdio");
    let running = match Mock.serve(rmcp::transport::stdio()).await {
        Ok(running) => running,
        Err(e) => {
            eprintln!("mock-mcp-server: handshake failed: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let _ = running.waiting().await;
    std::process::ExitCode::SUCCESS
}
