//! The client side towards one remote server over streamable HTTP (BACKEND.md
//! §2 `supervisor`, ADR-0035).
//!
//! rmcp's streamable HTTP client does the protocol; this module decides what
//! it is given: a reqwest client with rustls on ring and the operating system's
//! trust store, redirects only within the configured origin, and the
//! configured headers marked sensitive. It also reads a failed handshake for
//! the one signal a remote server gives that a stdio server cannot: a refused
//! login (HTTP 401 or 403).

use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue};
use rmcp::service::ClientInitializeError;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::auth::AuthError;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
};
use rmcp::transport::worker::WorkerQuitReason;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio_rustls::rustls::{ClientConfig, crypto};

/// How long opening a connection may take. The handshake as a whole is
/// bounded separately (`downstream::HANDSHAKE_TIMEOUT`).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Redirects followed at most, all within the configured origin.
const MAX_REDIRECTS: usize = 5;

/// How much of an error page the hub keeps. It is the server's text, shown to
/// the user and to the model, so a short prefix is plenty.
const ERROR_BODY_MAX: usize = 1024;

/// What to connect to, rendered from a server's `config.json` entry by the
/// supervisor.
#[derive(Clone)]
pub struct HttpSpec {
    pub alias: String,
    pub url: String,
    /// Sent with every request. May hold credentials: never logged, and
    /// `Debug` shows the names only.
    pub headers: Vec<(String, String)>,
    /// What this run must not show, masked in the server's error text
    /// (ADR-0039).
    pub redactor: Arc<crate::redact::Redactor>,
    /// For a server that signs in with OAuth: where its tokens are, and its
    /// authorization server (ADR-0055).
    pub oauth: Option<crate::oauth::OAuthRun>,
}

impl std::fmt::Debug for HttpSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpSpec")
            .field("alias", &self.alias)
            .field("url", &shown_url(&self.url))
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .field("oauth", &self.oauth.is_some())
            .finish()
    }
}

/// The URL as the hub shows it: without user info, query or fragment, which
/// can carry credentials.
/// An error's text, with the URL reqwest appends shown as [`shown_url`]: the
/// configured URL may carry a key in its query or its user info, and an error
/// reaches the UI, Claude and the diagnostics bundle (ADR-0057).
pub(crate) fn error_text(error: &(dyn Error + 'static)) -> String {
    let text = error.to_string();
    match error
        .downcast_ref::<reqwest::Error>()
        .and_then(reqwest::Error::url)
    {
        Some(url) => text.replace(url.as_str(), &shown_url(url.as_str())),
        None => text,
    }
}

/// `text` with every `http` or `https` URL in it shown as [`shown_url`]:
/// for text the hub did not write itself, such as its file log, where rmcp
/// logs its errors with the URL (ADR-0057).
pub fn without_url_secrets(text: &str) -> String {
    static URL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"https?://[^\s"'<>()]+"#).expect("a valid pattern")
    });
    URL.replace_all(text, |found: &regex::Captures<'_>| {
        let url = &found[0];
        match url::Url::parse(url) {
            Ok(parsed)
                if parsed.query().is_some()
                    || parsed.fragment().is_some()
                    || !parsed.username().is_empty()
                    || parsed.password().is_some() =>
            {
                shown_url(url)
            }
            _ => url.to_owned(),
        }
    })
    .into_owned()
}

pub fn shown_url(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => "(not a URL)".to_owned(),
    }
}

/// Header names the transport sets itself; configuring one would break the
/// protocol, so the config refuses them (`config::validate`).
pub fn is_reserved_header(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "accept",
        "connection",
        "content-length",
        "content-type",
        "host",
        "last-event-id",
        "mcp-method",
        "mcp-name",
        "mcp-protocol-version",
        "mcp-session-id",
        "transfer-encoding",
    ];
    let name = name.to_ascii_lowercase();
    RESERVED.contains(&name.as_str()) || name.starts_with("mcp-param-")
}

/// The HTTP client for one server's connection.
pub(crate) fn client() -> Result<reqwest::Client, String> {
    builder()?
        .redirect(reqwest::redirect::Policy::custom(same_origin))
        .build()
        .map_err(|e| format!("the HTTP client cannot be built: {e}"))
}

/// The HTTP client for an authorization server (ADR-0055): the same TLS, and
/// redirects within one origin, or none.
pub(crate) fn oauth_client(follow: bool, timeout: Duration) -> Result<reqwest::Client, String> {
    let policy = if follow {
        reqwest::redirect::Policy::custom(same_origin)
    } else {
        reqwest::redirect::Policy::none()
    };
    builder()?
        .redirect(policy)
        .timeout(timeout)
        .build()
        .map_err(|e| format!("the HTTP client cannot be built: {e}"))
}

fn builder() -> Result<reqwest::ClientBuilder, String> {
    // ring, as for the probes: aws-lc-rs needs cmake and NASM to build. It is
    // deprecated for lacking post-quantum key exchange, which protects the
    // secrecy of recorded traffic against a future quantum computer; that is
    // weighed in ADR-0035.
    #[allow(deprecated)]
    let provider = Arc::new(crypto::ring::default_provider());
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS is not available: {e}"))?
        .with_platform_verifier()
        .map_err(|e| format!("the system's certificate store cannot be used: {e}"))?
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(concat!("mcp-hub/", env!("CARGO_PKG_VERSION"))))
}

/// Follow a redirect only to the origin first asked: the configured headers
/// may be credentials, and another host must not receive them (ADR-0035).
fn same_origin(attempt: reqwest::redirect::Attempt<'_>) -> reqwest::redirect::Action {
    let first = attempt.previous().first().map(url::Url::origin);
    if attempt.previous().len() > MAX_REDIRECTS {
        attempt.error(format!("more than {MAX_REDIRECTS} redirects"))
    } else if first.as_ref() == Some(&attempt.url().origin()) {
        attempt.follow()
    } else {
        let to = shown_url(attempt.url().as_str());
        attempt.error(format!(
            "redirected to {to}, another origin; the hub does not send this server's headers there"
        ))
    }
}

/// The transport for one connection: rmcp's streamable HTTP client with the
/// configured headers, over `client`: plain reqwest, or reqwest with a
/// server's OAuth tokens.
pub(crate) fn transport<C: StreamableHttpClient + Send + Sync + 'static>(
    spec: &HttpSpec,
    client: C,
) -> Result<StreamableHttpClientTransport<C>, String> {
    let mut headers = HashMap::with_capacity(spec.headers.len());
    for (name, value) in &spec.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("header {name:?} is not a valid header name"))?;
        // The value is not named: it may be a credential.
        let mut value = HeaderValue::from_str(value)
            .map_err(|_| format!("header {name} has a value HTTP cannot carry"))?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    let config = StreamableHttpClientTransportConfig::with_uri(spec.url.as_str())
        .custom_headers(headers)
        .max_error_response_size(ERROR_BODY_MAX);
    Ok(StreamableHttpClientTransport::with_client(client, config))
}

/// What a failed connection says about its cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cause {
    /// The server refused the login: HTTP 401 or 403.
    LoginRefused(u16),
    /// No connection was made, so nothing was sent: DNS, refused, TLS.
    Unconnected,
    /// The server answered with an HTTP error that is not about the login.
    HttpError,
    /// Anything else, a JSON-RPC error included.
    Other,
}

type HttpError = StreamableHttpError<reqwest::Error>;

/// Read an error from rmcp for its cause, and say what happened without the
/// SDK's type names: the HTTP error and what caused it.
pub(crate) fn explain(error: &(dyn Error + 'static)) -> (Cause, Option<String>) {
    match find_http(error) {
        Some(http) => {
            let mut text = http.to_string();
            // The client's error is not marked as the source either.
            let mut source = match http {
                StreamableHttpError::Client(e) => e.source(),
                other => other.source(),
            };
            while let Some(e) = source {
                let more = error_text(e);
                if !text.contains(&more) {
                    text = format!("{text}: {more}");
                }
                source = e.source();
            }
            (
                of_http(http).unwrap_or(Cause::Other),
                Some(without_url_secrets(&text)),
            )
        }
        None => (Cause::Other, None),
    }
}

/// The transport's own error inside what rmcp returns. The handshake error
/// holds it in a field that is not its `source`, so that step is taken here.
fn find_http<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a HttpError> {
    let mut next: Option<&'a (dyn Error + 'static)> = Some(error);
    while let Some(error) = next {
        if let Some(http) = error.downcast_ref::<HttpError>() {
            return Some(http);
        }
        if let Some(WorkerQuitReason::Fatal { error, .. }) =
            error.downcast_ref::<WorkerQuitReason<HttpError>>()
        {
            return Some(error);
        }
        next = match error.downcast_ref::<ClientInitializeError>() {
            Some(ClientInitializeError::TransportError { error, .. }) => Some(error),
            _ => error.source(),
        };
    }
    None
}

fn of_http(error: &HttpError) -> Option<Cause> {
    match error {
        StreamableHttpError::AuthRequired(_) => Some(Cause::LoginRefused(401)),
        StreamableHttpError::InsufficientScope(_) => Some(Cause::LoginRefused(403)),
        StreamableHttpError::UnexpectedServerResponse(message) => {
            if message.starts_with("HTTP 401") {
                Some(Cause::LoginRefused(401))
            } else if message.starts_with("HTTP 403") {
                Some(Cause::LoginRefused(403))
            } else if message.starts_with("HTTP ") {
                Some(Cause::HttpError)
            } else {
                None
            }
        }
        StreamableHttpError::HttpStatus(_) | StreamableHttpError::SessionExpired => {
            Some(Cause::HttpError)
        }
        StreamableHttpError::Client(e) if e.is_connect() || e.is_timeout() => {
            Some(Cause::Unconnected)
        }
        StreamableHttpError::Client(e) if e.is_redirect() => Some(Cause::HttpError),
        // A server signed in with OAuth whose tokens are gone or refused: the
        // person signs in again (ADR-0055).
        StreamableHttpError::Auth(
            AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_),
        ) => Some(Cause::LoginRefused(401)),
        _ => None,
    }
}

/// The HTTP status of a refused login inside an error from a running remote
/// server, a call's or a health check's: 401 or 403. Such a server is sent
/// its credential with every request, so a refusal ends the run at once,
/// like a failed login at the start (ADR-0017, ADR-0057).
pub(crate) fn refused_login(error: &(dyn Error + 'static)) -> Option<u16> {
    match find_http(error).and_then(of_http) {
        Some(Cause::LoginRefused(status)) => Some(status),
        _ => None,
    }
}

/// What the run's login watch is told when a running server refuses its login.
pub(crate) fn refusal(status: u16) -> String {
    format!("The server refused the login while it was running (HTTP {status})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_in_text_lose_their_query_and_user_info() {
        let text = "worker quit: error sending request for url (https://u:pw@mcp.example.com/mcp?key=k-9) \
                    and see https://example.com/docs, \"http://127.0.0.1:8080/x?t=2\"";
        let shown = without_url_secrets(text);
        assert!(
            !shown.contains("k-9") && !shown.contains("pw@") && !shown.contains("t=2"),
            "{shown}"
        );
        assert!(shown.contains("(https://mcp.example.com/mcp)"), "{shown}");
        assert!(shown.contains("https://example.com/docs,"), "{shown}");
    }

    #[tokio::test]
    async fn a_request_error_names_the_url_without_its_query() {
        // Nothing listens on port 9 of this machine: the connect fails.
        let error = client()
            .unwrap()
            .get("http://127.0.0.1:9/mcp?api_key=k-77")
            .send()
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("k-77"),
            "reqwest names the full URL"
        );
        let text = error_text(&error);
        assert!(!text.contains("k-77"), "{text}");
        assert!(text.contains("127.0.0.1:9/mcp"), "{text}");
    }

    #[test]
    fn shown_urls_and_debug_carry_no_credentials() {
        assert_eq!(
            shown_url("https://user:pw@mcp.example.com/mcp?key=s3cret#x"),
            "https://mcp.example.com/mcp"
        );
        let spec = HttpSpec {
            alias: "remote".into(),
            url: "https://mcp.example.com/mcp?key=s3cret".into(),
            headers: vec![("Authorization".into(), "Bearer s3cret".into())],
            redactor: Arc::default(),
            oauth: None,
        };
        let shown = format!("{spec:?}");
        assert!(shown.contains("Authorization"), "{shown}");
        assert!(!shown.contains("s3cret"), "{shown}");
    }

    #[test]
    fn the_transport_s_own_headers_are_reserved() {
        for name in ["Accept", "mcp-session-id", "Mcp-Param-Region", "Host"] {
            assert!(is_reserved_header(name), "{name}");
        }
        for name in ["Authorization", "X-Tenant", "Cookie"] {
            assert!(!is_reserved_header(name), "{name}");
        }
    }

    fn cause(error: &(dyn Error + 'static)) -> Cause {
        explain(error).0
    }

    #[test]
    fn a_refused_login_is_recognised_with_or_without_a_challenge() {
        let challenged: HttpError = StreamableHttpError::AuthRequired(
            rmcp::transport::streamable_http_client::AuthRequiredError::new(
                "Bearer realm=\"x\"".into(),
            ),
        );
        assert_eq!(cause(&challenged), Cause::LoginRefused(401));
        let bare: HttpError =
            StreamableHttpError::UnexpectedServerResponse("HTTP 403 Forbidden: no".into());
        assert_eq!(cause(&bare), Cause::LoginRefused(403));
        let wrapped = WorkerQuitReason::fatal(bare, "post initialize");
        assert_eq!(cause(&wrapped), Cause::LoginRefused(403));
        // As the handshake returns it: the transport's error is not its source.
        let refused: HttpError =
            StreamableHttpError::UnexpectedServerResponse("HTTP 401 Unauthorized: no".into());
        let handshake = ClientInitializeError::TransportError {
            error: rmcp::transport::DynamicTransportError::from_parts(
                "test",
                std::any::TypeId::of::<()>(),
                Box::new(refused),
            ),
            context: "send initialize request".into(),
        };
        let (found, said) = explain(&handshake);
        assert_eq!(found, Cause::LoginRefused(401));
        assert_eq!(
            said.as_deref(),
            Some("unexpected server response: HTTP 401 Unauthorized: no")
        );
        let busy: HttpError =
            StreamableHttpError::UnexpectedServerResponse("HTTP 404 Not Found: gone".into());
        assert_eq!(cause(&busy), Cause::HttpError);
    }

    #[test]
    fn the_client_builds_with_the_system_trust_store() {
        client().expect("rustls on ring with the platform verifier");
    }
}
