//! "Template updated" (CATALOG.md §5, ADR-0049): a server built from an older
//! version of an entry the catalog now carries newer. Nothing is re-rendered
//! by itself; the person reviews the change, with their values, and takes it
//! or not.

use std::collections::BTreeSet;

use super::template::{Piece, Template, TemplateTransport, pieces};
use super::{Catalog, Entry, version};
use crate::config::{AuthKind, ConfigValue, Origin, ServerConfig, Transport};

/// The entry `origin` came from, when the catalog has a newer version of it
/// than the server was built from and the person did not set that one aside.
pub fn newer_for<'a>(catalog: &'a Catalog, origin: &Origin) -> Option<&'a Entry> {
    let entry = catalog.find(&origin.source_id, &origin.template_id)?;
    let newer = version(&entry.template.version) > version(&origin.template_version);
    let ignored = origin.ignored_version.as_deref() == Some(entry.template.version.as_str());
    (newer && !ignored).then_some(entry)
}

/// The secret parameters of `template` that `server` already holds: every
/// env variable or header the template puts the parameter in is a secret
/// reference on the server now, or the parameter is the bearer token and the
/// server sends one (ADR-0068). Left empty, such a parameter keeps its value.
/// A token the server held as a whole `Authorization` header is not one: it
/// carries the scheme, so it is asked for again.
pub fn kept_secrets(template: &Template, server: &ServerConfig) -> BTreeSet<String> {
    let mut kept = values_kept(template, server);
    if let (Some(key), Transport::Http(http) | Transport::Sse(http)) =
        (template.bearer_parameter(), &server.transport)
        && http.auth.kind == AuthKind::Bearer
        && http.auth.token_ref.is_some()
    {
        kept.insert(key.to_owned());
    }
    kept
}

fn values_kept(template: &Template, server: &ServerConfig) -> BTreeSet<String> {
    let (texts, values) = match (&template.transport, &server.transport) {
        (TemplateTransport::Stdio { env, .. }, Transport::Stdio(stdio)) => (env, &stdio.env),
        (TemplateTransport::Http { headers, .. }, Transport::Http(http)) => {
            (headers, &http.headers)
        }
        _ => return BTreeSet::new(),
    };
    template
        .parameters
        .iter()
        .filter(|p| p.secret)
        .filter(|p| {
            let mut names = texts.iter().filter(|(_, text)| {
                matches!(
                    pieces(text).as_deref(),
                    Ok([Piece::Param { key, transform: None }]) if *key == p.key
                )
            });
            let mut any = false;
            names.all(|(name, _)| {
                any = true;
                matches!(values.get(name), Some(ConfigValue::Secret(_)))
            }) && any
        })
        .map(|p| p.key.clone())
        .collect()
}

/// One field as a review shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    Text(String),
    /// Kept in the secret store; never shown.
    Secret,
}

/// A field that differs between the server as it is and as it would be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub field: String,
    pub before: Option<Shown>,
    pub after: Option<Shown>,
}

fn fields(server: &ServerConfig) -> Vec<(String, Shown)> {
    let text = |s: &str| Shown::Text(s.to_owned());
    let mut out = vec![("alias".to_owned(), text(&server.alias))];
    let values = match &server.transport {
        Transport::Stdio(stdio) => {
            out.push(("command".into(), text(&stdio.command)));
            for (i, arg) in stdio.args.iter().enumerate() {
                out.push((format!("args[{i}]"), text(arg)));
            }
            if let Some(cwd) = &stdio.cwd {
                out.push(("cwd".into(), Shown::Text(cwd.display().to_string())));
            }
            stdio
                .env
                .iter()
                .map(|(n, v)| (format!("env.{n}"), v))
                .collect::<Vec<_>>()
        }
        Transport::Http(http) | Transport::Sse(http) => {
            out.push(("url".into(), text(&http.url)));
            // The token is named, never shown (ADR-0068).
            if http.auth.kind == AuthKind::Bearer {
                out.push(("auth.bearer".into(), Shown::Secret));
            }
            http.headers
                .iter()
                .map(|(n, v)| (format!("headers.{n}"), v))
                .collect()
        }
    };
    for (name, value) in values {
        out.push((
            name,
            match value {
                ConfigValue::Literal(literal) => text(&literal.value),
                ConfigValue::Secret(_) => Shown::Secret,
            },
        ));
    }
    if let Some(reachability) = &server.reachability {
        if let Some(probe) = &reachability.probe {
            let kind = serde_json::to_value(probe.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            let target = match (&probe.url, &probe.host, probe.port) {
                (Some(url), _, _) => url.clone(),
                (None, Some(host), Some(port)) => format!("{host}:{port}"),
                (None, Some(host), None) => host.clone(),
                _ => String::new(),
            };
            out.push((
                "probe".into(),
                Shown::Text(format!("{kind} {target}").trim().to_owned()),
            ));
        }
        if let Some(hint) = &reachability.hint {
            out.push(("hint".into(), text(hint)));
        }
    }
    if let Some(auth) = &server.auth {
        for (i, pattern) in auth.failure_patterns.iter().enumerate() {
            out.push((format!("failurePatterns[{i}]"), text(pattern)));
        }
        if let Some(n) = auth.lockout_after_attempts {
            out.push(("lockoutAfterAttempts".into(), Shown::Text(n.to_string())));
        }
    }
    if let Some(ms) = server.limits.call_timeout_ms {
        out.push(("callTimeoutMs".into(), Shown::Text(ms.to_string())));
    }
    out.push((
        "startTimeoutMs".into(),
        Shown::Text(server.limits.start_timeout_ms.to_string()),
    ));
    if let Some(origin) = &server.origin {
        out.push(("templateVersion".into(), text(&origin.template_version)));
    }
    out
}

/// What differs between `before` and `after`, field by field, in the order
/// a server's page shows them.
pub fn changes(before: &ServerConfig, after: &ServerConfig) -> Vec<Change> {
    let before = fields(before);
    let after = fields(after);
    let mut names: Vec<&String> = before.iter().map(|(n, _)| n).collect();
    for (name, _) in &after {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let find = |list: &[(String, Shown)], name: &str| {
        list.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    };
    names
        .into_iter()
        .filter_map(|name| {
            let (b, a) = (find(&before, name), find(&after, name));
            (b != a).then(|| Change {
                field: name.clone(),
                before: b,
                after: a,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::OFFICIAL;
    use crate::config::{Extra, SecretRef};

    fn sap() -> &'static Entry {
        Catalog::bundled().find(OFFICIAL, "sap-abap-adt").unwrap()
    }

    fn origin(version: &str, ignored: Option<&str>) -> Origin {
        Origin {
            template_id: "sap-abap-adt".into(),
            template_version: version.into(),
            source_id: OFFICIAL.into(),
            parameters: Default::default(),
            ignored_version: ignored.map(str::to_owned),
            extra: Extra::new(),
        }
    }

    #[test]
    fn only_a_newer_version_not_set_aside_is_offered() {
        let catalog = Catalog::bundled();
        let current = &sap().template.version;
        assert!(newer_for(catalog, &origin(current, None)).is_none());
        assert!(newer_for(catalog, &origin("0.0.1", None)).is_some());
        assert!(newer_for(catalog, &origin("0.0.1", Some(current))).is_none());
        assert!(newer_for(catalog, &origin("0.0.1", Some("0.0.2"))).is_some());
        assert!(newer_for(catalog, &origin("99.0.0", None)).is_none());
        let mut gone = origin("0.0.1", None);
        gone.template_id = "not-in-the-catalog".into();
        assert!(newer_for(catalog, &gone).is_none());
    }

    #[test]
    fn a_secret_is_kept_only_where_the_server_holds_it_as_a_reference() {
        let template = &sap().template;
        let mut server = ServerConfig::new(
            "sap-dev",
            Transport::Stdio(crate::config::StdioTransport {
                command: "npx".into(),
                args: vec![],
                cwd: None,
                env: Default::default(),
                extra: Extra::new(),
            }),
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(kept_secrets(template, &server).is_empty());
        let reference = SecretRef(format!("{}/SAP_PASSWORD", server.id));
        if let Transport::Stdio(stdio) = &mut server.transport {
            stdio
                .env
                .insert("SAP_PASSWORD".into(), ConfigValue::literal("typed in"));
        }
        assert!(
            kept_secrets(template, &server).is_empty(),
            "a literal is not kept"
        );
        if let Transport::Stdio(stdio) = &mut server.transport {
            stdio
                .env
                .insert("SAP_PASSWORD".into(), ConfigValue::secret(reference));
        }
        assert_eq!(
            kept_secrets(template, &server)
                .into_iter()
                .collect::<Vec<_>>(),
            ["password"]
        );
    }

    #[test]
    fn changes_name_each_field_and_never_a_secret() {
        let stdio = |args: Vec<&str>, env: Vec<(&str, ConfigValue)>| {
            Transport::Stdio(crate::config::StdioTransport {
                command: "npx".into(),
                args: args.into_iter().map(str::to_owned).collect(),
                cwd: None,
                env: env.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
                extra: Extra::new(),
            })
        };
        let mut before =
            ServerConfig::new("sap-dev", stdio(vec![], vec![]), chrono::Utc::now()).unwrap();
        let reference = SecretRef(format!("{}/SAP_PASSWORD", before.id));
        before.transport = stdio(
            vec!["-y", "mcp-abap-adt"],
            vec![
                ("SAP_URL", ConfigValue::literal("https://dev")),
                ("SAP_PASSWORD", ConfigValue::secret(reference.clone())),
            ],
        );
        let mut after = before.clone();
        after.transport = stdio(
            vec!["-y", "mcp-abap-adt@2"],
            vec![
                ("SAP_URL", ConfigValue::literal("https://dev")),
                ("SAP_PASS", ConfigValue::secret(reference)),
            ],
        );
        let changes = changes(&before, &after);
        let fields: Vec<&str> = changes.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(fields, ["args[1]", "env.SAP_PASSWORD", "env.SAP_PASS"]);
        assert_eq!(changes[1].before, Some(Shown::Secret));
        assert_eq!(changes[1].after, None);
        assert_eq!(changes[2].after, Some(Shown::Secret));
    }
}
