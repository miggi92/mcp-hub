//! Rules a config must satisfy beyond its shape. Every issue carries the path of
//! the value it is about, in the same form a parse error uses
//! (`servers[2].transport.command`), so the user can find it in the file.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use super::model::*;
use crate::ids::ServerId;
use crate::naming::validate_alias;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub path: String,
    pub message: String,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

/// Longest name a [`SecretRef`] may end in (DATA-MODEL.md §3.2).
const SECRET_NAME_MAX: usize = 128;

/// All the problems in `config`, in file order. Empty means valid.
pub fn validate(config: &ConfigFile) -> Vec<Issue> {
    let mut v = Validator::default();
    v.config(config);
    v.issues
}

/// Whether `reference` has the shape DATA-MODEL.md §3.2 describes.
pub fn check_secret_ref(reference: &SecretRef) -> Result<(), String> {
    let s = reference.0.as_str();
    let name = if let Some(rest) = s.strip_prefix("account/") {
        let (account, name) = rest
            .split_once('/')
            .ok_or("expected \"account/<accountId>/<name>\"")?;
        crate::ids::AccountId::parse(account)?;
        name
    } else if let Some(rest) = s.strip_prefix("catalog/") {
        let (source, name) = rest
            .split_once('/')
            .ok_or("expected \"catalog/<sourceId>/<name>\"")?;
        if source.is_empty() {
            return Err("the source id in \"catalog/<sourceId>/<name>\" is empty".into());
        }
        name
    } else {
        let (server, name) = s
            .split_once('/')
            .ok_or("expected \"<serverId>/<name>\" or \"catalog/<sourceId>/<name>\"")?;
        ServerId::parse(server).map_err(|e| e.to_string())?;
        name
    };
    if name.is_empty() || name.len() > SECRET_NAME_MAX {
        return Err(format!(
            "the name after the last '/' must be 1 to {SECRET_NAME_MAX} characters"
        ));
    }
    if let Some(bad) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
    {
        return Err(format!(
            "the name can only contain A-Z, a-z, 0-9, '_', '.' and '-'; found {bad:?}"
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Validator {
    issues: Vec<Issue>,
    /// The accounts the file holds, for the values that name one.
    accounts: HashSet<crate::ids::AccountId>,
}

impl Validator {
    fn issue(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.issues.push(Issue {
            path: path.into(),
            message: message.into(),
        });
    }

    fn positive(&mut self, path: impl Into<String>, value: u64) {
        if value == 0 {
            self.issue(path, "must be greater than 0");
        }
    }

    fn config(&mut self, c: &ConfigFile) {
        if c.schema_version != SCHEMA_VERSION {
            self.issue(
                "schemaVersion",
                format!("this version of mcp-hub reads version {SCHEMA_VERSION}"),
            );
        }
        self.settings(&c.settings);

        let mut source_ids = HashSet::new();
        for (i, source) in c.catalog_sources.iter().enumerate() {
            let at = format!("catalogSources[{i}]");
            if !crate::catalog::sources::valid_source_id(&source.id) {
                self.issue(
                    format!("{at}.id"),
                    "must be lower-case letters, digits and dashes, at most 40",
                );
            } else if source.id == crate::catalog::LOCAL {
                self.issue(
                    format!("{at}.id"),
                    "\"local\" is kept for the local templates",
                );
            } else if !source_ids.insert(source.id.as_str()) {
                self.issue(
                    format!("{at}.id"),
                    format!("{:?} is used by another catalog source", source.id),
                );
            }
            match url::Url::parse(&source.url) {
                Ok(url) => {
                    if let Err(e) = crate::catalog::sources::allowed_url(&url) {
                        self.issue(format!("{at}.url"), e);
                    }
                }
                Err(e) => self.issue(format!("{at}.url"), format!("is not a URL: {e}")),
            }
        }

        let mut names = HashSet::new();
        for (i, account) in c.accounts.iter().enumerate() {
            let at = format!("accounts[{i}]");
            if !self.accounts.insert(account.id.clone()) {
                self.issue(
                    format!("{at}.id"),
                    format!("{} is used by another account", account.id),
                );
            }
            let name = account.name.trim();
            if name.is_empty() {
                self.issue(format!("{at}.name"), "cannot be empty");
            } else if !names.insert(name.to_lowercase()) {
                self.issue(
                    format!("{at}.name"),
                    format!("{name:?} is used by another account"),
                );
            }
            if account.user.trim().is_empty() {
                self.issue(format!("{at}.user"), "cannot be empty");
            } else if account.user.contains('\0') {
                self.issue(format!("{at}.user"), "cannot contain a NUL character");
            }
            if let Some(kind) = &account.kind
                && !crate::catalog::valid_account_kind(kind)
            {
                self.issue(
                    format!("{at}.kind"),
                    "must be lower-case letters, digits, dots and dashes, at most 40",
                );
            }
        }

        let mut ids = HashSet::new();
        let mut aliases = HashSet::new();
        for (i, server) in c.servers.iter().enumerate() {
            let at = format!("servers[{i}]");
            if !ids.insert(&server.id) {
                self.issue(
                    format!("{at}.id"),
                    format!("{} is used by another server", server.id),
                );
            }
            match validate_alias(&server.alias) {
                Err(e) => self.issue(format!("{at}.alias"), e.to_string()),
                Ok(()) if !aliases.insert(server.alias.as_str()) => self.issue(
                    format!("{at}.alias"),
                    format!("{:?} is used by another server", server.alias),
                ),
                Ok(()) => {}
            }
            self.server(&at, server);
        }
    }

    fn settings(&mut self, s: &Settings) {
        self.positive(
            "settings.endpoint.httpPort",
            u64::from(s.endpoint.http_port),
        );
        self.positive(
            "settings.catalogRefreshIntervalHours",
            u64::from(s.catalog_refresh_interval_hours),
        );
        self.positive("settings.defaultCallTimeoutMs", s.default_call_timeout_ms);
        let cl = &s.call_log;
        self.positive(
            "settings.callLog.maxEntriesPerServer",
            u64::from(cl.max_entries_per_server),
        );
        self.positive(
            "settings.callLog.maxBytesPerServer",
            cl.max_bytes_per_server,
        );
        self.positive("settings.callLog.maxPayloadBytes", cl.max_payload_bytes);
        if cl.max_bytes_total < cl.max_bytes_per_server {
            self.issue(
                "settings.callLog.maxBytesTotal",
                "must be at least settings.callLog.maxBytesPerServer",
            );
        }
        self.positive(
            "settings.reachability.probeTimeoutMs",
            s.reachability.probe_timeout_ms,
        );
        self.positive(
            "settings.reachability.reprobeIntervalSeconds",
            u64::from(s.reachability.reprobe_interval_seconds),
        );
    }

    fn server(&mut self, at: &str, s: &ServerConfig) {
        for (i, tag) in s.tags.iter().enumerate() {
            if tag.trim().is_empty() {
                self.issue(format!("{at}.tags[{i}]"), "cannot be empty");
            }
        }
        let at_t = format!("{at}.transport");
        match &s.transport {
            Transport::Stdio(t) => self.stdio(&at_t, t),
            Transport::Http(t) | Transport::Sse(t) => self.http(&at_t, t),
        }

        self.positive(
            format!("{at}.health.pingIntervalSeconds"),
            u64::from(s.health.ping_interval_seconds),
        );
        self.positive(
            format!("{at}.health.failureThreshold"),
            u64::from(s.health.failure_threshold),
        );

        let r = &s.restart;
        self.positive(
            format!("{at}.restart.initialBackoffMs"),
            r.initial_backoff_ms,
        );
        if r.max_backoff_ms < r.initial_backoff_ms {
            self.issue(
                format!("{at}.restart.maxBackoffMs"),
                "must be at least restart.initialBackoffMs",
            );
        }
        self.positive(
            format!("{at}.restart.maxConsecutiveFailures"),
            u64::from(r.max_consecutive_failures),
        );

        if let Some(probe) = s.reachability.as_ref().and_then(|r| r.probe.as_ref()) {
            let at_p = format!("{at}.reachability.probe");
            let needs_host = matches!(probe.kind, ProbeKind::Tcp | ProbeKind::Tls);
            if needs_host && probe.host.as_deref().is_none_or(|h| h.trim().is_empty()) {
                self.issue(format!("{at_p}.host"), "is needed for a tcp or tls probe");
            }
            if needs_host && probe.port.is_none_or(|p| p == 0) {
                self.issue(format!("{at_p}.port"), "is needed for a tcp or tls probe");
            }
            if probe.kind == ProbeKind::Http {
                match &probe.url {
                    Some(url) => self.web_url(format!("{at_p}.url"), url),
                    None => self.issue(format!("{at_p}.url"), "is needed for an http probe"),
                }
            }
            if let Some(ms) = probe.timeout_ms {
                self.positive(format!("{at_p}.timeoutMs"), ms);
            }
        }

        if let Some(auth) = &s.auth {
            for (i, pattern) in auth.failure_patterns.iter().enumerate() {
                if let Err(e) = regex::Regex::new(pattern) {
                    self.issue(
                        format!("{at}.auth.failurePatterns[{i}]"),
                        format!("is not a valid regular expression: {e}"),
                    );
                }
            }
        }

        if let Some(ms) = s.limits.call_timeout_ms {
            self.positive(format!("{at}.limits.callTimeoutMs"), ms);
        }
        self.positive(
            format!("{at}.limits.startTimeoutMs"),
            s.limits.start_timeout_ms,
        );
        self.positive(
            format!("{at}.limits.maxResponseBytes"),
            s.limits.max_response_bytes,
        );

        if let Some(filter) = &s.capability_filter {
            for (kind, f) in [
                ("tools", &filter.tools),
                ("resources", &filter.resources),
                ("prompts", &filter.prompts),
            ] {
                let Some(f) = f else { continue };
                for (list, patterns) in [("allow", &f.allow), ("deny", &f.deny)] {
                    for (i, p) in patterns.iter().enumerate() {
                        if p.is_empty() {
                            self.issue(
                                format!("{at}.capabilityFilter.{kind}.{list}[{i}]"),
                                "a pattern cannot be empty",
                            );
                        }
                    }
                }
            }
        }
    }

    fn stdio(&mut self, at: &str, t: &StdioTransport) {
        if t.command.trim().is_empty() {
            self.issue(format!("{at}.command"), "cannot be empty");
        } else if t.command.contains('\0') {
            self.issue(format!("{at}.command"), "cannot contain a NUL character");
        }
        for (i, arg) in t.args.iter().enumerate() {
            if arg.contains('\0') {
                self.issue(format!("{at}.args[{i}]"), "cannot contain a NUL character");
            }
        }
        for (name, value) in &t.env {
            let at_e = format!("{at}.env.{name}");
            if name.is_empty() || name.contains(['=', '\0']) {
                self.issue(
                    &at_e,
                    "an environment variable name cannot be empty or contain '=' or NUL",
                );
            }
            self.value(&at_e, value);
        }
    }

    fn http(&mut self, at: &str, t: &HttpTransport) {
        self.web_url(format!("{at}.url"), &t.url);
        // The headers may be credentials: plain http only where they never
        // leave the machine (ADR-0035).
        if let Ok(url) = url::Url::parse(&t.url)
            && url.scheme() == "http"
            && !is_loopback(&url)
        {
            self.issue(
                format!("{at}.url"),
                "must be https, unless the server runs on this machine (localhost, 127.0.0.1, ::1)",
            );
        }
        self.headers(&format!("{at}.headers"), &t.headers);
        let at_a = format!("{at}.auth");
        match (t.auth.kind, &t.auth.token_ref) {
            (AuthKind::Bearer | AuthKind::Oauth, None) => {
                self.issue(format!("{at_a}.tokenRef"), "is needed for bearer and oauth")
            }
            (_, Some(r)) => {
                if let Err(e) = check_secret_ref(r) {
                    self.issue(format!("{at_a}.tokenRef"), e);
                }
            }
            (AuthKind::None, None) => {}
        }
        if let Some(server) = &t.auth.authorization_server {
            self.web_url(format!("{at_a}.authorizationServer"), server);
        }
        // The sign-in is kept under its own reference; a header must not
        // share it (ADR-0055).
        if t.auth.kind == AuthKind::Oauth
            && let Some(token) = &t.auth.token_ref
            && t.headers
                .values()
                .any(|v| matches!(v, ConfigValue::Secret(s) if s.reference == *token))
        {
            self.issue(
                format!("{at_a}.tokenRef"),
                "is also used by a header; the sign-in needs a reference of its own",
            );
        }
        if let Some(client_id) = &t.auth.client_id {
            if t.auth.kind != AuthKind::Oauth {
                self.issue(format!("{at_a}.clientId"), "is only used with oauth");
            } else if client_id.is_empty()
                || client_id.chars().count() > 256
                || client_id
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control())
            {
                self.issue(
                    format!("{at_a}.clientId"),
                    "must be 1 to 256 characters, without spaces",
                );
            }
        }
        for scope in &t.auth.scopes {
            if scope.is_empty() || scope.chars().any(|c| c.is_whitespace() || c.is_control()) {
                self.issue(
                    format!("{at_a}.scopes"),
                    "a scope is one word, without spaces",
                );
                break;
            }
        }
    }

    fn headers(&mut self, at: &str, headers: &BTreeMap<String, ConfigValue>) {
        for (name, value) in headers {
            let at_h = format!("{at}.{name}");
            // RFC 9110 token characters.
            let token = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
            if !token {
                self.issue(&at_h, "is not a valid HTTP header name");
            } else if crate::remote::is_reserved_header(name) {
                self.issue(
                    &at_h,
                    "is set by the MCP transport itself and cannot be configured",
                );
            }
            if let ConfigValue::Literal(l) = value
                && l.value.contains(['\r', '\n', '\0'])
            {
                self.issue(&at_h, "a header value cannot contain a line break or NUL");
            }
            self.value(&at_h, value);
        }
    }

    fn value(&mut self, at: &str, value: &ConfigValue) {
        match value {
            ConfigValue::Literal(l) if l.value.contains('\0') => {
                self.issue(format!("{at}.value"), "cannot contain a NUL character")
            }
            ConfigValue::Literal(l) => {
                if let Some(account) = &l.account
                    && !self.accounts.contains(account)
                {
                    self.issue(
                        format!("{at}.account"),
                        format!("names no account: {account}"),
                    );
                }
            }
            ConfigValue::Secret(s) => {
                if let Err(e) = check_secret_ref(&s.reference) {
                    self.issue(format!("{at}.ref"), e);
                } else if let Some(account) = s.reference.account()
                    && !self.accounts.contains(&account)
                {
                    self.issue(format!("{at}.ref"), format!("names no account: {account}"));
                }
            }
        }
    }

    fn web_url(&mut self, at: String, value: &str) {
        match url::Url::parse(value) {
            Ok(u) if matches!(u.scheme(), "http" | "https") && u.host().is_some() => {}
            Ok(_) => self.issue(at, "must be an http or https URL with a host"),
            Err(e) => self.issue(at, format!("is not a URL: {e}")),
        }
    }
}

/// Whether a URL names this machine, so plain http never leaves it: a
/// loopback address, or `localhost`, which every system resolves itself.
/// `*.localhost` is not: Windows asks DNS for it, and a resolver could send
/// it anywhere (ADR-0057).
pub fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

#[cfg(test)]
// Each test starts from the default config and breaks one thing on purpose.
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;

    #[test]
    fn only_localhost_and_loopback_addresses_are_this_machine() {
        for url in [
            "http://localhost:8080/mcp",
            "http://LocalHost/mcp",
            "http://127.0.0.1/mcp",
            "http://127.8.9.1/mcp",
            "http://[::1]:9/mcp",
        ] {
            assert!(is_loopback(&url::Url::parse(url).unwrap()), "{url}");
        }
        for url in [
            "http://app.localhost/mcp",
            "http://localhost.example.com/mcp",
            "http://10.0.0.1/mcp",
        ] {
            assert!(!is_loopback(&url::Url::parse(url).unwrap()), "{url}");
        }
    }
    use chrono::Utc;

    fn stdio(command: &str) -> Transport {
        Transport::Stdio(StdioTransport {
            command: command.into(),
            args: vec![],
            cwd: None,
            env: BTreeMap::new(),
            extra: Extra::new(),
        })
    }

    fn server(alias: &str) -> ServerConfig {
        ServerConfig::new(alias, stdio("node"), Utc::now()).unwrap()
    }

    fn paths(c: &ConfigFile) -> Vec<String> {
        validate(c).into_iter().map(|i| i.path).collect()
    }

    #[test]
    fn the_default_config_is_valid() {
        assert_eq!(validate(&ConfigFile::default()), vec![]);
    }

    #[test]
    fn aliases_must_be_valid_and_unique() {
        let mut c = ConfigFile::default();
        c.servers = vec![server("dev"), server("dev"), server("hub"), server("Dev")];
        assert_eq!(
            paths(&c),
            ["servers[1].alias", "servers[2].alias", "servers[3].alias"]
        );
    }

    #[test]
    fn ids_must_be_unique() {
        let mut c = ConfigFile::default();
        let a = server("a");
        let mut b = server("b");
        b.id = a.id.clone();
        c.servers = vec![a, b];
        assert_eq!(paths(&c), ["servers[1].id"]);
    }

    #[test]
    fn stdio_commands_and_env_are_checked() {
        let mut c = ConfigFile::default();
        let mut s = server("a");
        let Transport::Stdio(t) = &mut s.transport else {
            unreachable!()
        };
        t.command = " ".into();
        t.args = vec!["ok".into(), "bad\0".into()];
        t.env.insert("A=B".into(), ConfigValue::literal("x"));
        t.env.insert(
            "TOKEN".into(),
            ConfigValue::secret(SecretRef("not-a-ref".into())),
        );
        c.servers = vec![s];
        assert_eq!(
            paths(&c),
            [
                "servers[0].transport.command",
                "servers[0].transport.args[1]",
                "servers[0].transport.env.A=B",
                "servers[0].transport.env.TOKEN.ref",
            ]
        );
    }

    #[test]
    fn http_transport_needs_a_web_url_and_a_token_for_bearer() {
        let mut c = ConfigFile::default();
        let mut s = server("a");
        s.transport = Transport::Http(HttpTransport {
            url: "file:///etc/passwd".into(),
            headers: BTreeMap::from([
                ("X Bad".into(), ConfigValue::literal("v")),
                (
                    "X-Inject".into(),
                    ConfigValue::literal("a\r\nSet-Cookie: x"),
                ),
            ]),
            auth: HttpAuth {
                kind: AuthKind::Bearer,
                ..HttpAuth::default()
            },
            extra: Extra::new(),
        });
        c.servers = vec![s];
        assert_eq!(
            paths(&c),
            [
                "servers[0].transport.url",
                "servers[0].transport.headers.X Bad",
                "servers[0].transport.headers.X-Inject",
                "servers[0].transport.auth.tokenRef",
            ]
        );
    }

    #[test]
    fn plain_http_stays_on_this_machine_and_transport_headers_are_not_configurable() {
        let remote = |url: &str| {
            let mut c = ConfigFile::default();
            let mut s = server("a");
            s.transport = Transport::Http(HttpTransport {
                url: url.into(),
                headers: BTreeMap::from([
                    ("Mcp-Session-Id".into(), ConfigValue::literal("x")),
                    ("Authorization".into(), ConfigValue::literal("Bearer x")),
                ]),
                auth: HttpAuth::default(),
                extra: Extra::new(),
            });
            c.servers = vec![s];
            paths(&c)
        };
        let headers = "servers[0].transport.headers.Mcp-Session-Id";
        assert_eq!(
            remote("http://mcp.example.com/mcp"),
            ["servers[0].transport.url", headers]
        );
        for local in [
            "http://localhost:8080/mcp",
            "http://127.0.0.1/mcp",
            "http://[::1]:9/mcp",
            "https://mcp.example.com/mcp",
        ] {
            assert_eq!(remote(local), [headers], "{local}");
        }
    }

    #[test]
    fn numbers_that_must_be_positive_are() {
        let mut c = ConfigFile::default();
        c.settings.endpoint.http_port = 0;
        let mut s = server("a");
        s.restart.initial_backoff_ms = 5000;
        s.restart.max_backoff_ms = 1000;
        s.limits.call_timeout_ms = Some(0);
        s.reachability = Some(Reachability {
            probe: Some(Probe {
                kind: ProbeKind::Tcp,
                host: Some("sap.example.com".into()),
                port: None,
                url: None,
                timeout_ms: None,
                extra: Extra::new(),
            }),
            ..Reachability::default()
        });
        c.servers = vec![s];
        assert_eq!(
            paths(&c),
            [
                "settings.endpoint.httpPort",
                "servers[0].restart.maxBackoffMs",
                "servers[0].reachability.probe.port",
                "servers[0].limits.callTimeoutMs",
            ]
        );
    }

    #[test]
    fn http_probes_need_a_url_and_login_patterns_must_compile() {
        let mut c = ConfigFile::default();
        let mut s = server("a");
        s.reachability = Some(Reachability {
            probe: Some(Probe {
                kind: ProbeKind::Http,
                host: None,
                port: None,
                url: None,
                timeout_ms: None,
                extra: Extra::new(),
            }),
            ..Reachability::default()
        });
        s.auth = Some(AuthPolicy {
            failure_patterns: vec!["(?i)logon not possible".into(), "(unclosed".into()],
            ..AuthPolicy::default()
        });
        c.servers = vec![s];
        assert_eq!(
            paths(&c),
            [
                "servers[0].reachability.probe.url",
                "servers[0].auth.failurePatterns[1]",
            ]
        );
    }

    #[test]
    fn a_value_names_an_account_the_file_holds() {
        let mut c = ConfigFile::default();
        let account = Account {
            id: crate::ids::AccountId::generate().unwrap(),
            name: "SAP".into(),
            kind: Some("sap-id".into()),
            user: "S0012345678".into(),
            revision: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            extra: Extra::new(),
        };
        let gone = crate::ids::AccountId::generate().unwrap();
        let mut s = server("sap-notes");
        let Transport::Stdio(t) = &mut s.transport else {
            unreachable!()
        };
        let linked = |id: &crate::ids::AccountId| {
            ConfigValue::Literal(LiteralValue {
                value: "S0012345678".into(),
                account: Some(id.clone()),
                extra: Extra::new(),
            })
        };
        t.env.insert("SAP_USERNAME".into(), linked(&account.id));
        t.env.insert(
            "SAP_PASSWORD".into(),
            ConfigValue::secret(account.password_ref()),
        );
        t.env.insert("OTHER_USER".into(), linked(&gone));
        t.env.insert(
            "OTHER_PASSWORD".into(),
            ConfigValue::secret(Account::password_ref_of(&gone)),
        );
        c.accounts = vec![
            account.clone(),
            Account {
                name: "sap".into(),
                ..account
            },
        ];
        c.servers = vec![s];
        assert_eq!(
            paths(&c),
            [
                "accounts[1].id",
                "accounts[1].name",
                "servers[0].transport.env.OTHER_PASSWORD.ref",
                "servers[0].transport.env.OTHER_USER.account",
            ]
        );
    }

    #[test]
    fn secret_refs_have_one_shape() {
        let id = ServerId::generate().unwrap();
        let ok = |s: &str| check_secret_ref(&SecretRef(s.into())).is_ok();
        assert!(ok(&format!("{id}/EXAMPLE_TOKEN")));
        assert!(ok(&format!("{id}/oauth")));
        assert!(ok("catalog/official/api-key"));
        let account = crate::ids::AccountId::generate().unwrap();
        assert!(ok(&format!("account/{account}/password")));
        assert!(!ok("account/acc_nope/password"));
        assert!(!ok(&format!("account/{id}/password")));
        assert!(!ok("EXAMPLE_TOKEN"));
        assert!(!ok("srv_nope/TOKEN"));
        assert!(!ok(&format!("{id}/")));
        assert!(!ok(&format!("{id}/../other")));
        assert!(!ok("catalog//name"));
        assert!(!ok(&format!("{id}/{}", "x".repeat(129))));
    }
}
