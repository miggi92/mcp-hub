//! Signing in to remote servers with OAuth 2.1 (ARCHITECTURE.md §3.5,
//! SECURITY.md §6, ADR-0055).
//!
//! rmcp does the protocol: discovery, client registration, PKCE with S256, the
//! code exchange and refreshing ahead of expiry. This module gives it what the
//! hub decides:
//!
//! - the HTTP client: the hub's TLS, `https` only (plain `http` only when the
//!   server itself runs on this machine), redirects only within one origin;
//! - the credential store: the hub's secret store, under the server's
//!   `auth.tokenRef`, holding the tokens and the authorization server's
//!   metadata, so a start needs no discovery;
//! - the redirect: a listener on 127.0.0.1, on a port the system picks, for
//!   one sign-in only, that takes exactly one answer and checks its `state`.
//!
//! The authorization address is opened in the person's own browser by the
//! app, never in a WebView: they must see the address bar.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationManager, AuthorizationMetadata, AuthorizationRequest,
    AuthorizationSession, CredentialStore, OAuthHttpClient, OAuthHttpClientError,
    OAuthHttpClientFuture, OAuthHttpRedirectPolicy, OAuthHttpRequest, StoredCredentials,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use url::Url;

use crate::config::{AuthKind, SecretRef, ServerConfig, Transport, is_loopback};
use crate::ids::ServerId;
use crate::secrets::{Secret, SecretError, SecretStore};

/// How long a sign-in waits for the browser's answer.
const FLOW_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How long one connection to the redirect listener may take to send its
/// request, and how much of it is read.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_MAX: usize = 8 * 1024;

/// One request to an authorization server.
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// The most of an authorization server's answer the hub reads.
const BODY_MAX: usize = 1024 * 1024;

/// How the hub names itself when it registers as a client.
const CLIENT_NAME: &str = "mcp-hub";

/// How much of an error the hub keeps: it may carry the server's own text.
const ERROR_MAX: usize = 400;

/// What the secret under a server's `auth.tokenRef` holds (ADR-0055): the
/// authorization server's metadata, found at sign-in, and rmcp's credentials,
/// the client ID and the tokens.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    schema_version: u32,
    metadata: AuthorizationMetadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credentials: Option<StoredCredentials>,
}

const ENVELOPE_VERSION: u32 = 1;

impl Envelope {
    fn parse(value: &str) -> Option<Self> {
        serde_json::from_str::<Self>(value)
            .ok()
            .filter(|e| e.schema_version == ENVELOPE_VERSION)
    }

    fn signed_in(&self) -> bool {
        self.credentials
            .as_ref()
            .is_some_and(|c| c.token_response.is_some())
    }
}

/// What a start of a server that signs in with OAuth needs from its secret:
/// the authorization server's metadata. `None` if the secret holds no sign-in,
/// or one the hub cannot read: then the person signs in (again).
pub fn run_from(
    value: &Secret,
    store: Arc<dyn SecretStore>,
    reference: SecretRef,
) -> Option<OAuthRun> {
    let envelope = Envelope::parse(value.expose())?;
    envelope.signed_in().then(|| OAuthRun {
        store,
        reference,
        metadata: Box::new(envelope.metadata),
    })
}

/// The tokens inside a stored sign-in, for the run's redactor (ADR-0039).
/// `None` if `value` is not a stored sign-in.
pub fn secrets_in(value: &str) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_str(value).ok()?;
    let tokens = value.get("credentials")?.get("token_response")?;
    Some(
        ["access_token", "refresh_token", "id_token"]
            .into_iter()
            .filter_map(|name| tokens.get(name)?.as_str().map(str::to_owned))
            .collect(),
    )
}

/// What one run of a server that signs in with OAuth is given.
#[derive(Clone)]
pub struct OAuthRun {
    pub store: Arc<dyn SecretStore>,
    pub reference: SecretRef,
    /// Boxed: it is large, and a run carries it only to hand it to rmcp.
    metadata: Box<AuthorizationMetadata>,
}

impl std::fmt::Debug for OAuthRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthRun")
            .field("reference", &self.reference)
            .finish_non_exhaustive()
    }
}

/// The HTTP client for one run: `http` with the server's token on every
/// request, refreshed ahead of expiry. A refreshed token goes straight back to
/// the secret store.
pub(crate) async fn client_for_run(
    server_url: &str,
    run: &OAuthRun,
    http: reqwest::Client,
) -> Result<AuthClient<reqwest::Client>, String> {
    let mut manager = manager(server_url).await?;
    manager.set_metadata((*run.metadata).clone());
    manager.set_credential_store(SecretCredentials {
        store: run.store.clone(),
        reference: run.reference.clone(),
        metadata: (*run.metadata).clone(),
    });
    match manager.initialize_from_store().await {
        Ok(true) => Ok(AuthClient::new(http, manager)),
        Ok(false) => Err("this server is not signed in".to_owned()),
        Err(e) => Err(explain(&e)),
    }
}

async fn manager(server_url: &str) -> Result<AuthorizationManager, String> {
    let server =
        Url::parse(server_url).map_err(|e| format!("the server's URL is not valid: {e}"))?;
    let http = Arc::new(HubHttp::new(is_loopback(&server))?);
    AuthorizationManager::new_with_oauth_http_client(server.as_str(), http)
        .await
        .map_err(|e| explain(&e))
}

/// rmcp's credential store on the hub's secret store: one secret per server,
/// read and written off the async runtime, as a keychain may block.
struct SecretCredentials {
    store: Arc<dyn SecretStore>,
    reference: SecretRef,
    metadata: AuthorizationMetadata,
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, SecretError> + Send + 'static,
) -> Result<T, AuthError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AuthError::CredentialStoreError(e.to_string()))?
        .map_err(|e| AuthError::CredentialStoreError(e.to_string()))
}

#[async_trait::async_trait]
impl CredentialStore for SecretCredentials {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let (store, reference) = (self.store.clone(), self.reference.clone());
        let value = blocking(move || match store.get(&reference) {
            Ok(value) => Ok(Some(value)),
            Err(SecretError::NotSet(_)) => Ok(None),
            Err(e) => Err(e),
        })
        .await?;
        Ok(value
            .and_then(|value| Envelope::parse(value.expose()))
            .and_then(|envelope| envelope.credentials))
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let envelope = Envelope {
            schema_version: ENVELOPE_VERSION,
            metadata: self.metadata.clone(),
            credentials: Some(credentials),
        };
        let value = Secret::new(
            serde_json::to_string(&envelope)
                .map_err(|e| AuthError::CredentialStoreError(e.to_string()))?,
        );
        let (store, reference) = (self.store.clone(), self.reference.clone());
        blocking(move || store.set(&reference, value)).await
    }

    async fn clear(&self) -> Result<(), AuthError> {
        let (store, reference) = (self.store.clone(), self.reference.clone());
        blocking(move || store.remove(&reference)).await
    }
}

/// Every request rmcp makes to an authorization server goes through here: the
/// hub's TLS and proxy settings, `https` only, a bounded answer.
struct HubHttp {
    follow: reqwest::Client,
    stop: reqwest::Client,
    /// The server runs on this machine, so its authorization server may too,
    /// over plain `http` on a loopback address.
    local: bool,
}

#[derive(Debug, thiserror::Error)]
enum HttpRefused {
    #[error("the hub talks to authorization servers over https only, not to {0}")]
    NotHttps(String),
    #[error("the authorization server's answer is larger than {BODY_MAX} bytes")]
    TooLarge,
}

impl HubHttp {
    fn new(local: bool) -> Result<Self, String> {
        Ok(Self {
            follow: crate::remote::oauth_client(true, HTTP_TIMEOUT)?,
            stop: crate::remote::oauth_client(false, HTTP_TIMEOUT)?,
            local,
        })
    }

    fn allows(&self, url: &Url) -> bool {
        url.scheme() == "https" || (self.local && url.scheme() == "http" && is_loopback(url))
    }

    fn check(&self, what: &str, url: &str) -> Result<Url, String> {
        let parsed = Url::parse(url).map_err(|_| format!("the {what} is not a valid URL"))?;
        if self.allows(&parsed) {
            Ok(parsed)
        } else {
            Err(format!(
                "the {what} {} is not https; the hub does not sign in over plain http",
                crate::remote::shown_url(url)
            ))
        }
    }
}

fn boxed(e: impl std::error::Error + Send + Sync + 'static) -> OAuthHttpClientError {
    Box::new(e)
}

impl OAuthHttpClient for HubHttp {
    fn execute(&self, request: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(async move {
            let OAuthHttpRequest {
                request,
                redirect_policy,
                ..
            } = request;
            let request = reqwest::Request::try_from(request).map_err(boxed)?;
            if !self.allows(request.url()) {
                return Err(boxed(HttpRefused::NotHttps(crate::remote::shown_url(
                    request.url().as_str(),
                ))));
            }
            let client = match redirect_policy {
                OAuthHttpRedirectPolicy::Stop => &self.stop,
                _ => &self.follow,
            };
            let mut response = client.execute(request).await.map_err(boxed)?;
            let mut answer = http::Response::builder()
                .status(response.status())
                .version(response.version());
            for (name, value) in response.headers() {
                answer = answer.header(name, value);
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(boxed)? {
                if body.len() + chunk.len() > BODY_MAX {
                    return Err(boxed(HttpRefused::TooLarge));
                }
                body.extend_from_slice(&chunk);
            }
            answer.body(body).map_err(boxed)
        })
    }
}

/// What a sign-in needs, from a server's entry.
#[derive(Debug, Clone)]
pub struct SignInRequest {
    pub server_url: String,
    pub scopes: Vec<String>,
    pub client_id: Option<String>,
    pub authorization_server: Option<String>,
    pub token_ref: SecretRef,
}

impl SignInRequest {
    /// The sign-in for `config`, or why it has none.
    pub fn for_server(config: &ServerConfig) -> Result<Self, String> {
        let Transport::Http(http) = &config.transport else {
            return Err("only a remote server signs in with OAuth".to_owned());
        };
        if http.auth.kind != AuthKind::Oauth {
            return Err("this server does not sign in with OAuth".to_owned());
        }
        let Some(token_ref) = http.auth.token_ref.clone() else {
            return Err("auth kind \"oauth\" needs a tokenRef".to_owned());
        };
        Ok(Self {
            server_url: http.url.clone(),
            scopes: http.auth.scopes.clone(),
            client_id: http.auth.client_id.clone(),
            authorization_server: http.auth.authorization_server.clone(),
            token_ref,
        })
    }
}

/// A sign-in under way: the address to open, and its outcome once the browser
/// has answered. The receiver closes without a value when the sign-in was
/// cancelled.
pub struct Started {
    pub auth_url: String,
    pub done: oneshot::Receiver<Result<(), String>>,
}

/// The sign-ins under way, at most one per server.
#[derive(Default)]
pub struct SignIns {
    flows: Mutex<HashMap<ServerId, AbortHandle>>,
}

impl std::fmt::Debug for SignIns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignIns").finish_non_exhaustive()
    }
}

impl SignIns {
    /// Start signing in: discover the authorization server, register if need
    /// be, and listen for the browser's answer. A sign-in already under way
    /// for this server is cancelled first. Tokens go to `store` under the
    /// request's `tokenRef` once the code is exchanged.
    pub async fn begin(
        &self,
        id: &ServerId,
        request: &SignInRequest,
        store: Arc<dyn SecretStore>,
    ) -> Result<Started, String> {
        self.cancel(id);
        let prepared = prepare(request, store).await?;
        let auth_url = prepared.auth_url.clone();
        let (tx, done) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = tx.send(finish(prepared).await);
        });
        self.lock().insert(id.clone(), task.abort_handle());
        Ok(Started { auth_url, done })
    }

    /// Stop a sign-in under way. Whether there was one.
    pub fn cancel(&self, id: &ServerId) -> bool {
        match self.lock().remove(id) {
            Some(flow) => {
                let running = !flow.is_finished();
                flow.abort();
                running
            }
            None => false,
        }
    }

    /// Stop every sign-in under way: the hub is shutting down.
    pub fn cancel_all(&self) {
        for (_, flow) in self.lock().drain() {
            flow.abort();
        }
    }

    pub fn is_running(&self, id: &ServerId) -> bool {
        self.lock().get(id).is_some_and(|flow| !flow.is_finished())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ServerId, AbortHandle>> {
        self.flows.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Prepared {
    listener: TcpListener,
    session: AuthorizationSession,
    auth_url: String,
    state: String,
}

async fn prepare(request: &SignInRequest, store: Arc<dyn SecretStore>) -> Result<Prepared, String> {
    let server = Url::parse(&request.server_url)
        .map_err(|e| format!("the server's URL is not valid: {e}"))?;
    let http = Arc::new(HubHttp::new(is_loopback(&server))?);

    // The redirect: this machine only, a port of the system's choosing.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|e| format!("the hub cannot listen for the browser's answer: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("the hub cannot listen for the browser's answer: {e}"))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/callback");

    let mut manager =
        AuthorizationManager::new_with_oauth_http_client(server.as_str(), http.clone())
            .await
            .map_err(|e| explain(&e))?;
    let metadata = match &request.authorization_server {
        Some(issuer) => metadata_of(&http, issuer).await?,
        None => {
            manager
                .resolve_metadata()
                .await
                .map_err(|e| explain(&e))?
                .metadata
        }
    };
    http.check("authorization endpoint", &metadata.authorization_endpoint)?;
    http.check("token endpoint", &metadata.token_endpoint)?;
    if let Some(registration) = &metadata.registration_endpoint {
        http.check("registration endpoint", registration)?;
    }
    manager.set_metadata(metadata.clone());
    manager.set_credential_store(SecretCredentials {
        store,
        reference: request.token_ref.clone(),
        metadata,
    });

    let mut ask = AuthorizationRequest::new(redirect).with_client_name(CLIENT_NAME);
    if !request.scopes.is_empty() {
        ask = ask.with_scopes(request.scopes.iter().cloned());
    }
    if let Some(client_id) = &request.client_id {
        ask = ask.with_preregistered_client(client_id.clone());
    }
    let session = AuthorizationSession::new(manager, ask)
        .await
        .map_err(|(_, e)| explain(&e))?;
    let auth_url = session.get_authorization_url().to_owned();
    let parsed = http.check("authorization address", &auth_url)?;
    let state = parsed
        .query_pairs()
        .find(|(name, _)| name == "state")
        .map(|(_, value)| value.into_owned())
        .filter(|state| !state.is_empty())
        .ok_or("the authorization address carries no state")?;
    tracing::info!(server = %crate::remote::shown_url(&request.server_url), port, "waiting for the browser to sign in");
    Ok(Prepared {
        listener,
        session,
        auth_url,
        state,
    })
}

/// The authorization server's metadata at a configured address (RFC 8414,
/// then OpenID Connect discovery), for a server whose own metadata does not
/// name it.
async fn metadata_of(http: &HubHttp, issuer: &str) -> Result<AuthorizationMetadata, String> {
    let base = http.check("authorization server", issuer)?;
    let path = base.path().trim_end_matches('/').to_owned();
    let mut inserted = base.clone();
    inserted.set_query(None);
    inserted.set_fragment(None);
    inserted.set_path(&format!("/.well-known/oauth-authorization-server{path}"));
    let mut appended = inserted.clone();
    appended.set_path(&format!("{path}/.well-known/openid-configuration"));
    for url in [inserted, appended] {
        let Ok(mut response) = http.stop.get(url.clone()).send().await else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        // Read up to the cap and no further, as every other answer is.
        let mut bytes = Vec::new();
        let mut too_large = false;
        while let Ok(Some(chunk)) = response.chunk().await {
            if bytes.len() + chunk.len() > BODY_MAX {
                too_large = true;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        if too_large {
            continue;
        }
        let Ok(metadata) = serde_json::from_slice::<AuthorizationMetadata>(&bytes) else {
            continue;
        };
        if let Some(said) = &metadata.issuer
            && said.trim_end_matches('/') != issuer.trim_end_matches('/')
        {
            return Err(format!(
                "the authorization server at {issuer} names itself {}; the hub does not sign in there",
                one_line(said, 200)
            ));
        }
        return Ok(metadata);
    }
    Err(format!(
        "no authorization server metadata was found at {}",
        crate::remote::shown_url(issuer)
    ))
}

/// Wait for the browser's answer, then exchange the code for tokens, which
/// the credential store writes to the secret store.
async fn finish(prepared: Prepared) -> Result<(), String> {
    let Prepared {
        listener,
        session,
        state,
        ..
    } = prepared;
    let (mut stream, answer) = callback(listener, FLOW_TIMEOUT).await?;
    let query: HashMap<String, String> = answer.query_pairs().into_owned().collect();

    // The state first, for an error answer too: anyone on this machine can
    // reach the listener, and only the authorization server knows the state.
    if query.get("state").map(String::as_str) != Some(state.as_str()) {
        respond(&mut stream, "400 Bad Request", NOT_THIS_SIGN_IN).await;
        return Err(
            "an answer arrived that did not belong to this sign-in, so the hub stopped it; \
             sign in again"
                .to_owned(),
        );
    }
    if let Some(error) = query.get("error") {
        respond(&mut stream, "200 OK", NOT_SIGNED_IN).await;
        let code: String = error
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect();
        let said = query
            .get("error_description")
            .map(|d| format!(": {}", one_line(d, 200)))
            .unwrap_or_default();
        return Err(format!(
            "the authorization server did not sign you in ({code}){said}"
        ));
    }
    let Some(code) = query.get("code") else {
        respond(&mut stream, "400 Bad Request", NOT_SIGNED_IN).await;
        return Err("the authorization server's answer carries no code".to_owned());
    };
    match session
        .handle_callback_with_issuer(code, &state, query.get("iss").map(String::as_str))
        .await
    {
        Ok(_) => {
            respond(&mut stream, "200 OK", SIGNED_IN).await;
            Ok(())
        }
        Err(e) => {
            respond(&mut stream, "200 OK", NOT_SIGNED_IN).await;
            Err(explain(&e))
        }
    }
}

const SIGNED_IN: &str = "You are signed in. You can close this tab and go back to mcp-hub.";
const NOT_SIGNED_IN: &str = "The sign-in did not complete. mcp-hub shows why.";
const NOT_THIS_SIGN_IN: &str = "This answer does not belong to a sign-in of mcp-hub.";
const NOTHING_HERE: &str = "Nothing here.";

/// The first `GET /callback` the listener receives, with its connection, to
/// answer it. Other requests, such as a browser asking for an icon, get a 404
/// and are not counted. The listener closes with this function: it takes
/// exactly one answer.
async fn callback(listener: TcpListener, within: Duration) -> Result<(TcpStream, Url), String> {
    let (tx, mut rx) = mpsc::channel::<(TcpStream, Url)>(1);
    // Each connection is read on its own, so a browser's idle preconnect does
    // not hold up the one that carries the answer.
    let accepting = async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                if let Some(found) = read_request(stream).await {
                    let _ = tx.send(found).await;
                }
            });
        }
    };
    tokio::select! {
        found = rx.recv() => found.ok_or_else(|| "the browser's answer was lost".to_owned()),
        () = accepting => Err("the hub stopped listening for the browser's answer".to_owned()),
        () = tokio::time::sleep(within) => Err(format!(
            "no answer arrived from the browser within {} minutes; sign in again",
            within.as_secs() / 60
        )),
    }
}

/// Read one request. `Some` for a `GET /callback`; anything else is answered
/// here and dropped.
async fn read_request(mut stream: TcpStream) -> Option<(TcpStream, Url)> {
    let mut head = Vec::with_capacity(1024);
    let read = tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut chunk = [0u8; 1024];
        loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            head.extend_from_slice(&chunk[..n]);
            if head.windows(4).any(|w| w == b"\r\n\r\n") {
                return Some(());
            }
            if head.len() >= REQUEST_MAX {
                return None;
            }
        }
    })
    .await;
    if !matches!(read, Ok(Some(()))) {
        return None;
    }
    let line = std::str::from_utf8(&head).ok()?.lines().next()?.to_owned();
    let mut parts = line.split(' ');
    let (method, target) = (parts.next()?, parts.next()?);
    if method != "GET" || !target.starts_with('/') {
        respond(&mut stream, "405 Method Not Allowed", NOTHING_HERE).await;
        return None;
    }
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if url.path() != "/callback" {
        respond(&mut stream, "404 Not Found", NOTHING_HERE).await;
        return None;
    }
    Some((stream, url))
}

/// A fixed page: nothing from the request is echoed back.
async fn respond(stream: &mut TcpStream, status: &str, text: &str) {
    let body = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>mcp-hub</title><p>{text}</p></html>"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'\r\nReferrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// rmcp's error in the hub's words, one line, capped: it may carry an
/// authorization server's text.
fn explain(error: &AuthError) -> String {
    let text = match error {
        AuthError::NoAuthorizationSupport => {
            "the server does not offer signing in with OAuth".to_owned()
        }
        AuthError::PkceUnsupported => "the authorization server does not support PKCE with \
                                       S256, which the hub requires"
            .to_owned(),
        AuthError::RegistrationFailed(_) => format!(
            "{error}. If the authorization server does not register clients by itself, register \
             mcp-hub there and enter its client ID in the server's settings"
        ),
        AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_) => {
            "the server's sign-in has expired; sign in again".to_owned()
        }
        other => other.to_string(),
    };
    one_line(&text, ERROR_MAX)
}

/// Text from elsewhere as one line without control characters, capped.
fn one_line(text: &str, max: usize) -> String {
    let mut line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect();
    if text.chars().count() > max {
        line.push('…');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;

    fn random(n: usize) -> String {
        let mut bytes = vec![0u8; n];
        getrandom::fill(&mut bytes).unwrap();
        bytes.iter().map(|b| char::from(b'a' + b % 26)).collect()
    }

    fn envelope(token: Option<&str>) -> String {
        let credentials = token.map(|token| {
            serde_json::json!({
                "client_id": "c1",
                "token_response": {
                    "access_token": token,
                    "token_type": "bearer",
                    "refresh_token": format!("{token}-r"),
                    "expires_in": 3600
                },
                "granted_scopes": [],
                "token_received_at": 1
            })
        });
        serde_json::json!({
            "schemaVersion": 1,
            "metadata": {
                "authorization_endpoint": "https://as.example.com/authorize",
                "token_endpoint": "https://as.example.com/token"
            },
            "credentials": credentials
        })
        .to_string()
    }

    #[test]
    fn a_stored_sign_in_is_read_and_its_tokens_found() {
        let token = random(24);
        let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
        let r = SecretRef("srv_1/oauth".into());
        let signed_in = Secret::new(envelope(Some(&token)));
        assert!(run_from(&signed_in, store.clone(), r.clone()).is_some());
        assert_eq!(
            secrets_in(signed_in.expose()).unwrap(),
            vec![token.clone(), format!("{token}-r")]
        );
        assert!(run_from(&Secret::new(envelope(None)), store.clone(), r.clone()).is_none());
        assert!(run_from(&Secret::new("not json"), store, r).is_none());
        assert!(secrets_in("plain value").is_none());
    }

    #[tokio::test]
    async fn the_credential_store_keeps_the_metadata_with_the_tokens() {
        let token = random(24);
        let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
        let r = SecretRef("srv_1/oauth".into());
        store.set(&r, Secret::new(envelope(Some(&token)))).unwrap();
        let parsed = Envelope::parse(store.get(&r).unwrap().expose()).unwrap();
        let credentials = SecretCredentials {
            store: store.clone(),
            reference: r.clone(),
            metadata: parsed.metadata,
        };
        let loaded = credentials.load().await.unwrap().expect("credentials");
        assert_eq!(loaded.client_id, "c1");
        credentials.save(loaded).await.unwrap();
        let again = store.get(&r).unwrap();
        let again = Envelope::parse(again.expose()).unwrap();
        assert!(again.signed_in());
        assert_eq!(
            again.metadata.token_endpoint,
            "https://as.example.com/token"
        );
        credentials.clear().await.unwrap();
        assert!(credentials.load().await.unwrap().is_none());
    }

    #[test]
    fn plain_http_is_for_a_server_on_this_machine_only() {
        let remote = HubHttp::new(false).unwrap();
        assert!(remote.check("x", "https://as.example.com/token").is_ok());
        assert!(remote.check("x", "http://as.example.com/token").is_err());
        assert!(remote.check("x", "http://127.0.0.1:9/token").is_err());
        let local = HubHttp::new(true).unwrap();
        assert!(local.check("x", "http://127.0.0.1:9/token").is_ok());
        assert!(local.check("x", "http://localhost:9/token").is_ok());
        assert!(local.check("x", "http://as.example.com/token").is_err());
    }

    async fn send(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer).await;
        answer
    }

    #[tokio::test]
    async fn the_listener_takes_one_callback_and_ignores_the_rest() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let waiting = tokio::spawn(callback(listener, Duration::from_secs(20)));

        // An idle connection, as a browser's preconnect, holds nothing up.
        let _idle = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let icon = send(port, "GET /favicon.ico HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(icon.starts_with("HTTP/1.1 404"), "{icon}");
        assert!(icon.contains("default-src 'none'"), "{icon}");
        let post = send(port, "POST /callback HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(post.starts_with("HTTP/1.1 405"), "{post}");

        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stream
            .write_all(b"GET /callback?code=c&state=s HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let (mut answered, url) = waiting.await.unwrap().unwrap();
        let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(query["code"], "c");
        assert_eq!(query["state"], "s");
        respond(&mut answered, "200 OK", SIGNED_IN).await;
        let mut page = String::new();
        stream.read_to_string(&mut page).await.unwrap();
        assert!(page.contains(SIGNED_IN), "{page}");

        // The listener is closed: a second answer finds nobody.
        assert!(
            TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn no_answer_in_time_ends_the_sign_in() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let error = callback(listener, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(error.contains("no answer"), "{error}");
    }

    #[test]
    fn errors_are_one_line_and_capped() {
        assert_eq!(one_line("a\nb\tc", 10), "a b c");
        assert_eq!(one_line("abcdef", 3), "abc…");
    }
}
