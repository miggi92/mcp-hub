//! The diagnostics bundle (BACKEND.md §8.4, ADR-0045): one JSON file for a
//! bug report, with a manifest first that names every section and what it
//! holds. Nothing in it is a secret value:
//!
//! - the config has every `env` and header literal replaced, whatever its
//!   name, its URLs without user info, query or fragment, and the argument
//!   after a credential-looking flag hidden;
//! - server errors, stderr and the file log were masked when they were
//!   captured (§8.5);
//! - calls are rows only, unless payloads were asked for, and then they are
//!   the payloads as kept, masked at capture too.
//!
//! The canary test searches the bundle built with payloads.

use std::path::Path;

use chrono::Utc;
use serde_json::{Map, Value, json};

use crate::calls::CallFilter;
use crate::clients::shown_args;
use crate::registry::{Registry, ServerView};
use crate::remote::shown_url;

/// What replaces a value in the config.
pub const REDACTED: &str = "[redacted]";
/// How much of the file log goes in.
pub const LOG_BYTES: u64 = 512 * 1024;
/// Each server's stderr lines.
pub const STDERR_LINES: usize = 50;

/// One section of the bundle, as the manifest names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: &'static str,
    pub contains: &'static str,
}

/// What the bundle holds, in order: shown before it is saved, and written
/// into it.
pub fn manifest(include_payloads: bool) -> Vec<Section> {
    vec![
        Section {
            name: "hub",
            contains: "The app's version, the operating system and the hub's status.",
        },
        Section {
            name: "config",
            contains: "config.json with every env value and header replaced by [redacted], URLs without user names, passwords or queries, and arguments after a credential flag hidden.",
        },
        Section {
            name: "servers",
            contains: "Each server's state, last error, login and reachability state, and its last 50 lines of stderr, masked as they were captured.",
        },
        Section {
            name: "clients",
            contains: "The clients connected now: the name and version each gave, and how many calls it made.",
        },
        Section {
            name: "calls",
            contains: if include_payloads {
                "Every call the call log holds, with the arguments, results and raw frames it kept. Credentials the hub knows were masked when they were recorded, but a result can hold anything a server sent."
            } else {
                "Every call the call log holds, as a row: server, method, tool, when, how long, sizes and outcome. No arguments or results."
            },
        },
        Section {
            name: "log",
            contains: "The last 512 KiB of the hub's own log file. It never holds arguments or results.",
        },
    ]
}

/// What the bundle is built from besides the registry.
pub struct Sources<'a> {
    pub config_file: &'a Path,
    pub log_dir: Option<&'a Path>,
    /// The hub's status as the shell reports it.
    pub hub: Value,
    pub include_payloads: bool,
}

/// The whole bundle.
pub fn bundle(registry: &Registry, sources: &Sources<'_>) -> Value {
    let sections: Vec<Value> = manifest(sources.include_payloads)
        .into_iter()
        .map(|s| json!({ "name": s.name, "contains": s.contains }))
        .collect();
    let (log_text, log_files) = match sources.log_dir {
        // rmcp logs its errors with the request's full URL (ADR-0057).
        Some(dir) => {
            let (text, files) = crate::logs::recent(dir, LOG_BYTES);
            (crate::remote::without_url_secrets(&text), files)
        }
        None => (String::new(), Vec::new()),
    };
    json!({
        "manifest": {
            "bundle": "mcp-hub diagnostics",
            "generatedAt": Utc::now().to_rfc3339(),
            "includesPayloads": sources.include_payloads,
            "sections": sections,
        },
        "hub": {
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "status": sources.hub,
        },
        "config": config(sources.config_file),
        "servers": registry.snapshot().iter().map(|v| server(registry, v)).collect::<Vec<_>>(),
        "clients": registry.sessions().list().into_iter().map(|c| json!({
            "name": c.name,
            "version": c.version,
            "connectedAt": c.connected_at.to_rfc3339(),
            "calls": c.calls,
        })).collect::<Vec<_>>(),
        "calls": calls(registry, sources.include_payloads),
        "log": { "files": log_files, "text": log_text },
    })
}

/// `config.json` as on disk, redacted. A file that does not parse is left
/// out: its text could hold anything.
fn config(file: &Path) -> Value {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) => return json!({ "unreadable": format!("{}: {e}", file.display()) }),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(mut value) => {
            redact(&mut value);
            value
        }
        Err(e) => json!({ "unreadable": format!("{} is not valid JSON ({e})", file.display()) }),
    }
}

/// Mask what can hold a credential, wherever in the config it is.
fn redact(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, inner) in object.iter_mut() {
                match (key.as_str(), &mut *inner) {
                    ("env" | "headers", Value::Object(values)) => {
                        for v in values.values_mut() {
                            *v = redacted_value(v);
                        }
                    }
                    ("url", Value::String(url)) => *url = shown_url(url),
                    ("args", Value::Array(args)) => {
                        let strings: Option<Vec<String>> =
                            args.iter().map(|a| a.as_str().map(str::to_owned)).collect();
                        *inner = match strings {
                            Some(strings) => Value::from(shown_args(&strings).0),
                            None => Value::String(REDACTED.to_owned()),
                        };
                    }
                    _ => redact(inner),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact),
        _ => {}
    }
}

/// A secret reference stays a reference; anything else is replaced.
fn redacted_value(value: &Value) -> Value {
    if value.get("kind").and_then(Value::as_str) == Some("secret") {
        let mut kept = Map::new();
        for key in ["kind", "ref", "revision"] {
            if let Some(v) = value.get(key) {
                kept.insert(key.to_owned(), v.clone());
            }
        }
        return Value::Object(kept);
    }
    json!({ "kind": "literal", "value": REDACTED })
}

fn server(registry: &Registry, view: &ServerView) -> Value {
    let state = &view.state;
    let stderr = registry
        .stderr(&view.config.id)
        .map(|tail| tail.last(STDERR_LINES))
        .unwrap_or_default();
    json!({
        "id": view.config.id.to_string(),
        "alias": view.config.alias,
        "enabled": view.config.enabled,
        "status": format!("{:?}", state.status),
        "statusForSeconds": state.since.elapsed().as_secs(),
        "reported": state.server_info.as_ref().map(|i| json!({ "name": i.name, "version": i.version })),
        "protocolVersion": state.protocol_version,
        "counts": {
            "tools": state.counts.tools,
            "resources": state.counts.resources,
            "resourceTemplates": state.counts.resource_templates,
            "prompts": state.counts.prompts,
        },
        "consecutiveFailures": state.consecutive_failures,
        "lastError": state.last_error,
        "login": {
            "failures": state.auth.failures,
            "blockedSince": state.auth.blocked_since.map(|t| t.to_rfc3339()),
            "reason": state.auth.reason,
        },
        "probe": state.last_probe.as_ref().map(|p| json!({
            "target": p.target,
            "milliseconds": p.outcome.as_ref().ok().map(|d| d.as_millis()),
            "error": p.outcome.as_ref().err(),
            "at": p.at.to_rfc3339(),
        })),
        "stderr": stderr,
    })
}

fn calls(registry: &Registry, include_payloads: bool) -> Vec<Value> {
    let log = registry.calls();
    log.list(&CallFilter::default())
        .into_iter()
        .map(|record| {
            let record = if include_payloads {
                log.get(record.id).unwrap_or(record)
            } else {
                record.summary()
            };
            serde_json::to_value(record).unwrap_or(Value::Null)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_that_can_hold_a_credential_is_masked() {
        let mut config = json!({
            "settings": { "logLevel": "info" },
            "catalogSources": [{ "url": "https://u:p@example.com/index.json?t=1" }],
            "servers": [{
                "alias": "sap",
                "transport": {
                    "type": "stdio",
                    "command": "npx",
                    "args": ["-y", "sap", "--token", "abc"],
                    "env": {
                        "SAP_HOST": { "kind": "literal", "value": "h.example.com" },
                        "SAP_PASSWORD": { "kind": "secret", "ref": "srv/SAP_PASSWORD", "revision": 2 },
                    },
                },
                "reachability": { "probe": { "url": "https://h.example.com/?sap-client=100" } },
            }, {
                "alias": "remote",
                "transport": { "type": "http", "url": "https://e.com/mcp", "headers": { "X-Tenant": { "kind": "literal", "value": "acme" } } },
            }],
        });
        redact(&mut config);
        let text = config.to_string();
        for hidden in [
            "h.example.com\"",
            "abc",
            "acme",
            "u:p@",
            "t=1",
            "sap-client",
        ] {
            assert!(!text.contains(hidden), "{hidden} in {text}");
        }
        let server = &config["servers"][0]["transport"];
        assert_eq!(server["env"]["SAP_HOST"]["value"], REDACTED);
        assert_eq!(server["env"]["SAP_PASSWORD"]["ref"], "srv/SAP_PASSWORD");
        assert_eq!(server["args"][3], "[hidden]");
        assert_eq!(config["settings"]["logLevel"], "info");
    }

    #[test]
    fn the_manifest_says_when_payloads_are_in() {
        let without = manifest(false);
        let with = manifest(true);
        let calls = |m: &[Section]| m.iter().find(|s| s.name == "calls").unwrap().contains;
        assert!(calls(&without).contains("No arguments or results"));
        assert!(calls(&with).contains("arguments, results and raw frames"));
    }
}
