//! The template an entry is (CATALOG.md §3): its parameters, and the
//! transport, probe and defaults they are rendered into. Checked once when it
//! is read, so a template that could put a secret where it does not belong is
//! refused before anyone fills it in (ADR-0047).

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;

use crate::config::{AuthPolicy, Issue, ProbeKind, StartPolicy};

/// The `schemaVersion` of an entry this build understands. Version 2 adds
/// `transport.auth` (ADR-0068).
pub const CATALOG_SCHEMA_VERSION: u32 = 2;

/// The `schemaVersion` an entry with `transport.auth` must declare, so that
/// an app from before it skips the entry instead of installing a server that
/// sends no token (ADR-0068).
pub const AUTH_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Template {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub maintainer: Option<String>,
    #[serde(default)]
    pub docs_slug: Option<String>,
    #[serde(default)]
    pub requires: Requires,
    #[serde(default)]
    pub reachability: Option<TemplateReachability>,
    #[serde(default)]
    pub auth: Option<AuthPolicy>,
    /// The parameters that are an account's user and password (ADR-0061).
    #[serde(default)]
    pub account: Option<TemplateAccount>,
    #[serde(default)]
    pub parameters: Vec<Parameter>,
    pub transport: TemplateTransport,
    #[serde(default)]
    pub defaults: TemplateDefaults,
    #[serde(default)]
    pub instancing: Instancing,
}

/// An entry's account (ADR-0061): the install form offers the accounts of
/// `kind`, and links the values that are exactly `${user}` and `${password}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateAccount {
    pub kind: String,
    pub user: String,
    pub password: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requires {
    #[serde(default)]
    pub runtimes: Vec<Runtime>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Runtime {
    pub name: String,
    #[serde(default)]
    pub min_version: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateReachability {
    #[serde(default)]
    pub probe: Option<TemplateProbe>,
    #[serde(default)]
    pub hint: Option<String>,
}

/// A probe whose host, port and URL may hold placeholders.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateProbe {
    pub kind: ProbeKind,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TemplateTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default)]
        cwd: Option<String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        /// How the server is authorised, when the hub sets it (ADR-0068).
        #[serde(default)]
        auth: Option<TemplateHttpAuth>,
    },
}

/// How a remote server is authorised, as a template says it (ADR-0068):
/// `none`, or `bearer` with the secret parameter that holds the token. The
/// hub sends `Authorization: Bearer <token>` itself, so the person types the
/// token alone.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateHttpAuth {
    pub kind: crate::config::AuthKind,
    /// The key of the parameter that holds the token, for `bearer`.
    #[serde(default)]
    pub token: Option<String>,
}

impl TemplateHttpAuth {
    /// The token parameter's key, when the server sends a bearer token.
    pub fn bearer(&self) -> Option<&str> {
        (self.kind == crate::config::AuthKind::Bearer)
            .then_some(self.token.as_deref())
            .flatten()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateDefaults {
    #[serde(default)]
    pub start_policy: Option<StartPolicy>,
    #[serde(default)]
    pub limits: TemplateLimits,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateLimits {
    #[serde(default)]
    pub call_timeout_ms: Option<u64>,
    #[serde(default)]
    pub start_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instancing {
    #[serde(default = "yes")]
    pub multiple: bool,
    #[serde(default)]
    pub alias_from: Option<String>,
}

impl Default for Instancing {
    fn default() -> Self {
        Self {
            multiple: true,
            alias_from: None,
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Parameter {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: ParamType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ParamType {
    String,
    Number,
    Boolean,
    Url,
    Path,
    Enum,
    Alias,
}

/// The fixed set of transforms (CATALOG.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transform {
    Lower,
    Upper,
    Slug,
    Trim,
    Host,
    Port,
}

impl Transform {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "lower" => Self::Lower,
            "upper" => Self::Upper,
            "slug" => Self::Slug,
            "trim" => Self::Trim,
            "host" => Self::Host,
            "port" => Self::Port,
            _ => return None,
        })
    }
}

/// One piece of a text with placeholders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Param {
        key: String,
        transform: Option<Transform>,
    },
}

/// Split `text` at its `${key}` and `${key|transform}` placeholders. A `$`
/// not followed by `{` is text.
pub fn pieces(text: &str) -> Result<Vec<Piece>, String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        if start > 0 {
            found.push(Piece::Text(rest[..start].to_owned()));
        }
        let after = &rest[start + 2..];
        let end = after
            .find('}')
            .ok_or_else(|| format!("\"{text}\" opens a placeholder it never closes"))?;
        let inner = &after[..end];
        let (key, transform) = match inner.split_once('|') {
            Some((key, name)) => {
                let transform = Transform::parse(name.trim()).ok_or_else(|| {
                    format!("\"{name}\" is not a transform: lower, upper, slug, trim, host or port")
                })?;
                (key.trim(), Some(transform))
            }
            None => (inner.trim(), None),
        };
        if !valid_key(key) {
            return Err(format!("\"${{{inner}}}\" does not name a parameter"));
        }
        found.push(Piece::Param {
            key: key.to_owned(),
            transform,
        });
        rest = &after[end + 1..];
    }
    if !rest.is_empty() {
        found.push(Piece::Text(rest.to_owned()));
    }
    Ok(found)
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && key.len() <= 64
}

/// Where a text sits in the template, for problems and for the secret rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    /// An env variable or header: may be exactly one secret parameter.
    Value,
    /// Anywhere else: never a secret.
    Text,
}

impl Template {
    pub fn parameter(&self, key: &str) -> Option<&Parameter> {
        self.parameters.iter().find(|p| p.key == key)
    }

    /// The parameter the alias comes from, if the template has one.
    pub fn alias_parameter(&self) -> Option<&Parameter> {
        match &self.instancing.alias_from {
            Some(key) => self.parameter(key),
            None => self.parameters.iter().find(|p| p.kind == ParamType::Alias),
        }
    }

    /// Every text with placeholders, with where it is and what it may hold.
    pub(crate) fn texts(&self) -> Vec<(String, Slot, &str)> {
        let mut texts = Vec::new();
        match &self.transport {
            TemplateTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                texts.push(("transport.command".to_owned(), Slot::Text, command.as_str()));
                for (i, arg) in args.iter().enumerate() {
                    texts.push((format!("transport.args[{i}]"), Slot::Text, arg.as_str()));
                }
                for (name, value) in env {
                    texts.push((format!("transport.env.{name}"), Slot::Value, value.as_str()));
                }
                if let Some(cwd) = cwd {
                    texts.push(("transport.cwd".to_owned(), Slot::Text, cwd.as_str()));
                }
            }
            TemplateTransport::Http { url, headers, .. } => {
                texts.push(("transport.url".to_owned(), Slot::Text, url.as_str()));
                for (name, value) in headers {
                    texts.push((
                        format!("transport.headers.{name}"),
                        Slot::Value,
                        value.as_str(),
                    ));
                }
            }
        }
        if let Some(probe) = self.reachability.as_ref().and_then(|r| r.probe.as_ref()) {
            for (field, value) in [
                ("host", &probe.host),
                ("port", &probe.port),
                ("url", &probe.url),
            ] {
                if let Some(value) = value {
                    texts.push((
                        format!("reachability.probe.{field}"),
                        Slot::Text,
                        value.as_str(),
                    ));
                }
            }
        }
        texts
    }

    /// What is wrong with the template itself. A template with any problem is
    /// not offered (ADR-0047).
    pub fn check(&self) -> Vec<Issue> {
        let mut issues = Vec::new();
        let mut issue = |path: String, message: String| issues.push(Issue { path, message });
        if self.schema_version > CATALOG_SCHEMA_VERSION {
            issue(
                "schemaVersion".into(),
                format!("{} is newer than this app understands", self.schema_version),
            );
        }
        let mut keys = BTreeSet::new();
        for (i, p) in self.parameters.iter().enumerate() {
            let path = format!("parameters[{i}]");
            if !valid_key(&p.key) {
                issue(
                    format!("{path}.key"),
                    format!("\"{}\" is not a parameter key", p.key),
                );
            }
            if !keys.insert(p.key.as_str()) {
                issue(
                    format!("{path}.key"),
                    format!("\"{}\" is declared twice", p.key),
                );
            }
            if p.kind == ParamType::Enum && p.options.is_empty() {
                issue(format!("{path}.options"), "an enum needs options".into());
            }
            if let Some(pattern) = &p.pattern
                && let Err(e) = regex::Regex::new(pattern)
            {
                issue(format!("{path}.pattern"), format!("not a pattern: {e}"));
            }
            if p.secret {
                if p.kind == ParamType::Alias {
                    issue(
                        format!("{path}.secret"),
                        "the alias cannot be a secret".into(),
                    );
                }
                if p.default.is_some() {
                    issue(format!("{path}.default"), "a secret has no default".into());
                }
            }
            if p.kind != ParamType::Alias
                && let Some(Value::String(default)) = &p.default
                && default.contains("${")
            {
                issue(
                    format!("{path}.default"),
                    "only the alias's default may use placeholders".into(),
                );
            }
        }
        if let Some(account) = &self.account {
            if !crate::catalog::valid_account_kind(&account.kind) {
                issue(
                    "account.kind".into(),
                    "must be lower-case letters, digits, dots and dashes, at most 40".into(),
                );
            }
            match self.parameter(&account.user) {
                None => issue(
                    "account.user".into(),
                    format!("\"{}\" is not a parameter", account.user),
                ),
                Some(p) if p.secret || p.kind != ParamType::String => issue(
                    "account.user".into(),
                    format!(
                        "\"{}\" must be a string parameter that is not secret",
                        p.key
                    ),
                ),
                Some(_) => {}
            }
            match self.parameter(&account.password) {
                None => issue(
                    "account.password".into(),
                    format!("\"{}\" is not a parameter", account.password),
                ),
                Some(p) if !p.secret => issue(
                    "account.password".into(),
                    format!("\"{}\" must be a secret parameter", p.key),
                ),
                Some(_) => {}
            }
        }
        if let TemplateTransport::Http {
            auth: Some(auth),
            headers,
            ..
        } = &self.transport
        {
            if self.schema_version < AUTH_SCHEMA_VERSION {
                issue(
                    "schemaVersion".into(),
                    format!("transport.auth needs schemaVersion {AUTH_SCHEMA_VERSION}"),
                );
            }
            self.check_auth(auth, headers, &mut issue);
        }
        if let Some(key) = &self.instancing.alias_from
            && self.parameter(key).is_none()
        {
            issue(
                "instancing.aliasFrom".into(),
                format!("\"{key}\" is not a parameter"),
            );
        }

        let mut texts: Vec<(String, Slot, String)> = self
            .texts()
            .into_iter()
            .map(|(path, slot, text)| (path, slot, text.to_owned()))
            .collect();
        if let Some(Value::String(default)) =
            self.alias_parameter().and_then(|p| p.default.as_ref())
        {
            let index = self
                .parameters
                .iter()
                .position(|p| {
                    Some(p.key.as_str()) == self.alias_parameter().map(|a| a.key.as_str())
                })
                .unwrap_or(0);
            texts.push((
                format!("parameters[{index}].default"),
                Slot::Text,
                default.clone(),
            ));
        }
        for (path, slot, text) in &texts {
            let pieces = match pieces(text) {
                Ok(pieces) => pieces,
                Err(e) => {
                    issue(path.clone(), e);
                    continue;
                }
            };
            let alone = pieces.len() == 1;
            for piece in &pieces {
                let Piece::Param { key, transform } = piece else {
                    continue;
                };
                let Some(parameter) = self.parameter(key) else {
                    issue(path.clone(), format!("${{{key}}} is not a parameter"));
                    continue;
                };
                if parameter.secret && !(*slot == Slot::Value && alone && transform.is_none()) {
                    issue(
                        path.clone(),
                        format!(
                            "the secret ${{{key}}} may only be the whole value of an env variable or header, without a transform"
                        ),
                    );
                }
                if matches!(transform, Some(Transform::Host | Transform::Port))
                    && parameter.kind != ParamType::Url
                {
                    issue(
                        path.clone(),
                        format!("${{{key}|host}} and ${{{key}|port}} need a url parameter"),
                    );
                }
            }
        }
        issues
    }

    /// The key of the parameter that holds the bearer token, when the
    /// template sends one (ADR-0068).
    pub fn bearer_parameter(&self) -> Option<&str> {
        match &self.transport {
            TemplateTransport::Http {
                auth: Some(auth), ..
            } => auth.bearer(),
            _ => None,
        }
    }

    fn check_auth(
        &self,
        auth: &TemplateHttpAuth,
        headers: &BTreeMap<String, String>,
        issue: &mut impl FnMut(String, String),
    ) {
        use crate::config::AuthKind;
        match (auth.kind, &auth.token) {
            (AuthKind::None, None) => {}
            (AuthKind::None, Some(_)) => issue(
                "transport.auth.token".into(),
                "a token needs kind bearer".into(),
            ),
            (AuthKind::Oauth, _) => issue(
                "transport.auth.kind".into(),
                "a template cannot sign in with OAuth yet: bearer or none".into(),
            ),
            (AuthKind::Bearer, None) => issue(
                "transport.auth.token".into(),
                "bearer needs the key of the parameter that holds the token".into(),
            ),
            (AuthKind::Bearer, Some(key)) => {
                match self.parameter(key) {
                    None => issue(
                        "transport.auth.token".into(),
                        format!("\"{key}\" is not a parameter"),
                    ),
                    Some(p) if !(p.secret && p.required && p.kind == ParamType::String) => issue(
                        "transport.auth.token".into(),
                        format!("\"{key}\" must be a required secret string parameter"),
                    ),
                    Some(_) => {}
                }
                for (path, _, text) in self.texts() {
                    let uses = pieces(text).is_ok_and(|pieces| {
                        pieces
                            .iter()
                            .any(|p| matches!(p, Piece::Param { key: k, .. } if k == key))
                    });
                    if uses {
                        issue(
                            path,
                            format!(
                                "${{{key}}} is the bearer token and is used by transport.auth alone"
                            ),
                        );
                    }
                }
                if let Some(name) = headers
                    .keys()
                    .find(|n| n.eq_ignore_ascii_case("authorization"))
                {
                    issue(
                        format!("transport.headers.{name}"),
                        "the hub sets Authorization itself for a bearer token".into(),
                    );
                }
            }
        }
    }

    /// Which half of the entry's account the env variable or header `name`
    /// is: its value is exactly `${user}` or `${password}` (ADR-0061).
    pub fn account_field(&self, name: &str) -> Option<crate::accounts::AccountField> {
        let account = self.account.as_ref()?;
        let raw = match &self.transport {
            TemplateTransport::Stdio { env, .. } => env.get(name)?,
            TemplateTransport::Http { headers, .. } => headers.get(name)?,
        };
        match pieces(raw).ok()?.as_slice() {
            [
                Piece::Param {
                    key,
                    transform: None,
                },
            ] if *key == account.user => Some(crate::accounts::AccountField::User),
            [
                Piece::Param {
                    key,
                    transform: None,
                },
            ] if *key == account.password => Some(crate::accounts::AccountField::Password),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_names_a_user_and_a_secret_password() {
        let template: Template = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "id": "x", "version": "1.0.0", "name": "X",
            "account": { "kind": "SAP ID", "user": "password", "password": "user" },
            "parameters": [
                { "key": "user", "label": "User", "type": "string" },
                { "key": "password", "label": "Password", "type": "string", "secret": true }
            ],
            "transport": { "type": "stdio", "command": "x",
                "env": { "U": "${user}", "P": "${password}", "B": "user ${user}" } }
        }))
        .unwrap();
        let paths: Vec<String> = template.check().into_iter().map(|i| i.path).collect();
        assert_eq!(paths, ["account.kind", "account.user", "account.password"]);
        assert_eq!(
            template.account_field("U"),
            Some(crate::accounts::AccountField::Password)
        );
        assert_eq!(
            template.account_field("B"),
            None,
            "only a whole value is linked"
        );
    }

    fn remote(auth: serde_json::Value, extra: serde_json::Value) -> Template {
        let mut t = serde_json::json!({
            "schemaVersion": 2, "id": "x", "version": "1.0.0", "name": "X",
            "parameters": [
                { "key": "token", "label": "Token", "type": "string", "secret": true, "required": true },
                { "key": "loose", "label": "Loose", "type": "string", "secret": true },
                { "key": "plain", "label": "Plain", "type": "string", "required": true }
            ],
            "transport": { "type": "http", "url": "http://localhost:2234/mcp", "auth": auth }
        });
        if let serde_json::Value::Object(extra) = extra {
            for (k, v) in extra {
                t["transport"][k] = v;
            }
        }
        serde_json::from_value(t).unwrap()
    }

    fn paths(t: &Template) -> Vec<String> {
        t.check().into_iter().map(|i| i.path).collect()
    }

    #[test]
    fn a_bearer_token_names_a_required_secret_used_nowhere_else() {
        use serde_json::json;
        let ok = remote(json!({ "kind": "bearer", "token": "token" }), json!(null));
        assert!(ok.check().is_empty(), "{:?}", ok.check());
        assert_eq!(ok.bearer_parameter(), Some("token"));
        assert!(
            remote(json!({ "kind": "none" }), json!(null))
                .check()
                .is_empty()
        );

        for (auth, at) in [
            (json!({ "kind": "bearer" }), "transport.auth.token"),
            (
                json!({ "kind": "bearer", "token": "gone" }),
                "transport.auth.token",
            ),
            (
                json!({ "kind": "bearer", "token": "loose" }),
                "transport.auth.token",
            ),
            (
                json!({ "kind": "bearer", "token": "plain" }),
                "transport.auth.token",
            ),
            (
                json!({ "kind": "bearer", "token": "${token}" }),
                "transport.auth.token",
            ),
            (
                json!({ "kind": "none", "token": "token" }),
                "transport.auth.token",
            ),
            (json!({ "kind": "oauth" }), "transport.auth.kind"),
        ] {
            assert_eq!(paths(&remote(auth.clone(), json!(null))), [at], "{auth}");
        }

        let reused = remote(
            json!({ "kind": "bearer", "token": "token" }),
            json!({ "url": "http://localhost:2234/mcp?t=${token}" }),
        );
        let issues = reused.check();
        assert!(!issues.is_empty() && issues.iter().all(|i| i.path == "transport.url"));
        assert!(issues.iter().any(|i| i.message.contains("bearer token")));
        let header = remote(
            json!({ "kind": "bearer", "token": "token" }),
            json!({ "headers": { "authorization": "${plain}" } }),
        );
        assert_eq!(paths(&header), ["transport.headers.authorization"]);

        let mut old = ok.clone();
        old.schema_version = 1;
        assert_eq!(paths(&old), ["schemaVersion"], "an older app must skip it");
    }

    #[test]
    fn placeholders_split_and_bad_ones_are_named() {
        assert_eq!(
            pieces("sap-${systemId|lower}").unwrap(),
            [
                Piece::Text("sap-".into()),
                Piece::Param {
                    key: "systemId".into(),
                    transform: Some(Transform::Lower)
                }
            ]
        );
        assert_eq!(
            pieces("$HOME and $").unwrap(),
            [Piece::Text("$HOME and $".into())]
        );
        assert!(pieces("${open").unwrap_err().contains("never closes"));
        assert!(
            pieces("${a|shout}")
                .unwrap_err()
                .contains("not a transform")
        );
        assert!(pieces("${a b}").unwrap_err().contains("does not name"));
        assert!(pieces("${$(rm)}").is_err());
    }
}
