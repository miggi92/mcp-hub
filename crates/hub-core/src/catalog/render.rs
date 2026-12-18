//! Rendering a template with the values a person typed (CATALOG.md §4,
//! ADR-0047): strict, one pass, no expressions. Each value lands inside
//! exactly one argv element, env value, header value or URL; a secret only
//! ever as a whole env or header value, as a reference.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::template::{
    ParamType, Parameter, Piece, Template, TemplateTransport, Transform, pieces,
};
use crate::config::{AuthPolicy, Issue, Probe, Reachability, StartPolicy};
use crate::secrets::Secret;

/// What one env variable or header becomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderedValue {
    Literal(String),
    /// The value of this secret parameter, kept in the secret store.
    Secret {
        parameter: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderedTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        cwd: Option<String>,
    },
    Http {
        url: String,
        /// The secret parameter whose value is sent as a bearer token
        /// (ADR-0068).
        bearer: Option<String>,
    },
}

/// A template with its values in: what installing it would write.
#[derive(Debug)]
pub struct Rendered {
    pub alias: String,
    pub transport: RenderedTransport,
    /// `env` for a process, headers for a remote server.
    pub values: Vec<(String, RenderedValue)>,
    pub reachability: Option<Reachability>,
    pub auth: Option<AuthPolicy>,
    pub start_policy: StartPolicy,
    pub call_timeout_ms: Option<u64>,
    pub start_timeout_ms: Option<u64>,
    /// The values that are not secret, as typed: `origin.parameters`.
    pub parameters: Map<String, Value>,
    /// The secret values, by parameter.
    pub secrets: BTreeMap<String, Secret>,
}

/// A value as text, checked against its parameter. `None` when it is empty.
fn text_of(parameter: &Parameter, value: &Value) -> Result<Option<String>, String> {
    let text = match (parameter.kind, value) {
        (_, Value::Null) => return Ok(None),
        (ParamType::Number, Value::Number(n)) => n.to_string(),
        (ParamType::Number, Value::String(s)) if s.trim().is_empty() => return Ok(None),
        (ParamType::Number, Value::String(s)) => match s.trim().parse::<f64>() {
            Ok(n) if n.is_finite() => s.trim().to_owned(),
            _ => return Err("must be a number".into()),
        },
        (ParamType::Number, _) => return Err("must be a number".into()),
        (ParamType::Boolean, Value::Bool(b)) => b.to_string(),
        (ParamType::Boolean, _) => return Err("must be true or false".into()),
        (_, Value::String(s)) if s.is_empty() => return Ok(None),
        (_, Value::String(s)) => s.clone(),
        (_, _) => return Err("must be text".into()),
    };
    match parameter.kind {
        ParamType::Url => match url::Url::parse(&text) {
            Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => {}
            _ => return Err("must be an http or https URL, such as https://host:port".into()),
        },
        ParamType::Path if text.contains('\0') => return Err("must not contain NUL".into()),
        ParamType::Enum if !parameter.options.contains(&text) => {
            return Err(format!("must be one of: {}", parameter.options.join(", ")));
        }
        _ => {}
    }
    if let Some(pattern) = &parameter.pattern {
        let whole = regex::Regex::new(&format!("^(?:{pattern})$")).map_err(|e| e.to_string())?;
        if !whole.is_match(&text) {
            return Err(format!("does not match {pattern}"));
        }
    }
    Ok(Some(text))
}

fn transformed(value: &str, transform: Option<Transform>) -> Result<String, String> {
    Ok(match transform {
        None => value.to_owned(),
        Some(Transform::Lower) => value.to_lowercase(),
        Some(Transform::Upper) => value.to_uppercase(),
        Some(Transform::Trim) => value.trim().to_owned(),
        Some(Transform::Slug) => {
            let mut slug = String::new();
            for c in value.chars().flat_map(char::to_lowercase) {
                if c.is_ascii_alphanumeric() {
                    slug.push(c);
                } else if !slug.ends_with('-') {
                    slug.push('-');
                }
            }
            slug.trim_matches('-').to_owned()
        }
        Some(Transform::Host) => url::Url::parse(value)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .ok_or("has no host")?,
        Some(Transform::Port) => url::Url::parse(value)
            .ok()
            .and_then(|u| u.port_or_known_default())
            .map(|p| p.to_string())
            .ok_or("has no port")?,
    })
}

struct Renderer<'a> {
    template: &'a Template,
    /// Non-secret values, as text.
    texts: BTreeMap<String, String>,
    issues: Vec<Issue>,
}

impl Renderer<'_> {
    /// Substitute every placeholder in `text`. A missing value is a problem
    /// named after the parameter.
    fn text(&mut self, path: &str, text: &str) -> Option<String> {
        let pieces = match pieces(text) {
            Ok(pieces) => pieces,
            Err(e) => {
                self.issues.push(Issue {
                    path: path.into(),
                    message: e,
                });
                return None;
            }
        };
        let mut out = String::new();
        let mut complete = true;
        for piece in pieces {
            match piece {
                Piece::Text(text) => out.push_str(&text),
                Piece::Param { key, transform } => match self.texts.get(&key) {
                    Some(value) => match transformed(value, transform) {
                        Ok(value) => out.push_str(&value),
                        Err(e) => {
                            self.issues.push(Issue {
                                path: key,
                                message: e,
                            });
                            complete = false;
                        }
                    },
                    None => {
                        let label = self
                            .template
                            .parameter(&key)
                            .map_or(key.as_str(), |p| p.label.as_str())
                            .to_owned();
                        self.issues.push(Issue {
                            path: key,
                            message: format!("{label} is needed by {path}"),
                        });
                        complete = false;
                    }
                },
            }
        }
        complete.then_some(out)
    }

    /// An env variable or header: a secret reference, left out, or text.
    fn value(
        &mut self,
        path: &str,
        text: &str,
        held: &BTreeSet<String>,
    ) -> Option<Option<RenderedValue>> {
        if let Ok(pieces) = pieces(text)
            && let [
                Piece::Param {
                    key,
                    transform: None,
                },
            ] = pieces.as_slice()
            && let Some(parameter) = self.template.parameter(key)
        {
            if parameter.secret {
                return Some(held.contains(key).then(|| RenderedValue::Secret {
                    parameter: key.clone(),
                }));
            }
            if !parameter.required && !self.texts.contains_key(key) {
                return Some(None);
            }
        }
        self.text(path, text)
            .map(|t| Some(RenderedValue::Literal(t)))
    }
}

/// Render `template` with `values`, keyed by parameter. Every problem is
/// returned at once, each under the parameter it is about where it can be.
pub fn render(template: &Template, values: &Map<String, Value>) -> Result<Rendered, Vec<Issue>> {
    render_keeping(template, values, &BTreeSet::new())
}

/// [`render`] for a server that already holds the secret parameters in
/// `kept` (ADR-0049): one left empty keeps its stored value, so it is
/// rendered as a reference with no value in [`Rendered::secrets`].
pub fn render_keeping(
    template: &Template,
    values: &Map<String, Value>,
    kept: &BTreeSet<String>,
) -> Result<Rendered, Vec<Issue>> {
    let mut issues = template.check();
    if !issues.is_empty() {
        return Err(issues);
    }
    for key in values.keys() {
        if template.parameter(key).is_none() {
            issues.push(Issue {
                path: key.clone(),
                message: "is not a parameter of this template".into(),
            });
        }
    }

    let alias_key = template.alias_parameter().map(|p| p.key.clone());
    let mut texts = BTreeMap::new();
    let mut secrets = BTreeMap::new();
    let mut parameters = Map::new();
    for parameter in &template.parameters {
        let given = values.get(&parameter.key).cloned().unwrap_or(Value::Null);
        let given_text = match text_of(parameter, &given) {
            Ok(text) => text,
            Err(e) => {
                issues.push(Issue {
                    path: parameter.key.clone(),
                    message: e,
                });
                continue;
            }
        };
        // The alias's default is rendered below, with the others' values.
        let is_alias = Some(&parameter.key) == alias_key.as_ref();
        let text = match given_text {
            Some(text) => Some(text),
            None if is_alias => None,
            None => match &parameter.default {
                Some(default) => match text_of(parameter, default) {
                    Ok(text) => text,
                    Err(e) => {
                        issues.push(Issue {
                            path: parameter.key.clone(),
                            message: format!("the template's default {e}"),
                        });
                        continue;
                    }
                },
                None => None,
            },
        };
        match text {
            Some(text) if parameter.secret => {
                secrets.insert(parameter.key.clone(), Secret::new(text));
            }
            Some(text) => {
                let typed = match parameter.kind {
                    ParamType::Boolean => Value::Bool(text == "true"),
                    ParamType::Number => {
                        serde_json::from_str(&text).unwrap_or(Value::String(text.clone()))
                    }
                    _ => Value::String(text.clone()),
                };
                parameters.insert(parameter.key.clone(), typed);
                texts.insert(parameter.key.clone(), text);
            }
            None if parameter.secret && kept.contains(&parameter.key) => {}
            None if parameter.required && !is_alias => issues.push(Issue {
                path: parameter.key.clone(),
                message: format!("{} is required", parameter.label),
            }),
            None => {}
        }
    }
    // The hub writes "Bearer " itself; a token typed with it would be sent
    // twice, and it is not guessed away (ADR-0068).
    if let Some(key) = template.bearer_parameter()
        && let Some(token) = secrets.get(key)
        && has_bearer_prefix(token.expose())
    {
        issues.push(Issue {
            path: key.to_owned(),
            message: "enter the token alone, without the word Bearer in front".into(),
        });
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    // Secrets with a value now, and kept ones that still have theirs.
    let held: BTreeSet<String> = secrets
        .keys()
        .cloned()
        .chain(
            kept.iter()
                .filter(|k| template.parameter(k).is_some_and(|p| p.secret))
                .cloned(),
        )
        .collect();

    let mut renderer = Renderer {
        template,
        texts,
        issues,
    };
    let alias = match (
        &alias_key,
        alias_key
            .as_ref()
            .and_then(|k| renderer.texts.get(k).cloned()),
    ) {
        (_, Some(alias)) => Some(alias),
        (Some(key), None) => {
            let default = template
                .parameter(key)
                .and_then(|p| p.default.as_ref())
                .and_then(Value::as_str)
                .map(str::to_owned);
            match default {
                Some(default) => renderer.text(key, &default),
                None => {
                    renderer.issues.push(Issue {
                        path: key.clone(),
                        message: "an alias is required".into(),
                    });
                    None
                }
            }
        }
        (None, None) => Some(template.id.clone()),
    };
    if let (Some(key), Some(alias)) = (&alias_key, &alias) {
        parameters.insert(key.clone(), Value::String(alias.clone()));
    }

    let mut values = Vec::new();
    let transport = match &template.transport {
        TemplateTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let command = renderer.text("transport.command", command);
            let args: Vec<Option<String>> = args
                .iter()
                .enumerate()
                .map(|(i, a)| renderer.text(&format!("transport.args[{i}]"), a))
                .collect();
            let cwd = cwd.as_ref().map(|c| renderer.text("transport.cwd", c));
            for (name, text) in env {
                if let Some(Some(value)) =
                    renderer.value(&format!("transport.env.{name}"), text, &held)
                {
                    values.push((name.clone(), value));
                }
            }
            RenderedTransport::Stdio {
                command: command.unwrap_or_default(),
                args: args.into_iter().map(Option::unwrap_or_default).collect(),
                cwd: cwd.flatten(),
            }
        }
        TemplateTransport::Http { url, headers, .. } => {
            let url = renderer.text("transport.url", url);
            for (name, text) in headers {
                if let Some(Some(value)) =
                    renderer.value(&format!("transport.headers.{name}"), text, &held)
                {
                    values.push((name.clone(), value));
                }
            }
            RenderedTransport::Http {
                url: url.unwrap_or_default(),
                bearer: template.bearer_parameter().map(str::to_owned),
            }
        }
    };

    let reachability = template.reachability.as_ref().map(|r| {
        let probe = r.probe.as_ref().map(|p| {
            let host = p
                .host
                .as_ref()
                .and_then(|h| renderer.text("reachability.probe.host", h));
            let port = p.port.as_ref().and_then(|text| {
                let port = renderer.text("reachability.probe.port", text)?;
                match port.parse::<u16>() {
                    Ok(port) => Some(port),
                    Err(_) => {
                        renderer.issues.push(Issue {
                            path: "reachability.probe.port".into(),
                            message: format!("\"{port}\" is not a port"),
                        });
                        None
                    }
                }
            });
            let url = p
                .url
                .as_ref()
                .and_then(|u| renderer.text("reachability.probe.url", u));
            Probe {
                kind: p.kind,
                host,
                port,
                url,
                timeout_ms: None,
                extra: Default::default(),
            }
        });
        Reachability {
            probe,
            hint: r.hint.clone(),
            extra: Default::default(),
        }
    });

    if !renderer.issues.is_empty() {
        return Err(renderer.issues);
    }
    Ok(Rendered {
        alias: alias.unwrap_or_default(),
        transport,
        values,
        reachability,
        auth: template.auth.clone(),
        start_policy: template.defaults.start_policy.unwrap_or_default(),
        call_timeout_ms: template.defaults.limits.call_timeout_ms,
        start_timeout_ms: template.defaults.limits.start_timeout_ms,
        parameters,
        secrets,
    })
}

/// Whether `token` starts with the scheme `Bearer`, in any case: what the
/// hub adds itself (ADR-0068).
pub fn has_bearer_prefix(token: &str) -> bool {
    let token = token.trim_start();
    token
        .get(..6)
        .is_some_and(|word| word.eq_ignore_ascii_case("bearer"))
        && token[6..].starts_with(char::is_whitespace)
}

/// The first of `alias`, `alias-2`, `alias-3`, … that `taken` does not hold.
pub fn next_free_alias(alias: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(alias) {
        return alias.to_owned();
    }
    (2..)
        .map(|n| format!("{alias}-{n}"))
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| alias.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn template(json: Value) -> Template {
        serde_json::from_value(json).unwrap()
    }

    fn sap() -> Template {
        serde_json::from_str(include_str!(
            "../../../../catalog/entries/sap-abap-adt.json"
        ))
        .unwrap()
    }

    fn values(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn fresh() -> String {
        crate::ids::fresh_ulid().unwrap()
    }

    #[test]
    fn the_sap_template_renders_with_its_secret_as_a_reference() {
        let password = fresh();
        let rendered = render(
            &sap(),
            &values(json!({
                "systemId": "DEV",
                "host": "https://sap-dev.example.com:44300",
                "username": "DEVELOPER",
                "password": password,
            })),
        )
        .unwrap();
        assert_eq!(rendered.alias, "sap-dev");
        assert_eq!(
            rendered.transport,
            RenderedTransport::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "mcp-abap-adt".into()],
                cwd: None
            }
        );
        let env: BTreeMap<_, _> = rendered.values.iter().cloned().collect();
        assert_eq!(
            env["SAP_CLIENT"],
            RenderedValue::Literal("100".into()),
            "the default"
        );
        assert_eq!(
            env["SAP_PASSWORD"],
            RenderedValue::Secret {
                parameter: "password".into()
            }
        );
        assert!(
            !env.contains_key("SAP_LANGUAGE"),
            "an empty optional value is left out"
        );
        let probe = rendered.reachability.unwrap().probe.unwrap();
        assert_eq!(probe.host.as_deref(), Some("sap-dev.example.com"));
        assert_eq!(probe.port, Some(44300));
        assert_eq!(rendered.start_policy, StartPolicy::Lazy);
        assert_eq!(rendered.auth.unwrap().lockout_after_attempts, Some(3));
        // The secret is nowhere but in `secrets`.
        assert!(!format!("{:?}", rendered.parameters).contains(&password));
        assert!(!rendered.parameters.contains_key("password"));
        assert_eq!(rendered.secrets.len(), 1);
        assert_eq!(rendered.parameters["alias"], "sap-dev");
    }

    #[test]
    fn every_problem_is_named_by_its_parameter() {
        let issues = render(
            &sap(),
            &values(
                json!({ "systemId": "dev1", "host": "sap.example.com", "client": "", "extra": 1 }),
            ),
        )
        .unwrap_err();
        let paths: Vec<&str> = issues.iter().map(|i| i.path.as_str()).collect();
        for expected in ["extra", "systemId", "host", "username", "password"] {
            assert!(paths.contains(&expected), "{expected} in {issues:?}");
        }
        // An emptied field with a default takes the default.
        assert!(!paths.contains(&"client"), "{issues:?}");
    }

    #[test]
    fn hostile_values_stay_one_literal_argument() {
        let t = template(json!({
            "schemaVersion": 1, "id": "t", "version": "1.0.0", "name": "T",
            "parameters": [
                { "key": "a", "label": "A", "type": "string", "required": true },
                { "key": "b", "label": "B", "type": "path", "required": true }
            ],
            "transport": { "type": "stdio", "command": "tool", "args": ["--name=${a}", "${b}"], "env": { "V": "${a}" } }
        }));
        for hostile in [
            "\"quoted\" 'single'",
            "with spaces and\nnewline",
            "$(rm -rf /)",
            "`whoami`",
            "%COMSPEC% & del *",
            "; ls | cat > x",
            "${b}",
            "../../etc/passwd",
        ] {
            let rendered = render(&t, &values(json!({ "a": hostile, "b": hostile }))).unwrap();
            let RenderedTransport::Stdio { args, .. } = &rendered.transport else {
                unreachable!()
            };
            assert_eq!(args, &[format!("--name={hostile}"), hostile.to_owned()]);
            assert_eq!(rendered.values[0].1, RenderedValue::Literal(hostile.into()));
        }
    }

    #[test]
    fn a_secret_anywhere_but_a_whole_value_makes_the_template_invalid() {
        for (args, env) in [
            (json!(["--password=${p}"]), json!({})),
            (json!(["${p}"]), json!({})),
            (json!([]), json!({ "V": "Bearer ${p}" })),
            (json!([]), json!({ "V": "${p|trim}" })),
        ] {
            let t = template(json!({
                "schemaVersion": 1, "id": "t", "version": "1.0.0", "name": "T",
                "parameters": [{ "key": "p", "label": "P", "type": "string", "secret": true, "required": true }],
                "transport": { "type": "stdio", "command": "tool", "args": args, "env": env }
            }));
            let issues = t.check();
            assert!(
                issues.iter().any(|i| i.message.contains("whole value")),
                "{args} {env}: {issues:?}"
            );
            assert!(render(&t, &values(json!({ "p": fresh() }))).is_err());
        }
    }

    #[test]
    fn a_bearer_token_is_typed_without_the_scheme() {
        let t = template(json!({
            "schemaVersion": 2, "id": "t", "version": "1.0.0", "name": "T",
            "parameters": [{ "key": "token", "label": "Token", "type": "string", "secret": true, "required": true }],
            "transport": { "type": "http", "url": "http://localhost:2234/mcp",
                "auth": { "kind": "bearer", "token": "token" } }
        }));
        let token = fresh();
        let rendered = render(&t, &values(json!({ "token": token }))).unwrap();
        assert_eq!(
            rendered.transport,
            RenderedTransport::Http {
                url: "http://localhost:2234/mcp".into(),
                bearer: Some("token".into())
            }
        );
        assert!(rendered.values.is_empty(), "no header of its own");
        assert_eq!(rendered.secrets["token"].expose(), token);
        for typed in [format!("Bearer {token}"), format!("  bearer\t{token}")] {
            let issues = render(&t, &values(json!({ "token": typed }))).unwrap_err();
            assert_eq!(issues[0].path, "token");
            assert!(!issues[0].message.contains(&token));
        }
        assert!(render(&t, &values(json!({ "token": format!("Bearer{token}") }))).is_ok());
        assert!(!has_bearer_prefix("Bearerless"));
        assert!(has_bearer_prefix("BEARER x"));
    }

    #[test]
    fn unknown_placeholders_and_transforms_are_refused() {
        let t = template(json!({
            "schemaVersion": 1, "id": "t", "version": "1.0.0", "name": "T",
            "parameters": [{ "key": "a", "label": "A", "type": "string" }],
            "transport": { "type": "http", "url": "https://${nope}/mcp" }
        }));
        assert!(
            t.check()
                .iter()
                .any(|i| i.message.contains("not a parameter"))
        );
        let t = template(json!({
            "schemaVersion": 1, "id": "t", "version": "1.0.0", "name": "T",
            "parameters": [{ "key": "a", "label": "A", "type": "string" }],
            "transport": { "type": "http", "url": "https://${a|host}/mcp" }
        }));
        assert!(
            t.check()
                .iter()
                .any(|i| i.message.contains("url parameter"))
        );
        // An optional value missing inside a text is an error, not "".
        let t = template(json!({
            "schemaVersion": 1, "id": "t", "version": "1.0.0", "name": "T",
            "parameters": [{ "key": "a", "label": "A", "type": "string" }],
            "transport": { "type": "http", "url": "https://example.com/${a}" }
        }));
        let issues = render(&t, &Map::new()).unwrap_err();
        assert_eq!(issues[0].path, "a");
    }

    #[test]
    fn transforms_do_what_they_say() {
        assert_eq!(
            transformed("Mixed Case", Some(Transform::Lower)).unwrap(),
            "mixed case"
        );
        assert_eq!(transformed("abc", Some(Transform::Upper)).unwrap(), "ABC");
        assert_eq!(transformed("  x  ", Some(Transform::Trim)).unwrap(), "x");
        assert_eq!(
            transformed("My Projects / 2026!", Some(Transform::Slug)).unwrap(),
            "my-projects-2026"
        );
        assert_eq!(
            transformed("https://h.example.com/x", Some(Transform::Host)).unwrap(),
            "h.example.com"
        );
        assert_eq!(
            transformed("https://h.example.com/x", Some(Transform::Port)).unwrap(),
            "443"
        );
    }

    #[test]
    fn the_next_free_alias_counts_up() {
        let taken = ["sap-dev", "sap-dev-2"];
        assert_eq!(
            next_free_alias("sap-dev", |a| taken.contains(&a)),
            "sap-dev-3"
        );
        assert_eq!(
            next_free_alias("sap-qas", |a| taken.contains(&a)),
            "sap-qas"
        );
    }
}
