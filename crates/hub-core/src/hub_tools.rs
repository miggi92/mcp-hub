//! The hub's own tools (BACKEND.md §2 `server`): diagnosing the hub from
//! inside Claude. They read state and restart servers; they never change the
//! configuration. Enabling, adding or removing a server stays a user action.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rmcp::ErrorData as McpError;
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use rmcp::serde_json::{Value, json};

use crate::auth;
use crate::config::{ConfigValue, ServerConfig, StartPolicy, Transport};
use crate::naming::split_uri;
use crate::registry::{Registry, ServerView, Status};
use crate::remote;
use crate::supervisor::Supervisor;

pub const PREFIX: &str = "hub_";

const STATUS: &str = "hub_status";
const LIST_SERVERS: &str = "hub_list_servers";
const RECONNECT: &str = "hub_reconnect";
const DESCRIBE_SERVER: &str = "hub_describe_server";

/// stderr lines `hub_describe_server` shows.
const STDERR_SHOWN: usize = 20;

/// Entries of each kind `hub_describe_server` lists. A server's resources can
/// run into thousands, and all of it would land in the model's context.
const LISTED: usize = 100;

/// How long `hub_reconnect` waits beyond a server's start timeout for it to
/// settle, before it reports whatever state it is in.
const SETTLE_SLACK: Duration = Duration::from_secs(2);

fn schema(value: Value) -> Arc<JsonObject> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => unreachable!("schemas are written as objects below"),
    }
}

pub fn tools() -> Vec<Tool> {
    let none = || schema(json!({ "type": "object", "properties": {} }));
    let alias = |what: &str| {
        json!({
            "type": "string",
            "description": format!("The server's alias, the part of its tool names before the first underscore. {what}")
        })
    };
    vec![
        Tool::new(
            STATUS,
            "Every server the hub manages: its state, how many tools it offers, how long it has been in that state, and its last error. Use it when a tool is missing or a call failed.",
            none(),
        ),
        Tool::new(
            LIST_SERVERS,
            "A compact list of the hub's servers: alias, whether it is enabled, and its state.",
            none(),
        ),
        Tool::new(
            RECONNECT,
            "Restart one server by alias, or every server that has failed when no alias is given. Waits until it is running or has failed again, and reports which. Does not enable a disabled server; that is done in the hub's configuration.",
            schema(json!({
                "type": "object",
                "properties": { "alias": alias("Leave out to restart every failed server.") }
            })),
        ),
        Tool::new(
            DESCRIBE_SERVER,
            "Details of one server: how it is started, what it reported about itself, its tools, its state, and the last lines it wrote to stderr. Environment variable values are never shown.",
            schema(json!({
                "type": "object",
                "properties": { "alias": alias("") },
                "required": ["alias"]
            })),
        ),
    ]
}

/// Run one of the tools above. `None` for a name that is not one of them.
pub async fn call(
    supervisor: &Supervisor,
    name: &str,
    args: &JsonObject,
) -> Option<Result<CallToolResult, McpError>> {
    let registry = supervisor.registry();
    let result = match name {
        STATUS => Ok(json_result(&status(registry))),
        LIST_SERVERS => Ok(json_result(&list_servers(registry))),
        RECONNECT => reconnect(supervisor, args).await,
        DESCRIBE_SERVER => describe_server(registry, args),
        _ => return None,
    };
    Some(result)
}

fn json_result(value: &Value) -> CallToolResult {
    let text = rmcp::serde_json::to_string_pretty(value).unwrap_or_else(|e| e.to_string());
    CallToolResult::success(vec![ContentBlock::text(text)])
}

fn error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

fn alias_arg(args: &JsonObject) -> Result<Option<&str>, McpError> {
    match args.get("alias") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(alias)) => Ok(Some(alias)),
        Some(_) => Err(McpError::invalid_params("`alias` must be a string", None)),
    }
}

fn policy(p: StartPolicy) -> &'static str {
    match p {
        StartPolicy::Eager => "eager",
        StartPolicy::Lazy => "lazy",
        StartPolicy::Manual => "manual",
    }
}

fn seconds_until(at: Instant) -> u64 {
    at.saturating_duration_since(Instant::now()).as_secs()
}

/// The part of a server's state every tool reports the same way.
fn state_fields(view: &ServerView) -> JsonObject {
    let state = &view.state;
    let mut out = JsonObject::new();
    out.insert("alias".into(), json!(view.config.alias));
    out.insert("status".into(), json!(state.status.as_str()));
    out.insert("enabled".into(), json!(view.config.enabled));
    out.insert(
        "startPolicy".into(),
        json!(policy(view.config.start_policy)),
    );
    if state.status.serves() {
        let counts = state.counts;
        out.insert("tools".into(), json!(counts.tools));
        out.insert("resources".into(), json!(counts.resources));
        out.insert("resourceTemplates".into(), json!(counts.resource_templates));
        out.insert("prompts".into(), json!(counts.prompts));
    }
    out.insert(
        "inStateForSeconds".into(),
        json!(state.since.elapsed().as_secs()),
    );
    if state.consecutive_failures > 0 {
        out.insert(
            "consecutiveFailures".into(),
            json!(state.consecutive_failures),
        );
    }
    if let Some(at) = state.next_retry_at {
        out.insert("nextRetryInSeconds".into(), json!(seconds_until(at)));
    }
    if let Some(e) = &state.last_error {
        out.insert(
            "lastError".into(),
            json!({ "message": e.message, "at": e.at.to_rfc3339() }),
        );
    }
    // ADR-0034: how much of the login budget is used, and how to get it back.
    if state.auth.failures > 0 || state.auth.is_blocked() {
        let mut login = JsonObject::new();
        login.insert("failedAttempts".into(), json!(state.auth.failures));
        if let Some(since) = state.auth.blocked_since {
            login.insert("blockedSince".into(), json!(since.to_rfc3339()));
            login.insert("reason".into(), json!(state.auth.reason));
            login.insert("toTryAgain".into(), json!(auth::TO_TRY_AGAIN));
        }
        if let Some(lockout) = view
            .config
            .auth
            .as_ref()
            .and_then(|a| a.lockout_after_attempts)
        {
            login.insert("accountLocksAfter".into(), json!(lockout));
        }
        out.insert("login".into(), Value::Object(login));
    }
    // ADR-0016: what the last probe saw.
    if let Some(probe) = &state.last_probe {
        let mut seen = JsonObject::new();
        seen.insert("target".into(), json!(probe.target));
        match &probe.outcome {
            Ok(rtt) => {
                seen.insert("reachable".into(), json!(true));
                seen.insert("milliseconds".into(), json!(rtt.as_millis()));
            }
            Err(why) => {
                seen.insert("reachable".into(), json!(false));
                seen.insert("error".into(), json!(why));
            }
        }
        seen.insert("at".into(), json!(probe.at.to_rfc3339()));
        if let Some(at) = state.next_probe_at {
            seen.insert("nextProbeInSeconds".into(), json!(seconds_until(at)));
        }
        if let Some(hint) = view
            .config
            .reachability
            .as_ref()
            .and_then(|r| r.hint.as_ref())
        {
            seen.insert("hint".into(), json!(hint));
        }
        out.insert("probe".into(), Value::Object(seen));
    }
    out
}

fn status(registry: &Registry) -> Value {
    let servers: Vec<Value> = registry
        .snapshot()
        .iter()
        .map(|v| Value::Object(state_fields(v)))
        .collect();
    let mut out = json!({
        "hubVersion": env!("CARGO_PKG_VERSION"),
        "servers": servers,
    });
    if let Some(issue) = registry.config_issue() {
        out["configIssue"] = json!({ "message": issue.message, "at": issue.at.to_rfc3339() });
    }
    out
}

fn list_servers(registry: &Registry) -> Value {
    let servers: Vec<Value> = registry
        .snapshot()
        .iter()
        .map(|v| {
            json!({
                "alias": v.config.alias,
                "enabled": v.config.enabled,
                "status": v.state.status.as_str(),
            })
        })
        .collect();
    json!({ "servers": servers })
}

async fn reconnect(supervisor: &Supervisor, args: &JsonObject) -> Result<CallToolResult, McpError> {
    let registry = supervisor.registry();
    let targets: Vec<ServerView> = match alias_arg(args)? {
        Some(alias) => {
            let Some(view) = registry.find_alias(alias).and_then(|id| registry.get(&id)) else {
                return Ok(error(format!(
                    "There is no server with the alias {alias:?}."
                )));
            };
            if !view.config.enabled {
                return Ok(error(format!(
                    "[{alias}] is disabled. Restarting does not enable it; that is done in the hub's configuration."
                )));
            }
            // A restart could spend a login; only the user may (ADR-0034).
            if view.state.status == Status::AuthBlocked {
                return Ok(error(format!(
                    "[{alias}] is blocked after a failed login, and the hub does not try again on \
                     its own: that could lock the account. {}",
                    auth::TO_TRY_AGAIN
                )));
            }
            vec![view]
        }
        None => registry
            .snapshot()
            .into_iter()
            .filter(|v| v.config.enabled && v.state.status == Status::Failed)
            .collect(),
    };
    if targets.is_empty() {
        return Ok(json_result(&json!({
            "restarted": [],
            "note": "No server has failed, so there was nothing to restart."
        })));
    }

    for view in &targets {
        tracing::info!(alias = %view.config.alias, "restart requested through hub_reconnect");
        supervisor.restart(&view.config.id).await;
    }
    let mut results = Vec::with_capacity(targets.len());
    for view in &targets {
        let bound = Duration::from_millis(view.config.limits.start_timeout_ms) + SETTLE_SLACK;
        let settled = settle(registry, &view.config, bound).await;
        results.push(Value::Object(match settled {
            Some(view) => state_fields(&view),
            None => {
                let mut gone = JsonObject::new();
                gone.insert("alias".into(), json!(view.config.alias));
                gone.insert("status".into(), json!("removed meanwhile"));
                gone
            }
        }));
    }
    Ok(json_result(&json!({ "restarted": results })))
}

/// Wait until a restarted server is running or has failed, or `bound` has
/// passed; then its state, whatever it is.
async fn settle(registry: &Registry, config: &ServerConfig, bound: Duration) -> Option<ServerView> {
    let deadline = tokio::time::Instant::now() + bound;
    loop {
        let view = registry.get(&config.id)?;
        let busy = matches!(
            view.state.status,
            Status::Stopped | Status::Probing | Status::Starting | Status::Stopping
        );
        if !busy || tokio::time::Instant::now() >= deadline {
            return Some(view);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn describe_server(registry: &Registry, args: &JsonObject) -> Result<CallToolResult, McpError> {
    let Some(alias) = alias_arg(args)? else {
        return Err(McpError::invalid_params("`alias` is required", None));
    };
    let Some(id) = registry.find_alias(alias) else {
        return Ok(error(format!(
            "There is no server with the alias {alias:?}."
        )));
    };
    let Some(view) = registry.get(&id) else {
        return Ok(error(format!(
            "There is no server with the alias {alias:?}."
        )));
    };
    let config = &view.config;
    let mut out = state_fields(&view);
    if let Some(name) = &config.display_name {
        out.insert("displayName".into(), json!(name));
    }
    if let Some(description) = &config.description {
        out.insert("description".into(), json!(description));
    }
    out.insert("transport".into(), transport(&config.transport));
    // ADR-0038: whether a failed login while it runs would be noticed.
    if auth::has_credentials(config) {
        let patterns = config.auth.as_ref().map_or(0, |a| a.failure_patterns.len());
        let guard = if patterns > 0 {
            format!(
                "guarded: {patterns} pattern(s) in auth.failurePatterns are matched against its                  stderr and the errors of calls; a match blocks the server"
            )
        } else {
            "not guarded: it has credentials but no auth.failurePatterns, so a failed login              while it runs cannot be recognised"
                .to_owned()
        };
        out.insert("loginsWhileRunning".into(), json!(guard));
    }
    if let Some(info) = &view.state.server_info {
        out.insert(
            "reportedServer".into(),
            json!({ "name": info.name, "version": info.version }),
        );
    }
    if let Some(version) = &view.state.protocol_version {
        out.insert("protocolVersion".into(), json!(version));
    }
    if let Some(session) = registry.session(&id) {
        let original = |uri: &str| {
            split_uri(uri)
                .map(|(_, o)| o.to_owned())
                .unwrap_or_default()
        };
        let capabilities = json!({
            "note": format!("At most {LISTED} of each kind; the counts above are complete."),
            "tools": capped(session.tools(), |t| json!({
                "name": t.name,
                "originalName": session.original_tool(&t.name).unwrap_or_default(),
            })),
            "resources": capped(session.resources(), |r| json!({
                "uri": r.uri,
                "originalUri": original(&r.uri),
                "name": r.name,
            })),
            "resourceTemplates": capped(session.resource_templates(), |t| json!({
                "uriTemplate": t.uri_template,
                "originalUriTemplate": original(&t.uri_template),
                "name": t.name,
            })),
            "prompts": capped(session.prompts(), |p| json!({
                "name": p.name,
                "originalName": session.original_prompt(&p.name).unwrap_or_default(),
            })),
        });
        out.insert("capabilities".into(), capabilities);
        out.insert("callsInFlight".into(), json!(session.calls_in_flight()));
    }
    if let Some(stderr) = registry.stderr(&id) {
        out.insert(
            "stderrTail".into(),
            json!({
                "note": "The server's own output, shown as it wrote it.",
                "lines": stderr.last(STDERR_SHOWN),
            }),
        );
    }
    Ok(json_result(&Value::Object(out)))
}

fn capped<T>(items: &[T], entry: impl Fn(&T) -> Value) -> Vec<Value> {
    items.iter().take(LISTED).map(entry).collect()
}

/// How a server is reached, as the UI's confirmation shows it (SECURITY.md
/// §4): command, arguments, environment variable names, URL and header
/// names. Values that may be credentials are never included.
fn transport(transport: &Transport) -> Value {
    match transport {
        Transport::Stdio(stdio) => {
            let env: JsonObject = stdio
                .env
                .iter()
                .map(|(key, value)| {
                    let kind = match value {
                        ConfigValue::Literal(_) => "value set in the configuration".to_owned(),
                        ConfigValue::Secret(s) => format!("secret {}", s.reference.0),
                    };
                    (key.clone(), json!(kind))
                })
                .collect();
            json!({
                "type": "stdio",
                "command": stdio.command,
                // A value after a credential flag is hidden (ADR-0057).
                "args": crate::clients::shown_args(&stdio.args).0,
                "cwd": stdio.cwd,
                "env": env,
            })
        }
        Transport::Http(http) | Transport::Sse(http) => {
            let kind = if matches!(transport, Transport::Http(_)) {
                "http"
            } else {
                "sse"
            };
            let headers: Vec<&String> = http.headers.keys().collect();
            json!({ "type": kind, "url": remote::shown_url(&http.url), "headers": headers })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_carries_the_reserved_prefix() {
        for tool in tools() {
            assert!(tool.name.starts_with(PREFIX), "{}", tool.name);
        }
    }
}
