//! Redaction at capture (ADR-0039, SECURITY.md §2).
//!
//! Before a server's text reaches the stderr buffer, the logs or the call log,
//! every value it must not show is replaced with [`MARKER`]: each secret
//! resolved for the server's run, and each literal `env` or header value in its
//! entry that looks like a credential. Redacting when the text is shown would
//! be too late: the value would already sit in a buffer an export can reach.

use std::borrow::Cow;
use std::fmt;

use zeroize::Zeroizing;

use crate::config::{ConfigValue, ServerConfig, Transport};

/// What a masked value reads as.
pub const MARKER: &str = "[redacted]";

/// Values shorter than this many characters are not masked: replacing them
/// would mangle ordinary output.
pub const MIN_CHARS: usize = 4;

/// An `env` name containing one of these, in any case, holds a credential.
const CREDENTIAL_WORDS: [&str; 7] = [
    "PASSWORD",
    "PASSWD",
    "TOKEN",
    "SECRET",
    "KEY",
    "CREDENTIAL",
    "AUTH",
];

/// Headers that carry a credential whatever their name says. Any header
/// whose name holds one of the credential words does too, as an `env` name
/// would: `X-Auth-Token`, `Api-Key`, `PRIVATE-TOKEN` (ADR-0057).
const CREDENTIAL_HEADERS: [&str; 2] = ["cookie", "proxy-authorization"];

/// Whether an `env` name marks its value as a credential.
pub fn is_credential_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    CREDENTIAL_WORDS.iter().any(|word| upper.contains(word))
}

/// Whether a header carries a credential.
pub fn is_credential_header(name: &str) -> bool {
    is_credential_env(name)
        || CREDENTIAL_HEADERS
            .iter()
            .any(|header| name.eq_ignore_ascii_case(header))
}

/// The literal values in a server's entry that look like credentials, each
/// with where it is (`env SAP_PASSWORD`, `header Authorization`). Values of
/// any length: the loader warns about all of them.
pub fn credential_literals(config: &ServerConfig) -> Vec<(String, &str)> {
    fn literal(value: &ConfigValue) -> Option<&str> {
        match value {
            ConfigValue::Literal(literal) => Some(literal.value.as_str()),
            ConfigValue::Secret(_) => None,
        }
    }
    match &config.transport {
        Transport::Stdio(stdio) => stdio
            .env
            .iter()
            .filter(|(name, _)| is_credential_env(name))
            .filter_map(|(name, value)| Some((format!("env {name}"), literal(value)?)))
            .collect(),
        Transport::Http(http) | Transport::Sse(http) => http
            .headers
            .iter()
            .filter(|(name, _)| is_credential_header(name))
            .filter_map(|(name, value)| Some((format!("header {name}"), literal(value)?)))
            .collect(),
    }
}

/// Warn about each literal credential in a server's entry, naming where it is,
/// never what it is (ADR-0039).
pub fn warn_about_literals(config: &ServerConfig) {
    for (place, _) in credential_literals(config) {
        tracing::warn!(
            alias = %config.alias,
            place = %place,
            "a value that looks like a credential is written in config.json; move it into the \
             secret store with mcp-hub-secrets, so the file never holds it"
        );
    }
}

/// The values one server's run must never show. Holds them, zeroized on drop,
/// for as long as the run can produce text.
pub struct Redactor {
    /// Longest first, so a value that contains another is masked whole.
    values: Vec<Zeroizing<String>>,
    /// Which bytes a value can start with, to skip the rest cheaply.
    starts: [bool; 256],
}

impl Default for Redactor {
    fn default() -> Self {
        Self {
            values: Vec::new(),
            starts: [false; 256],
        }
    }
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Redactor")
            .field("values", &self.values.len())
            .finish()
    }
}

impl Redactor {
    /// Mask each of `values` that has at least [`MIN_CHARS`] characters, as
    /// written and as it appears inside a JSON string.
    pub fn new<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut kept: Vec<Zeroizing<String>> = Vec::new();
        for value in values {
            let value = value.as_ref();
            if value.chars().count() < MIN_CHARS {
                continue;
            }
            kept.push(Zeroizing::new(value.to_owned()));
            // A payload is kept as JSON text, where quotes, backslashes and
            // control characters are escaped.
            if let Ok(quoted) = serde_json::to_string(value).map(Zeroizing::new) {
                let inner = &quoted[1..quoted.len() - 1];
                if inner != value {
                    kept.push(Zeroizing::new(inner.to_owned()));
                }
            }
        }
        kept.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        kept.dedup();
        let mut starts = [false; 256];
        for value in &kept {
            starts[usize::from(value.as_bytes()[0])] = true;
        }
        Self {
            values: kept,
            starts,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The longest value in bytes, so a reader that cuts text knows how much
    /// more to look at to catch a value across the cut.
    pub fn longest(&self) -> usize {
        self.values.first().map_or(0, |value| value.len())
    }

    /// `text` with every value masked, and how many were.
    pub fn redact<'a>(&self, text: &'a str) -> (Cow<'a, str>, u32) {
        if self.values.is_empty() {
            return (Cow::Borrowed(text), 0);
        }
        let bytes = text.as_bytes();
        let mut out: Option<String> = None;
        let mut copied = 0;
        let mut count: u32 = 0;
        let mut at = 0;
        while at < bytes.len() {
            // A value is valid UTF-8, so it can only match where a character
            // starts: every slice below falls on a character boundary.
            let found = self.starts[usize::from(bytes[at])]
                .then(|| {
                    self.values
                        .iter()
                        .find(|value| bytes[at..].starts_with(value.as_bytes()))
                })
                .flatten();
            match found {
                Some(value) => {
                    let out = out.get_or_insert_with(|| String::with_capacity(text.len()));
                    out.push_str(&text[copied..at]);
                    out.push_str(MARKER);
                    at += value.len();
                    copied = at;
                    count = count.saturating_add(1);
                }
                None => at += 1,
            }
        }
        match out {
            None => (Cow::Borrowed(text), 0),
            Some(mut out) => {
                out.push_str(&text[copied..]);
                (Cow::Owned(out), count)
            }
        }
    }

    /// `text` with every value masked.
    pub fn apply(&self, text: &str) -> String {
        self.redact(text).0.into_owned()
    }
}

/// Everything one run of a server must not show: the secrets resolved for it
/// and its literal credentials. A literal `Authorization` value is masked
/// whole and without its scheme, since a server may echo only the token.
pub fn for_run<'a>(config: &ServerConfig, secrets: impl IntoIterator<Item = &'a str>) -> Redactor {
    let mut values: Vec<Zeroizing<String>> = secrets
        .into_iter()
        .map(|s| Zeroizing::new(s.to_owned()))
        .collect();
    for (place, value) in credential_literals(config) {
        values.push(Zeroizing::new(value.to_owned()));
        if place.eq_ignore_ascii_case("header authorization")
            && let Some((_, credential)) = value.split_once(' ')
        {
            values.push(Zeroizing::new(credential.trim().to_owned()));
        }
    }
    Redactor::new(values.iter().map(|v| v.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values_are_masked_and_counted() {
        let r = Redactor::new(["hunter2-long", "s3cr3t"]);
        let (text, n) = r.redact("user hunter2-long logged in with s3cr3t, s3cr3t");
        assert_eq!(
            text,
            "user [redacted] logged in with [redacted], [redacted]"
        );
        assert_eq!(n, 3);
    }

    #[test]
    fn text_without_values_is_borrowed() {
        let r = Redactor::new(["abcdef"]);
        assert!(matches!(r.redact("nothing here"), (Cow::Borrowed(_), 0)));
        assert!(matches!(
            Redactor::default().redact("abcdef"),
            (Cow::Borrowed(_), 0)
        ));
    }

    #[test]
    fn short_values_are_left_alone() {
        let r = Redactor::new(["abc", "äöü"]);
        assert!(r.is_empty());
        assert_eq!(r.redact("abc äöü").1, 0);
    }

    #[test]
    fn a_longer_value_wins_over_one_it_contains() {
        let r = Redactor::new(["pass", "password-1"]);
        assert_eq!(r.apply("password-1 pass"), "[redacted] [redacted]");
    }

    #[test]
    fn a_value_inside_a_json_string_is_masked_in_its_escaped_form() {
        let secret = "pa\"ss\\word";
        let r = Redactor::new([secret]);
        let json = serde_json::to_string(&serde_json::json!({ "p": secret })).unwrap();
        let (masked, n) = r.redact(&json);
        assert_eq!(n, 1);
        assert_eq!(masked, r#"{"p":"[redacted]"}"#);
        let parsed: serde_json::Value = serde_json::from_str(&masked).unwrap();
        assert_eq!(parsed["p"], MARKER);
    }

    #[test]
    fn multibyte_text_around_a_value_survives() {
        let r = Redactor::new(["geheim"]);
        assert_eq!(r.apply("Größe geheim Übel"), "Größe [redacted] Übel");
    }

    #[test]
    fn the_debug_form_counts_values_and_shows_none() {
        let r = Redactor::new(["canary-value"]);
        assert_eq!(format!("{r:?}"), "Redactor { values: 1 }");
    }

    fn stdio(env: &[(&str, ConfigValue)]) -> ServerConfig {
        use crate::config::StdioTransport;
        let transport = Transport::Stdio(StdioTransport {
            command: "server".into(),
            args: vec![],
            cwd: None,
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
            extra: Default::default(),
        });
        ServerConfig::new("s", transport, chrono::Utc::now()).unwrap()
    }

    fn http(headers: &[(&str, &str)]) -> ServerConfig {
        use crate::config::HttpTransport;
        let transport = Transport::Http(HttpTransport {
            url: "https://example.com/mcp".into(),
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), ConfigValue::literal(*v)))
                .collect(),
            auth: Default::default(),
            extra: Default::default(),
        });
        ServerConfig::new("r", transport, chrono::Utc::now()).unwrap()
    }

    #[test]
    fn literal_credentials_are_found_and_references_are_not() {
        use crate::config::SecretRef;
        let config = stdio(&[
            ("SAP_PASSWORD", ConfigValue::literal("Tr0ub4dor&3")),
            ("SAP_USER", ConfigValue::literal("S0001234567")),
            (
                "API_TOKEN",
                ConfigValue::secret(SecretRef("x/API_TOKEN".into())),
            ),
            ("SHORT_KEY", ConfigValue::literal("ab")),
        ]);
        let found = credential_literals(&config);
        assert_eq!(
            found,
            vec![
                ("env SAP_PASSWORD".to_owned(), "Tr0ub4dor&3"),
                ("env SHORT_KEY".to_owned(), "ab"),
            ]
        );
        // The short one is warned about but not masked.
        let r = for_run(&config, ["from-the-store"]);
        assert_eq!(
            r.apply("Tr0ub4dor&3 ab from-the-store S0001234567"),
            "[redacted] ab [redacted] S0001234567"
        );
    }

    #[test]
    fn a_literal_authorization_header_is_masked_with_and_without_its_scheme() {
        let config = http(&[
            ("Authorization", "Basic dXNlcjpwYXNz"),
            ("Accept", "application/json"),
        ]);
        let r = for_run(&config, []);
        assert_eq!(
            r.apply("sent Basic dXNlcjpwYXNz; got dXNlcjpwYXNz back as application/json"),
            "sent [redacted]; got [redacted] back as application/json"
        );
    }

    #[test]
    fn credential_names_are_recognised() {
        for name in [
            "SAP_PASSWORD",
            "db_passwd",
            "GITHUB_TOKEN",
            "client_secret",
            "API_KEY",
            "Credentials",
            "BASIC_AUTH",
        ] {
            assert!(is_credential_env(name), "{name}");
        }
        for name in ["PATH", "SAP_USER", "LOG_LEVEL"] {
            assert!(!is_credential_env(name), "{name}");
        }
        for name in [
            "Authorization",
            "cookie",
            "X-API-KEY",
            "X-Auth-Token",
            "Api-Key",
            "PRIVATE-TOKEN",
            "x-goog-api-key",
            "Proxy-Authorization",
        ] {
            assert!(is_credential_header(name), "{name}");
        }
        for name in ["Accept", "X-Tenant", "User-Agent", "Keep-Alive"] {
            assert!(!is_credential_header(name), "{name}");
        }
    }
}
