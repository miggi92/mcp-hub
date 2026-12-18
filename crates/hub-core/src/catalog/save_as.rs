//! "Save as template" (CATALOG.md §6, ADR-0050): a configured server turned
//! into a template. Each value the server holds is a candidate parameter; the
//! person picks which become parameters. A secret, a value that looks like a
//! credential and a value holding `${` always do, without their value, so a
//! saved or exported template never carries one.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::local::parse;
use super::template::ParamType;
use crate::config::{ConfigValue, Issue, ServerConfig, Transport};
use crate::redact::{is_credential_env, is_credential_header};

/// Where a value sits on the server.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    Arg(usize),
    Cwd,
    Url,
    /// An env variable, or a header of a remote server.
    Value(String),
}

impl Place {
    /// How the review names it: `args[1]`, `env.SAP_URL`, `url`, …
    pub fn path(&self, remote: bool) -> String {
        match self {
            Self::Arg(i) => format!("args[{i}]"),
            Self::Cwd => "cwd".into(),
            Self::Url => "url".into(),
            Self::Value(name) if remote => format!("headers.{name}"),
            Self::Value(name) => format!("env.{name}"),
        }
    }
}

/// Why a value has to be a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forced {
    /// Kept in the secret store.
    Secret,
    /// A literal whose name looks like a credential.
    Credential,
    /// Holds `${`, which a template would read as a placeholder.
    Placeholder,
}

/// One value of the server that could become a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub place: Place,
    /// The value as it is; `None` for a secret or a credential, which are
    /// never shown or kept.
    pub value: Option<String>,
    pub forced: Option<Forced>,
    /// Ticked when the form opens.
    pub suggested: bool,
    pub key: String,
    pub label: String,
    pub kind: ParamType,
}

impl Candidate {
    /// A parameter whose value lives in the secret store.
    pub fn secret(&self) -> bool {
        matches!(self.forced, Some(Forced::Secret | Forced::Credential))
    }
}

/// What the form starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub id: String,
    pub name: String,
    pub description: String,
    pub candidates: Vec<Candidate>,
}

/// One value the person made a parameter, with its key and label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub place: Place,
    pub key: String,
    pub label: String,
}

/// What the person asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveAs {
    pub id: String,
    pub version: String,
    pub name: String,
    pub description: String,
    /// The chosen parameters. Forced ones are parameters whether listed or
    /// not; listed, their key and label count.
    pub parameters: Vec<Choice>,
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(64).collect()
}

fn key_for(name: &str) -> String {
    let mut key: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if !key.starts_with(|c: char| c.is_ascii_alphabetic()) {
        key.insert_str(0, "p_");
    }
    key.chars().take(64).collect()
}

fn kind_of(value: &str) -> ParamType {
    let looks_like_path = std::path::Path::new(value).is_absolute()
        || value.starts_with('/')
        || value.starts_with('~')
        || (value.len() > 2
            && value.as_bytes()[1] == b':'
            && matches!(value.as_bytes()[2], b'\\' | b'/'));
    match url::Url::parse(value) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.host().is_some() => ParamType::Url,
        _ if looks_like_path => ParamType::Path,
        _ => ParamType::String,
    }
}

/// Every value of `server` that could become a parameter, the likely ones
/// ticked.
pub fn propose(server: &ServerConfig) -> Proposal {
    let mut candidates = Vec::new();
    let literal = |candidates: &mut Vec<Candidate>,
                   place: Place,
                   value: &str,
                   label: String,
                   key: String,
                   credential: bool| {
        let kind = kind_of(value);
        let forced = if credential {
            Some(Forced::Credential)
        } else if value.contains("${") {
            Some(Forced::Placeholder)
        } else {
            None
        };
        let suggested = forced.is_some()
            || match &place {
                Place::Arg(_) => kind != ParamType::String,
                _ => true,
            };
        candidates.push(Candidate {
            value: (!credential).then(|| value.to_owned()),
            place,
            forced,
            suggested,
            key,
            label,
            kind,
        });
    };
    let values = match &server.transport {
        Transport::Stdio(stdio) => {
            for (i, arg) in stdio.args.iter().enumerate() {
                literal(
                    &mut candidates,
                    Place::Arg(i),
                    arg,
                    format!("Argument {}", i + 1),
                    format!("arg{}", i + 1),
                    false,
                );
            }
            if let Some(cwd) = &stdio.cwd {
                literal(
                    &mut candidates,
                    Place::Cwd,
                    &cwd.display().to_string(),
                    "Working directory".into(),
                    "cwd".into(),
                    false,
                );
            }
            stdio
                .env
                .iter()
                .map(|(n, v)| (n, v, is_credential_env(n)))
                .collect::<Vec<_>>()
        }
        Transport::Http(http) | Transport::Sse(http) => {
            literal(
                &mut candidates,
                Place::Url,
                &http.url,
                "URL".into(),
                "url".into(),
                false,
            );
            http.headers
                .iter()
                .map(|(n, v)| (n, v, is_credential_header(n)))
                .collect()
        }
    };
    for (name, value, credential) in values {
        match value {
            ConfigValue::Literal(text) => literal(
                &mut candidates,
                Place::Value(name.clone()),
                &text.value,
                name.clone(),
                key_for(name),
                credential,
            ),
            ConfigValue::Secret(_) => candidates.push(Candidate {
                place: Place::Value(name.clone()),
                value: None,
                forced: Some(Forced::Secret),
                suggested: true,
                key: key_for(name),
                label: name.clone(),
                kind: ParamType::String,
            }),
        }
    }
    let name = server
        .display_name
        .clone()
        .unwrap_or_else(|| server.alias.clone());
    Proposal {
        id: slug(&server.alias),
        description: server
            .description
            .clone()
            .unwrap_or_else(|| format!("Saved from the server {}.", server.alias)),
        name,
        candidates,
    }
}

fn issue(path: impl Into<String>, message: impl Into<String>) -> Issue {
    Issue {
        path: path.into(),
        message: message.into(),
    }
}

/// The template `choice` makes of `server`, as JSON text, checked as an
/// import is. Never holds a secret's value.
pub fn build(server: &ServerConfig, choice: &SaveAs) -> Result<String, Vec<Issue>> {
    let remote = !matches!(server.transport, Transport::Stdio(_));
    if matches!(server.transport, Transport::Sse(_)) {
        return Err(vec![issue(
            "transport",
            "a legacy SSE server cannot be saved as a template",
        )]);
    }
    let proposal = propose(server);
    let mut issues = Vec::new();
    for c in &choice.parameters {
        if !proposal.candidates.iter().any(|p| p.place == c.place) {
            issues.push(issue(c.place.path(remote), "the server has no such value"));
        }
    }
    // Each candidate that becomes a parameter, with the key and label it gets.
    let mut made: Vec<(&Candidate, String, String)> = Vec::new();
    for candidate in &proposal.candidates {
        let chosen = choice
            .parameters
            .iter()
            .find(|c| c.place == candidate.place);
        match (chosen, candidate.forced) {
            (Some(c), _) => made.push((
                candidate,
                c.key.trim().to_owned(),
                c.label.trim().to_owned(),
            )),
            (None, Some(_)) => {
                made.push((candidate, candidate.key.clone(), candidate.label.clone()))
            }
            (None, None) => {}
        }
    }
    let mut keys = BTreeSet::from(["alias".to_owned()]);
    for (candidate, key, label) in &made {
        let at = format!("parameters.{}", candidate.place.path(remote));
        if !keys.insert(key.clone()) {
            issues.push(issue(&at, format!("the key {key:?} is used twice")));
        }
        if label.is_empty() {
            issues.push(issue(&at, "needs a label"));
        }
    }
    if choice.name.trim().is_empty() {
        issues.push(issue("name", "cannot be empty"));
    }
    if !issues.is_empty() {
        return Err(issues);
    }

    let placeholder = |place: &Place, literal: &str| -> String {
        made.iter()
            .find(|(c, _, _)| &c.place == place)
            .map_or_else(|| literal.to_owned(), |(_, key, _)| format!("${{{key}}}"))
    };
    let mut parameters = vec![json!({
        "key": "alias",
        "label": "Alias",
        "type": "alias",
        "default": server.alias,
        "help": "Prefix for this server's tool names."
    })];
    for (candidate, key, label) in &made {
        let mut p = Map::new();
        p.insert("key".into(), key.clone().into());
        p.insert("label".into(), label.clone().into());
        let kind = serde_json::to_value(candidate_kind(candidate)).expect("serialisable");
        p.insert("type".into(), kind);
        p.insert("required".into(), true.into());
        if candidate.secret() {
            p.insert("secret".into(), true.into());
        } else if candidate.forced.is_none()
            && let Some(value) = &candidate.value
        {
            p.insert("default".into(), value.clone().into());
        }
        parameters.push(Value::Object(p));
    }

    let transport = match &server.transport {
        Transport::Stdio(stdio) => {
            let mut t = json!({
                "type": "stdio",
                "command": stdio.command,
                "args": stdio.args.iter().enumerate()
                    .map(|(i, a)| placeholder(&Place::Arg(i), a))
                    .collect::<Vec<_>>(),
                "env": stdio.env.keys()
                    .map(|n| (n.clone(), Value::String(placeholder(&Place::Value(n.clone()), &literal_of(&stdio.env[n])))))
                    .collect::<Map<_, _>>(),
            });
            if let Some(cwd) = &stdio.cwd {
                t["cwd"] = placeholder(&Place::Cwd, &cwd.display().to_string()).into();
            }
            t
        }
        Transport::Http(http) | Transport::Sse(http) => {
            let mut t = json!({
                "type": "http",
                "url": placeholder(&Place::Url, &http.url),
                "headers": http.headers.keys()
                    .map(|n| (n.clone(), Value::String(placeholder(&Place::Value(n.clone()), &literal_of(&http.headers[n])))))
                    .collect::<Map<_, _>>(),
            });
            // A bearer token becomes a secret parameter of its own, without
            // its value (ADR-0068).
            if http.auth.kind == crate::config::AuthKind::Bearer {
                let key = ["token", "bearer_token"]
                    .into_iter()
                    .map(str::to_owned)
                    .chain((2..).map(|n| format!("token_{n}")))
                    .find(|k| !keys.contains(k))
                    .expect("an endless list has a free key");
                parameters.push(json!({
                    "key": key,
                    "label": "Bearer token",
                    "type": "string",
                    "required": true,
                    "secret": true,
                    "help": "The token alone, without the word Bearer: the hub adds it."
                }));
                t["auth"] = json!({ "kind": "bearer", "token": key });
            }
            t
        }
    };

    // Schema 1 where it does, so that an older app can still import it.
    let schema = if transport.get("auth").is_some() {
        super::template::AUTH_SCHEMA_VERSION
    } else {
        1
    };
    let mut template = json!({
        "schemaVersion": schema,
        "id": choice.id.trim(),
        "version": choice.version.trim(),
        "name": choice.name.trim(),
        "description": choice.description.trim(),
        "parameters": parameters,
        "transport": transport,
        "defaults": { "startPolicy": server.start_policy },
        "instancing": { "multiple": true, "aliasFrom": "alias" },
    });
    if let Some(ms) = server.limits.call_timeout_ms {
        template["defaults"]["limits"] = json!({ "callTimeoutMs": ms });
    }
    if let Some(reachability) = &server.reachability {
        let mut r = Map::new();
        if let Some(probe) = &reachability.probe {
            r.insert("probe".into(), probe_json(probe, &made));
        }
        if let Some(hint) = &reachability.hint {
            r.insert("hint".into(), hint.clone().into());
        }
        if !r.is_empty() {
            template["reachability"] = Value::Object(r);
        }
    }
    if let Some(auth) = &server.auth {
        let mut a = json!({ "failurePatterns": auth.failure_patterns });
        if let Some(n) = auth.lockout_after_attempts {
            a["lockoutAfterAttempts"] = n.into();
        }
        template["auth"] = a;
    }

    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&template).expect("serialisable")
    );
    parse(&text).map(|_| text)
}

fn candidate_kind(candidate: &Candidate) -> ParamType {
    if candidate.secret() || candidate.forced == Some(Forced::Placeholder) {
        ParamType::String
    } else {
        candidate.kind
    }
}

/// A literal's text; a secret has none here.
fn literal_of(value: &ConfigValue) -> String {
    match value {
        ConfigValue::Literal(literal) => literal.value.clone(),
        ConfigValue::Secret(_) => String::new(),
    }
}

/// The probe, its host, port or URL taken from a URL parameter where they
/// match it, so each instance probes its own system.
fn probe_json(probe: &crate::config::Probe, made: &[(&Candidate, String, String)]) -> Value {
    let urls: Vec<(url::Url, &str)> = made
        .iter()
        .filter(|(c, _, _)| c.kind == ParamType::Url && c.forced.is_none())
        .filter_map(|(c, key, _)| Some((url::Url::parse(c.value.as_deref()?).ok()?, key.as_str())))
        .collect();
    let mut p = json!({ "kind": probe.kind });
    if let Some(host) = &probe.host {
        p["host"] = urls
            .iter()
            .find(|(u, _)| u.host_str() == Some(host.as_str()))
            .map_or_else(|| host.clone(), |(_, key)| format!("${{{key}|host}}"))
            .into();
    }
    if let Some(port) = probe.port {
        p["port"] = urls
            .iter()
            .find(|(u, _)| u.port_or_known_default() == Some(port))
            .map_or_else(|| port.to_string(), |(_, key)| format!("${{{key}|port}}"))
            .into();
    }
    if let Some(url) = &probe.url {
        p["url"] = urls
            .iter()
            .find(|(u, _)| u.as_str() == url || u.as_str().trim_end_matches('/') == url)
            .map_or_else(|| url.clone(), |(_, key)| format!("${{{key}}}"))
            .into();
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::template::Template;
    use crate::config::{Extra, Probe, ProbeKind, Reachability, SecretRef, StdioTransport};

    /// Made up at run time: a literal that looks like a password would be
    /// reported by secret scanners.
    fn made_up() -> String {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).unwrap();
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn sap_server(password: &str) -> ServerConfig {
        let mut server = ServerConfig::new(
            "sap-dev",
            Transport::Stdio(StdioTransport {
                command: "npx".into(),
                args: vec!["-y".into(), "mcp-abap-adt".into()],
                cwd: None,
                env: Default::default(),
                extra: Extra::new(),
            }),
            chrono::Utc::now(),
        )
        .unwrap();
        let reference = SecretRef(format!("{}/SAP_PASSWORD", server.id));
        if let Transport::Stdio(stdio) = &mut server.transport {
            stdio.env.insert(
                "SAP_URL".into(),
                ConfigValue::literal("https://sap-dev.example.com:44300"),
            );
            stdio
                .env
                .insert("SAP_CLIENT".into(), ConfigValue::literal("100"));
            stdio
                .env
                .insert("SAP_PASSWORD".into(), ConfigValue::secret(reference));
            stdio
                .env
                .insert("API_TOKEN".into(), ConfigValue::literal(password));
            stdio
                .env
                .insert("ODD".into(), ConfigValue::literal("${HOME}/x"));
        }
        server.reachability = Some(Reachability {
            probe: Some(Probe {
                kind: ProbeKind::Tls,
                host: Some("sap-dev.example.com".into()),
                port: Some(44300),
                url: None,
                timeout_ms: None,
                extra: Extra::new(),
            }),
            hint: Some("VPN only.".into()),
            extra: Extra::new(),
        });
        server
    }

    #[test]
    fn a_bearer_token_becomes_a_secret_parameter_without_its_value() {
        let mut server = ServerConfig::new(
            "adt",
            Transport::Http(crate::config::HttpTransport {
                url: "http://localhost:2234/mcp".into(),
                headers: Default::default(),
                auth: Default::default(),
                extra: Extra::new(),
            }),
            chrono::Utc::now(),
        )
        .unwrap();
        let choice = SaveAs {
            id: "adt".into(),
            version: "1.0.0".into(),
            name: "ADT".into(),
            description: String::new(),
            parameters: vec![],
        };
        let plain: Value = serde_json::from_str(&build(&server, &choice).unwrap()).unwrap();
        assert_eq!(plain["schemaVersion"], 1, "an older app can import it");
        assert!(plain["transport"].get("auth").is_none());

        if let Transport::Http(http) = &mut server.transport {
            http.auth.kind = crate::config::AuthKind::Bearer;
            http.auth.token_ref = Some(crate::server_admin::bearer_ref(&server.id));
        }
        let text = build(&server, &choice).unwrap();
        assert!(!text.contains("/bearer"), "no reference to the token");
        let template: Template = serde_json::from_str(&text).unwrap();
        assert!(template.check().is_empty(), "{:?}", template.check());
        assert_eq!(template.schema_version, 2);
        assert_eq!(template.bearer_parameter(), Some("token"));
        let token = template.parameter("token").unwrap();
        assert!(token.secret && token.required && token.default.is_none());
    }

    #[test]
    fn the_proposal_ticks_values_and_never_shows_a_secret() {
        let password = made_up();
        let server = sap_server(&password);
        let proposal = propose(&server);
        assert_eq!(proposal.id, "sap-dev");
        let find = |name: &str| {
            proposal
                .candidates
                .iter()
                .find(|c| c.place == Place::Value(name.into()))
                .unwrap()
        };
        assert_eq!(find("SAP_URL").kind, ParamType::Url);
        assert!(find("SAP_URL").suggested);
        assert_eq!(find("SAP_PASSWORD").forced, Some(Forced::Secret));
        assert_eq!(find("API_TOKEN").forced, Some(Forced::Credential));
        assert_eq!(find("API_TOKEN").value, None, "a credential is never shown");
        assert_eq!(find("ODD").forced, Some(Forced::Placeholder));
        let args: Vec<bool> = proposal
            .candidates
            .iter()
            .filter(|c| matches!(c.place, Place::Arg(_)))
            .map(|c| c.suggested)
            .collect();
        assert_eq!(args, [false, false], "plain arguments stay literal");
        assert!(!format!("{proposal:?}").contains(&password));
    }

    #[test]
    fn the_template_holds_placeholders_where_chosen_and_no_secret() {
        let password = made_up();
        let server = sap_server(&password);
        let choice = SaveAs {
            id: "my-sap".into(),
            version: "1.0.0".into(),
            name: "My SAP".into(),
            description: "Ours.".into(),
            parameters: vec![
                Choice {
                    place: Place::Value("SAP_URL".into()),
                    key: "host".into(),
                    label: "Host".into(),
                },
                Choice {
                    place: Place::Value("SAP_PASSWORD".into()),
                    key: "password".into(),
                    label: "Password".into(),
                },
            ],
        };
        let text = build(&server, &choice).unwrap();
        assert!(!text.contains(&password));
        let template: Template = serde_json::from_str(&text).unwrap();
        assert!(template.check().is_empty());
        let crate::catalog::TemplateTransport::Stdio { env, args, .. } = &template.transport else {
            panic!("stdio")
        };
        assert_eq!(env["SAP_URL"], "${host}");
        assert_eq!(env["SAP_CLIENT"], "100", "not chosen: a literal");
        assert_eq!(env["SAP_PASSWORD"], "${password}");
        assert_eq!(
            env["API_TOKEN"], "${api_token}",
            "forced, though not chosen"
        );
        assert_eq!(env["ODD"], "${odd}");
        assert_eq!(args, &["-y", "mcp-abap-adt"]);
        let password_param = template.parameter("password").unwrap();
        assert!(password_param.secret && password_param.default.is_none());
        assert_eq!(template.parameter("host").unwrap().kind, ParamType::Url);
        let probe = template.reachability.unwrap().probe.unwrap();
        assert_eq!(probe.host.as_deref(), Some("${host|host}"));
        assert_eq!(probe.port.as_deref(), Some("${host|port}"));

        // The values render back into the server as it was.
        let rendered = crate::catalog::render(
            &serde_json::from_str(&text).unwrap(),
            serde_json::json!({ "password": "x", "api_token": "y", "odd": "${HOME}/x" })
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(rendered.alias, "sap-dev");

        let twice = SaveAs {
            parameters: vec![Choice {
                place: Place::Value("SAP_URL".into()),
                key: "alias".into(),
                label: "Host".into(),
            }],
            ..choice
        };
        assert!(
            build(&server, &twice).is_err(),
            "alias is taken by the alias"
        );
    }
}
