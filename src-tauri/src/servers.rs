//! The core's view of a server, mapped to what the WebView receives. Values
//! never leave: an env variable or header crosses as its name and kind, a
//! URL without credentials or query, an argument with any credential
//! masked.

use std::time::Instant;

use chrono::Utc;
use hub_core::config::{self, ConfigValue, ServerConfig, Transport};
use hub_core::redact::{Redactor, credential_literals};
use hub_core::registry::{Registry, ServerView, Session, Status};
use hub_core::split_uri;

use crate::dto::{
    Capabilities, Counts, ErrorInfo, LoginInfo, NamedValue, ProbeInfo, PromptInfo, PromptParam,
    ReportedServer, ResourceInfo, ServerDetail, ServerStatus, ServerSummary, StartPolicy, ToolInfo,
    TransportKind, ValueKind,
};

/// How many stderr lines a failed server's card shows.
const CARD_STDERR_LINES: usize = 5;

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// When something that started at `since` started, as a timestamp.
fn ago(since: Instant) -> String {
    let elapsed = chrono::Duration::from_std(since.elapsed()).unwrap_or_default();
    (Utc::now() - elapsed).to_rfc3339()
}

/// When something due at `at` is due, as a timestamp.
fn ahead(at: Instant) -> String {
    let left = chrono::Duration::from_std(at.saturating_duration_since(Instant::now()))
        .unwrap_or_default();
    (Utc::now() + left).to_rfc3339()
}

pub fn status(status: Status) -> ServerStatus {
    match status {
        Status::Disabled => ServerStatus::Disabled,
        Status::Stopped => ServerStatus::Stopped,
        Status::Probing => ServerStatus::Probing,
        Status::Unreachable => ServerStatus::Unreachable,
        Status::Starting => ServerStatus::Starting,
        Status::Ready => ServerStatus::Ready,
        Status::Degraded => ServerStatus::Degraded,
        Status::Failed => ServerStatus::Failed,
        Status::NeedsAuth => ServerStatus::NeedsAuth,
        Status::AuthBlocked => ServerStatus::AuthBlocked,
        Status::NeedsUnlock => ServerStatus::NeedsUnlock,
        Status::Stopping => ServerStatus::Stopping,
    }
}

/// A URL as it may be shown: no user info, query or fragment.
pub(crate) fn shown_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => "(not a valid URL)".to_owned(),
    }
}

fn target(config: &ServerConfig) -> (TransportKind, String) {
    match &config.transport {
        Transport::Stdio(stdio) => {
            let program = std::path::Path::new(&stdio.command)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| stdio.command.clone());
            (TransportKind::Stdio, program)
        }
        Transport::Http(http) => (TransportKind::Http, shown_url(&http.url)),
        Transport::Sse(http) => (TransportKind::Sse, shown_url(&http.url)),
    }
}

pub fn summary(view: &ServerView, registry: &Registry) -> ServerSummary {
    let config = &view.config;
    let state = &view.state;
    let (transport, target) = target(config);
    let login = (state.auth.failures > 0 || state.auth.is_blocked()).then(|| LoginInfo {
        failed_attempts: state.auth.failures,
        blocked_since: state.auth.blocked_since.map(|at| at.to_rfc3339()),
        reason: state.auth.reason.clone(),
        account_locks_after: config.auth.as_ref().and_then(|a| a.lockout_after_attempts),
    });
    let probe = state.last_probe.as_ref().map(|probe| ProbeInfo {
        target: probe.target.clone(),
        reachable: probe.outcome.is_ok(),
        milliseconds: probe
            .outcome
            .as_ref()
            .ok()
            .map(|rtt| u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX)),
        error: probe.outcome.as_ref().err().cloned(),
        at: probe.at.to_rfc3339(),
        next_probe_at: state.next_probe_at.map(ahead),
        hint: config.reachability.as_ref().and_then(|r| r.hint.clone()),
    });
    let recent_stderr = if matches!(state.status, Status::Failed | Status::AuthBlocked) {
        registry
            .stderr(&config.id)
            .map(|tail| tail.last(CARD_STDERR_LINES))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    ServerSummary {
        id: config.id.to_string(),
        alias: config.alias.clone(),
        display_name: config.display_name.clone(),
        description: config.description.clone(),
        enabled: config.enabled,
        start_policy: match config.start_policy {
            config::StartPolicy::Eager => StartPolicy::Eager,
            config::StartPolicy::Lazy => StartPolicy::Lazy,
            config::StartPolicy::Manual => StartPolicy::Manual,
        },
        transport,
        target,
        status: status(state.status),
        status_since: ago(state.since),
        counts: state.status.serves().then(|| Counts {
            tools: count(state.counts.tools),
            resources: count(state.counts.resources),
            resource_templates: count(state.counts.resource_templates),
            prompts: count(state.counts.prompts),
        }),
        consecutive_failures: state.consecutive_failures,
        next_retry_at: state.next_retry_at.map(ahead),
        last_error: state.last_error.as_ref().map(|e| ErrorInfo {
            message: e.message.clone(),
            at: e.at.to_rfc3339(),
        }),
        login,
        probe,
        recent_stderr,
        signing_in: state.signing_in,
    }
}

fn named(values: &std::collections::BTreeMap<String, ConfigValue>) -> Vec<NamedValue> {
    values
        .iter()
        .map(|(name, value)| NamedValue {
            name: name.clone(),
            kind: match value {
                ConfigValue::Literal(_) => ValueKind::Literal,
                ConfigValue::Secret(_) => ValueKind::Secret,
            },
        })
        .collect()
}

pub fn detail(view: &ServerView, registry: &Registry) -> ServerDetail {
    let config = &view.config;
    let (command, args, cwd, url, values) = match &config.transport {
        Transport::Stdio(stdio) => {
            // A credential written into config.json as a literal is masked
            // wherever it appears, the arguments included.
            let mask = Redactor::new(credential_literals(config).into_iter().map(|(_, v)| v));
            (
                Some(stdio.command.clone()),
                stdio.args.iter().map(|a| mask.apply(a)).collect(),
                stdio.cwd.as_ref().map(|c| c.display().to_string()),
                None,
                named(&stdio.env),
            )
        }
        Transport::Http(http) | Transport::Sse(http) => (
            None,
            Vec::new(),
            None,
            Some(shown_url(&http.url)),
            named(&http.headers),
        ),
    };
    ServerDetail {
        summary: summary(view, registry),
        tags: config.tags.clone(),
        command,
        args,
        cwd,
        url,
        values,
        reported: view.state.server_info.as_ref().map(|info| ReportedServer {
            name: info.name.clone(),
            version: info.version.clone(),
        }),
        protocol_version: view.state.protocol_version.clone(),
        created_at: config.created_at.to_rfc3339(),
        updated_at: config.updated_at.to_rfc3339(),
    }
}

pub fn capabilities(session: &Session) -> Capabilities {
    let original = |uri: &str| {
        split_uri(uri)
            .map(|(_, o)| o.to_owned())
            .unwrap_or_default()
    };
    Capabilities {
        tools: session
            .tools()
            .iter()
            .map(|t| ToolInfo {
                exposed: t.name.to_string(),
                name: session
                    .original_tool(&t.name)
                    .unwrap_or_default()
                    .to_owned(),
                title: t.title.clone(),
                description: t.description.as_ref().map(|d| d.to_string()),
                read_only: t.annotations.as_ref().and_then(|a| a.read_only_hint),
                destructive: t.annotations.as_ref().and_then(|a| a.destructive_hint),
                input_schema: serde_json::Value::Object((*t.input_schema).clone()),
            })
            .collect(),
        resources: session
            .resources()
            .iter()
            .map(|r| ResourceInfo {
                exposed: r.uri.clone(),
                uri: original(&r.uri),
                name: if r.name.is_empty() {
                    original(&r.uri)
                } else {
                    r.name.clone()
                },
                description: r.description.clone(),
                mime_type: r.mime_type.clone(),
            })
            .collect(),
        resource_templates: session
            .resource_templates()
            .iter()
            .map(|t| ResourceInfo {
                exposed: t.uri_template.clone(),
                uri: original(&t.uri_template),
                name: if t.name.is_empty() {
                    original(&t.uri_template)
                } else {
                    t.name.clone()
                },
                description: t.description.clone(),
                mime_type: t.mime_type.clone(),
            })
            .collect(),
        prompts: session
            .prompts()
            .iter()
            .map(|p| PromptInfo {
                exposed: p.name.clone(),
                name: session
                    .original_prompt(&p.name)
                    .unwrap_or_default()
                    .to_owned(),
                description: p.description.clone(),
                arguments: count(p.arguments.as_ref().map_or(0, Vec::len)),
                params: p
                    .arguments
                    .iter()
                    .flatten()
                    .map(|a| PromptParam {
                        name: a.name.clone(),
                        description: a.description.clone(),
                        required: a.required == Some(true),
                    })
                    .collect(),
            })
            .collect(),
    }
}
