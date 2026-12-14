//! The call log for the WebView (BACKEND.md §3, §8.2): rows without payloads,
//! one call with what was kept of it, pinning, clearing, the capture level,
//! and an export the person saves where they choose.

use hub_core::calls::{self, CallFilter, CallId, CallRecord, Frame, Origin, Outcome, Payload};
use hub_core::config::{ServerConfig, Transport};
use hub_core::host::Host;
use hub_core::ids::ServerId;
use serde_json::{Value, json};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::commands::{Answer, server_id};
use crate::dto::{
    CallDetail, CallKind, CallLogDisk, CallLogStatus, CallOrigin, CallOutcome, CallQuery, CallRow,
    CaptureLevel, CommandError, ErrorCode, ErrorInfo, FrameView, PayloadView,
};
use crate::edit::{capture, capture_dto, edit_error};
use crate::servers::shown_url;
use crate::shell::Shell;

fn call_id(id: &str) -> Answer<CallId> {
    CallId::parse(id)
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, format!("{id:?} is not a call id")))
}

fn not_kept() -> CommandError {
    CommandError::new(
        ErrorCode::NotFound,
        "that call is no longer in the log: it was cleared, or pushed out by newer ones",
    )
}

pub(crate) fn row(record: &CallRecord) -> CallRow {
    CallRow {
        id: record.id.to_string(),
        server_id: record.server_id.to_string(),
        alias: record.alias.clone(),
        origin: match &record.origin {
            Origin::Client { client_name } => CallOrigin::Client {
                client_name: client_name.clone(),
            },
            Origin::Manual => CallOrigin::Manual,
            Origin::Hub => CallOrigin::Hub,
        },
        kind: match record.kind {
            calls::CallKind::ToolCall => CallKind::ToolCall,
            calls::CallKind::ResourceRead => CallKind::ResourceRead,
            calls::CallKind::PromptGet => CallKind::PromptGet,
            calls::CallKind::ListTools => CallKind::ListTools,
            calls::CallKind::Ping => CallKind::Ping,
            calls::CallKind::Initialize => CallKind::Initialize,
            calls::CallKind::Other(_) => CallKind::Other,
        },
        method: record.method.clone(),
        target: record.target.clone(),
        original_target: record.original_target.clone(),
        started_at: record.started_at.to_rfc3339(),
        duration_ms: record.duration_ms,
        outcome: match record.outcome {
            Outcome::InFlight => CallOutcome::InFlight,
            Outcome::Ok => CallOutcome::Ok,
            Outcome::ToolError => CallOutcome::ToolError,
            Outcome::ProtocolError => CallOutcome::ProtocolError,
            Outcome::Timeout => CallOutcome::Timeout,
            Outcome::Cancelled => CallOutcome::Cancelled,
            Outcome::TransportError => CallOutcome::TransportError,
        },
        request_bytes: record.request_bytes,
        response_bytes: record.response_bytes,
        error: record.error.as_ref().map(|e| ErrorInfo {
            message: e.message.clone(),
            at: e.at.to_rfc3339(),
        }),
        pinned: record.pinned,
        restored: record.restored,
    }
}

fn payload(payload: &Payload) -> PayloadView {
    PayloadView {
        json: payload.json.clone(),
        truncated_bytes: payload.truncated_bytes,
        redactions: payload.redactions,
    }
}

fn frame(frame: &Frame) -> FrameView {
    FrameView {
        outgoing: frame.outgoing,
        at: frame.at.to_rfc3339(),
        method: frame.method.clone(),
        bytes: frame.bytes,
        message: payload(&frame.message),
    }
}

fn detail(record: &CallRecord, config: Option<&ServerConfig>) -> CallDetail {
    CallDetail {
        row: row(record),
        request: record.request.as_ref().map(payload),
        response: record.response.as_ref().map(payload),
        frames: record
            .frames
            .as_ref()
            .map(|frames| frames.iter().map(frame).collect()),
        dropped_frames: record.dropped_frames,
        curl: config.and_then(|config| curl(config, record)),
    }
}

/// A shell word that stays one word, whatever it holds.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The request as a curl command, for a remote server only. The URL goes
/// without credentials, query or fragment, and each configured header as a
/// placeholder variable: never a value (ADR-0042). The session id the
/// server handed out at the handshake is one more placeholder.
fn curl(config: &ServerConfig, record: &CallRecord) -> Option<String> {
    let Transport::Http(http) = &config.transport else {
        return None;
    };
    let request = record.request.as_ref()?;
    if request.truncated_bytes > 0 || !request.json.is_object() {
        return None;
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": record.method,
        "params": request.json,
    });
    let mut lines = vec![
        format!("curl -X POST {}", quoted(&shown_url(&http.url))),
        "  -H 'Content-Type: application/json'".to_owned(),
        "  -H 'Accept: application/json, text/event-stream'".to_owned(),
        "  -H \"Mcp-Session-Id: $MCP_SESSION_ID\"".to_owned(),
    ];
    for name in http.headers.keys() {
        // A header name is a token; anything else is left out rather than
        // quoted into the command.
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            continue;
        }
        let variable: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                }
            })
            .collect();
        lines.push(format!("  -H \"{name}: ${variable}\""));
    }
    lines.push(format!("  -d {}", quoted(&body.to_string())));
    Some(lines.join(" \\\n"))
}

fn filter(query: &CallQuery) -> Answer<CallFilter> {
    Ok(CallFilter {
        server: query.server_id.as_deref().map(server_id).transpose()?,
        after: query.after.as_deref().map(call_id).transpose()?,
        limit: query.limit.map(|n| n as usize),
    })
}

fn status(host: &Host, server: Option<&ServerId>) -> CallLogStatus {
    let calls = host.registry().calls();
    let default_level = capture_dto(calls.default_level());
    match server {
        Some(id) => {
            let usage = calls.usage(id);
            let server_level = host
                .registry()
                .get(id)
                .and_then(|view| view.config.call_log.capture_level)
                .map(capture_dto);
            CallLogStatus {
                entries: u32::try_from(usage.entries).unwrap_or(u32::MAX),
                max_entries: Some(usage.max_entries),
                bytes: usage.bytes,
                max_bytes: usage.max_bytes,
                pinned: usage.pinned,
                max_pinned: Some(usage.max_pinned),
                default_level,
                server_level,
                level: capture_dto(calls.level(id)),
                disk: Some({
                    let disk = calls.disk(id);
                    CallLogDisk {
                        writing: disk.writing,
                        dir: disk.dir.map(|d| d.display().to_string()),
                        retention_days: disk.retention_days,
                        max_bytes: disk.max_bytes,
                        bytes: disk.bytes,
                    }
                }),
            }
        }
        None => {
            let usage = calls.total_usage();
            CallLogStatus {
                entries: u32::try_from(usage.entries).unwrap_or(u32::MAX),
                max_entries: None,
                bytes: usage.bytes,
                max_bytes: usage.max_bytes,
                pinned: usage.pinned,
                max_pinned: None,
                default_level,
                server_level: None,
                level: default_level,
                disk: None,
            }
        }
    }
}

/// Calls, oldest first, without payloads. New ones arrive as `call:started`
/// and `call:finished`.
#[tauri::command]
pub async fn calls_list(shell: State<'_, Shell>, query: CallQuery) -> Answer<Vec<CallRow>> {
    let filter = filter(&query)?;
    shell
        .with_host(async |host| {
            Ok(host
                .registry()
                .calls()
                .list(&filter)
                .iter()
                .map(row)
                .collect())
        })
        .await
}

/// One call with its payloads and frames, as far as they were kept.
#[tauri::command]
pub async fn calls_get(shell: State<'_, Shell>, call_id: String) -> Answer<CallDetail> {
    let id = self::call_id(&call_id)?;
    shell
        .with_host(async |host| {
            let record = host.registry().calls().get(id).ok_or_else(not_kept)?;
            let config = host.registry().get(&record.server_id).map(|v| v.config);
            Ok(detail(&record, config.as_ref()))
        })
        .await
}

/// The frames of a server's connection that belong to no call (ADR-0042).
#[tauri::command]
pub async fn calls_stream(shell: State<'_, Shell>, server_id: String) -> Answer<Vec<FrameView>> {
    let id = self::server_id(&server_id)?;
    shell
        .with_host(async |host| {
            Ok(host
                .registry()
                .calls()
                .stream(&id)
                .iter()
                .map(frame)
                .collect())
        })
        .await
}

#[tauri::command]
pub async fn calls_pin(shell: State<'_, Shell>, call_id: String, pinned: bool) -> Answer<CallRow> {
    let id = self::call_id(&call_id)?;
    shell
        .with_host(async |host| {
            let calls = host.registry().calls();
            calls.pin(id, pinned).map_err(|e| match e {
                calls::PinError::NotFound => not_kept(),
                limit @ calls::PinError::Limit(_) => {
                    CommandError::new(ErrorCode::Refused, limit.to_string())
                        .with_detail("unpin one of this server's calls first")
                }
            })?;
            calls.get(id).map(|r| row(&r)).ok_or_else(not_kept)
        })
        .await
}

/// Forget one server's calls, or every call, and their files on disk;
/// pinned ones stay in memory (ADR-0046).
#[tauri::command]
pub async fn calls_clear(
    shell: State<'_, Shell>,
    server_id: Option<String>,
) -> Answer<CallLogStatus> {
    let id = server_id.as_deref().map(self::server_id).transpose()?;
    shell
        .with_host(async |host| {
            let calls = host.registry().calls().clone();
            let server = id.clone();
            tokio::task::spawn_blocking(move || calls.clear(server.as_ref()))
                .await
                .map_err(|e| {
                    CommandError::new(ErrorCode::File, "clearing failed").with_detail(e.to_string())
                })?
                .map_err(files_error)?;
            Ok(status(host, id.as_ref()))
        })
        .await
}

fn files_error(e: std::io::Error) -> CommandError {
    CommandError::new(ErrorCode::File, "the call-log files could not be deleted")
        .with_detail(e.to_string())
}

/// Write a server's calls to disk, or stop; when stopping, delete its files
/// now if asked, else they stay until their retention ends (ADR-0046).
#[tauri::command]
pub async fn calls_set_persistence(
    shell: State<'_, Shell>,
    server_id: String,
    enabled: bool,
    delete_files: bool,
) -> Answer<CallLogStatus> {
    let id = self::server_id(&server_id)?;
    shell
        .with_host(async |host| {
            host.set_persistence(&id, enabled)
                .await
                .map_err(edit_error)?;
            // The registry follows config.json; set it now so the next
            // call already sees it.
            if let Some(view) = host.registry().get(&id) {
                let mut settings = view.config.call_log.clone();
                settings.persist_to_disk = enabled;
                host.registry().calls().set_disk(&id, Some(&settings));
            }
            if !enabled && delete_files {
                let calls = host.registry().calls().clone();
                let server = id.clone();
                tokio::task::spawn_blocking(move || calls.delete_files(Some(&server)))
                    .await
                    .map_err(|e| {
                        CommandError::new(ErrorCode::File, "deleting failed")
                            .with_detail(e.to_string())
                    })?
                    .map_err(files_error)?;
            }
            tracing::info!(enabled, delete_files, "call-log persistence changed");
            Ok(status(host, Some(&id)))
        })
        .await
}

/// How full the log is and what it records: for one server, or for all.
#[tauri::command]
pub async fn calls_status(
    shell: State<'_, Shell>,
    server_id: Option<String>,
) -> Answer<CallLogStatus> {
    let id = server_id.as_deref().map(self::server_id).transpose()?;
    shell
        .with_host(async |host| Ok(status(host, id.as_ref())))
        .await
}

/// Change what is recorded, at once and without a restart (ADR-0014): the
/// default level, or one server's own (`null` for the default). Both are
/// written to `config.json`.
#[tauri::command]
pub async fn calls_set_capture_level(
    shell: State<'_, Shell>,
    server_id: Option<String>,
    level: Option<CaptureLevel>,
) -> Answer<CallLogStatus> {
    let id = server_id.as_deref().map(self::server_id).transpose()?;
    shell
        .with_host(async |host| {
            match &id {
                Some(id) => host
                    .set_capture_level(id, level.map(capture))
                    .await
                    .map_err(edit_error)?,
                None => {
                    let level = level.ok_or_else(|| {
                        CommandError::new(ErrorCode::Invalid, "the default needs a level")
                    })?;
                    host.update_settings(|s| s.call_log.default_capture_level = capture(level))
                        .await
                        .map_err(edit_error)?;
                }
            }
            Ok(status(host, id.as_ref()))
        })
        .await
}

/// Save calls to a JSON file the person picks. Payloads and frames go in
/// only with `include_payloads` (SECURITY.md §9). `null` when the dialog was
/// cancelled; the path written otherwise.
#[tauri::command]
pub async fn calls_export(
    app: AppHandle,
    shell: State<'_, Shell>,
    query: CallQuery,
    include_payloads: bool,
) -> Answer<Option<String>> {
    let filter = filter(&query)?;
    let calls: Vec<Value> = shell
        .with_host(async |host| {
            let log = host.registry().calls();
            Ok(log
                .list(&filter)
                .iter()
                .map(|summary| {
                    if include_payloads && let Some(record) = log.get(summary.id) {
                        let config = host.registry().get(&record.server_id).map(|v| v.config);
                        let mut detail = detail(&record, config.as_ref());
                        // A copy aid, not a record of the call.
                        detail.curl = None;
                        serde_json::to_value(detail)
                    } else {
                        serde_json::to_value(row(summary))
                    }
                    .unwrap_or(Value::Null)
                })
                .collect())
        })
        .await?;
    let document = json!({
        "exportedBy": format!("mcp-hub {}", env!("CARGO_PKG_VERSION")),
        "exportedAt": chrono::Utc::now().to_rfc3339(),
        "includesPayloads": include_payloads,
        "calls": calls,
    });

    let (chosen, picked) = oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export the call log")
        .add_filter("JSON", &["json"])
        .set_file_name(format!(
            "mcp-hub-calls-{}.json",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        ))
        .save_file(move |path| {
            let _ = chosen.send(path);
        });
    let Some(path) = picked.await.ok().flatten() else {
        return Ok(None);
    };
    let file =
        |e: String| CommandError::new(ErrorCode::File, "the export was not saved").with_detail(e);
    let path = path.into_path().map_err(|e| file(e.to_string()))?;
    let text = serde_json::to_vec_pretty(&document).map_err(|e| file(e.to_string()))?;
    tokio::fs::write(&path, text)
        .await
        .map_err(|e| file(format!("{}: {e}", path.display())))?;
    tracing::info!(path = %path.display(), payloads = include_payloads, "call log exported");
    Ok(Some(path.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_core::config::{ConfigValue, HttpAuth, HttpTransport, StdioTransport};

    #[test]
    fn curl_names_headers_but_never_their_values() {
        // Made up at run time, so no scanner takes it for a real key.
        let made_up = ServerId::generate().unwrap().to_string();
        let mut headers = std::collections::BTreeMap::new();
        headers.insert(
            "X-Api-Key".to_owned(),
            ConfigValue::literal(made_up.clone()),
        );
        headers.insert("Bad Name;rm".to_owned(), ConfigValue::literal("x"));
        let http = |url: String| {
            Transport::Http(HttpTransport {
                url,
                headers: headers.clone(),
                auth: HttpAuth::default(),
                extra: Default::default(),
            })
        };
        let mut config = ServerConfig::new(
            "remote",
            http(format!(
                "https://user:{made_up}@mcp.example.com/mcp?key={made_up}"
            )),
            chrono::Utc::now(),
        )
        .unwrap();
        let log = std::sync::Arc::new(calls::CallLog::new(hub_core::config::CallLogSettings {
            default_capture_level: hub_core::config::CaptureLevel::Full,
            ..Default::default()
        }));
        let server = ServerId::generate().unwrap();
        log.begin(
            &server,
            "remote",
            calls::NewCall {
                origin: Origin::Manual,
                kind: calls::CallKind::ToolCall,
                method: "tools/call",
                target: Some("remote_echo".into()),
                original_target: Some("echo".into()),
            },
            Some(&json!({ "name": "echo", "arguments": { "text": "it's" } })),
        )
        .unwrap()
        .answered(Outcome::Ok, &json!({}));
        let record = log.list(&CallFilter::default()).pop().unwrap();
        let record = log.get(record.id).unwrap();

        let command = curl(&config, &record).unwrap();
        assert!(!command.contains(&made_up), "{command}");
        assert!(
            command.contains("'https://mcp.example.com/mcp'"),
            "{command}"
        );
        assert!(command.contains("\"X-Api-Key: $X_API_KEY\""), "{command}");
        assert!(!command.contains("Bad Name"), "{command}");
        assert!(command.contains(r"it'\''s"), "quoted: {command}");

        config.transport = Transport::Stdio(StdioTransport {
            command: "server".into(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            extra: Default::default(),
        });
        assert_eq!(curl(&config, &record), None, "a process has no URL");
    }
}
