//! Signing in to a remote server with OAuth (M6.3, ADR-0055), against an
//! authorization server and an MCP server in the test, both on 127.0.0.1:
//! discovery, dynamic registration, PKCE checked by the token endpoint, the
//! answer through the loopback redirect, tokens in the secret store, refresh
//! ahead of expiry, and `NeedsAuth` once the tokens are refused.
//!
//! The "browser" is a few lines of raw HTTP: it follows the authorization
//! server's redirect to the hub's listener, as a person's browser would.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Form, Query, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use common::*;
use hub_core::config::{AuthKind, HttpAuth, HttpTransport, SecretRef, ServerConfig, Transport};
use hub_core::oauth::{SignInRequest, SignIns};
use hub_core::registry::Status;
use hub_core::secrets::{MemoryStore, SecretStore};
use hub_core::supervisor::SupervisorOptions;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig as Info, Tool,
};
use rmcp::serde_json::{Value, json};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use sha2::Digest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const CALL: Duration = Duration::from_secs(10);

/// Tokens are made up at run time: no test holds a credential.
fn random() -> String {
    let mut bytes = [0u8; 18];
    getrandom::fill(&mut bytes).unwrap();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[derive(Clone)]
struct Remote;

impl ServerHandler for Remote {
    fn get_info(&self) -> Info {
        Info::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let Value::Object(schema) = json!({ "type": "object" }) else {
            unreachable!()
        };
        Ok(ListToolsResult::with_all_items(vec![Tool::new(
            "hello",
            "Says hello.",
            Arc::new(schema),
        )]))
    }

    async fn call_tool(
        &self,
        _request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        Ok(CallToolResult::success(vec![ContentBlock::text("hello")]).into())
    }
}

/// What the authorization server knows and saw.
#[derive(Default)]
struct Fake {
    base: String,
    /// The code issued, with its PKCE challenge and redirect.
    codes: HashMap<String, (String, String)>,
    access: Option<String>,
    refresh: Option<String>,
    /// How long the first token lives: short to see a refresh.
    first_expires_in: u64,
    /// Every token is refused, and so is every refresh.
    revoked: bool,
    registrations: Vec<Value>,
    authorize_queries: Vec<HashMap<String, String>>,
    refreshes: usize,
    /// The `Authorization` headers the MCP server saw.
    mcp_auth: Vec<String>,
}

type Shared = Arc<Mutex<Fake>>;

async fn resource(State(fake): State<Shared>) -> impl IntoResponse {
    let base = fake.lock().unwrap().base.clone();
    axum::Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
    }))
}

async fn authorization_server(State(fake): State<Shared>) -> impl IntoResponse {
    let base = fake.lock().unwrap().base.clone();
    axum::Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
    }))
}

async fn register(State(fake): State<Shared>, axum::Json(body): axum::Json<Value>) -> Response {
    let redirect_uris = body["redirect_uris"].clone();
    fake.lock().unwrap().registrations.push(body);
    (
        StatusCode::CREATED,
        axum::Json(json!({
            "client_id": format!("client-{}", random()),
            "redirect_uris": redirect_uris,
        })),
    )
        .into_response()
}

async fn authorize(
    State(fake): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let code = random();
    let redirect = query["redirect_uri"].clone();
    let location = format!("{redirect}?code={code}&state={}", query["state"]);
    let mut fake = fake.lock().unwrap();
    fake.codes
        .insert(code, (query["code_challenge"].clone(), redirect));
    fake.authorize_queries.push(query);
    (StatusCode::FOUND, [("location", location)]).into_response()
}

fn refused() -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({ "error": "invalid_grant" })),
    )
        .into_response()
}

async fn token(State(fake): State<Shared>, Form(form): Form<HashMap<String, String>>) -> Response {
    let mut fake = fake.lock().unwrap();
    let expires_in = match form.get("grant_type").map(String::as_str) {
        Some("authorization_code") => {
            let Some((challenge, redirect)) = fake.codes.remove(&form["code"]) else {
                return refused();
            };
            // PKCE: the verifier must hash to the challenge sent before.
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            let hashed = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(sha2::Sha256::digest(verifier.as_bytes()));
            if hashed != challenge || form.get("redirect_uri") != Some(&redirect) {
                return refused();
            }
            fake.first_expires_in
        }
        Some("refresh_token") => {
            if fake.revoked || form.get("refresh_token") != fake.refresh.as_ref() {
                return refused();
            }
            fake.refreshes += 1;
            3600
        }
        _ => return refused(),
    };
    let (access, refresh) = (random(), random());
    fake.access = Some(access.clone());
    fake.refresh = Some(refresh.clone());
    axum::Json(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": expires_in,
        "refresh_token": refresh,
    }))
    .into_response()
}

async fn gate(State(fake): State<Shared>, request: Request, next: Next) -> Response {
    let sent = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let (wanted, base) = {
        let mut fake = fake.lock().unwrap();
        if let Some(sent) = &sent {
            fake.mcp_auth.push(sent.clone());
        }
        let wanted = (!fake.revoked)
            .then(|| fake.access.clone())
            .flatten()
            .map(|t| format!("Bearer {t}"));
        (wanted, fake.base.clone())
    };
    if wanted.is_some() && sent == wanted {
        return next.run(request).await;
    }
    let challenge =
        format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\"");
    (
        StatusCode::UNAUTHORIZED,
        [("www-authenticate", challenge)],
        "sign in first",
    )
        .into_response()
}

async fn serve(first_expires_in: u64) -> (String, Shared) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fake = Arc::new(Mutex::new(Fake {
        base: base.clone(),
        first_expires_in,
        ..Fake::default()
    }));
    let mcp = axum::Router::new()
        .nest_service(
            "/mcp",
            StreamableHttpService::new(
                || Ok(Remote),
                Arc::new(LocalSessionManager::default()),
                StreamableHttpServerConfig::default(),
            ),
        )
        .layer(middleware::from_fn_with_state(fake.clone(), gate));
    let app = axum::Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource))
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        .route("/register", post(register))
        .route("/authorize", get(authorize))
        .route("/token", post(token))
        .with_state(fake.clone())
        .merge(mcp);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (base, fake)
}

fn oauth_server(base: &str) -> ServerConfig {
    let mut config = mock("far");
    config.transport = Transport::Http(HttpTransport {
        url: format!("{base}/mcp"),
        headers: Default::default(),
        auth: HttpAuth {
            kind: AuthKind::Oauth,
            token_ref: Some(SecretRef(format!("{}/oauth", config.id.as_str()))),
            ..HttpAuth::default()
        },
        extra: Default::default(),
    });
    config
}

/// One GET over plain HTTP: status line and the `Location` header.
async fn browser_get(url: &str) -> (String, Option<String>) {
    let url = url::Url::parse(url).unwrap();
    let addr = format!(
        "{}:{}",
        url.host_str().unwrap(),
        url.port_or_known_default().unwrap()
    );
    let target = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    };
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            format!(
                "GET {target} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                url.authority()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let status = answer.lines().next().unwrap_or_default().to_owned();
    let location = answer
        .lines()
        .find_map(|l| {
            l.strip_prefix("location: ")
                .or_else(|| l.strip_prefix("Location: "))
        })
        .map(str::to_owned);
    (status, location)
}

/// The person signs in: the authorization address, then the redirect back.
async fn sign_in_with_browser(auth_url: &str) -> String {
    let (status, location) = browser_get(auth_url).await;
    assert!(status.contains("302"), "{status}");
    let (status, _) = browser_get(&location.unwrap()).await;
    status
}

#[tokio::test]
async fn signing_in_stores_the_tokens_and_the_server_starts_with_them() {
    let (base, fake) = serve(2).await;
    let config = oauth_server(&base);
    let id = config.id.clone();
    let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
    let hub = TestHub::start_with(
        vec![config.clone()],
        CALL,
        SupervisorOptions {
            secrets: store.clone(),
            ..SupervisorOptions::default()
        },
    )
    .await;
    hub.wait_for("far", Status::NeedsAuth).await;
    assert!(
        fake.lock().unwrap().mcp_auth.is_empty() && fake.lock().unwrap().registrations.is_empty(),
        "nothing is sent before the person signs in"
    );

    let sign_ins = SignIns::default();
    let request = SignInRequest::for_server(&config).unwrap();
    let started = sign_ins.begin(&id, &request, store.clone()).await.unwrap();
    assert!(sign_ins.is_running(&id));
    assert!(started.auth_url.starts_with(&format!("{base}/authorize?")));
    let page = sign_in_with_browser(&started.auth_url).await;
    assert!(page.contains("200"), "{page}");
    started.done.await.unwrap().unwrap();

    {
        let fake = fake.lock().unwrap();
        let registered = &fake.registrations[0];
        assert_eq!(registered["client_name"], "mcp-hub");
        let redirect = registered["redirect_uris"][0].as_str().unwrap();
        assert!(redirect.starts_with("http://127.0.0.1:"), "{redirect}");
        let asked = &fake.authorize_queries[0];
        assert_eq!(asked["code_challenge_method"], "S256");
        assert_eq!(asked["response_type"], "code");
    }
    let reference = SecretRef(format!("{}/oauth", id.as_str()));
    let stored = store.get(&reference).unwrap();
    let tokens = hub_core::oauth::secrets_in(stored.expose()).unwrap();
    assert_eq!(
        tokens.first(),
        fake.lock().unwrap().access.as_ref(),
        "the token is kept in the secret store"
    );

    // The first token lives two seconds: by the start it is due, and the
    // hub refreshes it before it is used.
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert!(hub.supervisor.signed_in(&id).await);
    hub.wait_for("far", Status::Ready).await;
    let client = hub.client().await;
    let said = call(&client, "far_hello", json!({})).await.unwrap();
    assert_eq!(text_of(&said), "hello");
    {
        let fake = fake.lock().unwrap();
        assert_eq!(fake.refreshes, 1, "refreshed ahead of expiry");
        let current = format!("Bearer {}", fake.access.as_ref().unwrap());
        assert!(
            fake.mcp_auth.iter().all(|sent| *sent == current),
            "every request carried the refreshed token"
        );
    }
    let stored = store.get(&reference).unwrap();
    assert_eq!(
        hub_core::oauth::secrets_in(stored.expose())
            .unwrap()
            .first(),
        fake.lock().unwrap().access.as_ref(),
        "the refreshed token went back to the secret store"
    );

    // Revoked: refused, and so is the refresh. The server waits for a new
    // sign-in, and nothing counts towards a login block.
    fake.lock().unwrap().revoked = true;
    drop(client);
    assert!(hub.supervisor.restart(&id).await);
    hub.wait_for("far", Status::NeedsAuth).await;
    let state = hub.registry.get(&id).unwrap().state;
    assert_eq!(state.auth.failures, 0);
    assert!(!state.auth.is_blocked());
    assert_eq!(state.next_retry_at, None);
    hub.stop().await;
}

#[tokio::test]
async fn an_answer_with_another_state_stops_the_sign_in() {
    let (base, _fake) = serve(3600).await;
    let config = oauth_server(&base);
    let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
    let sign_ins = SignIns::default();
    let request = SignInRequest::for_server(&config).unwrap();
    let started = sign_ins
        .begin(&config.id, &request, store.clone())
        .await
        .unwrap();
    let (_, location) = browser_get(&started.auth_url).await;
    let mut forged = url::Url::parse(&location.unwrap()).unwrap();
    let code = forged
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    forged
        .query_pairs_mut()
        .clear()
        .append_pair("code", &code)
        .append_pair("state", "not-the-state");
    let (status, _) = browser_get(forged.as_str()).await;
    assert!(status.contains("400"), "{status}");
    let error = started.done.await.unwrap().unwrap_err();
    assert!(error.contains("did not belong to this sign-in"), "{error}");
    assert!(store.list().unwrap().is_empty(), "nothing was stored");
}

/// An error answer counts only with the sign-in's state: another program on
/// this machine that finds the port cannot end a sign-in with words of its
/// own (ADR-0057).
#[tokio::test]
async fn an_error_answer_needs_the_state_too() {
    let (base, _fake) = serve(3600).await;
    let config = oauth_server(&base);
    let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
    let sign_ins = SignIns::default();
    let request = SignInRequest::for_server(&config).unwrap();
    for with_state in [false, true] {
        let started = sign_ins
            .begin(&config.id, &request, store.clone())
            .await
            .unwrap();
        let address = url::Url::parse(&started.auth_url).unwrap();
        let param = |name: &str| {
            address
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
                .unwrap()
        };
        let mut answer = url::Url::parse(&param("redirect_uri")).unwrap();
        answer
            .query_pairs_mut()
            .append_pair("error", "access_denied")
            .append_pair("error_description", "injected words");
        if with_state {
            answer
                .query_pairs_mut()
                .append_pair("state", &param("state"));
        }
        browser_get(answer.as_str()).await;
        let error = started.done.await.unwrap().unwrap_err();
        if with_state {
            assert!(error.contains("(access_denied)"), "{error}");
        } else {
            assert!(error.contains("did not belong to this sign-in"), "{error}");
            assert!(!error.contains("injected"), "{error}");
        }
    }
    assert!(store.list().unwrap().is_empty(), "nothing was stored");
}

#[tokio::test]
async fn a_cancelled_sign_in_ends_without_an_outcome() {
    let (base, _fake) = serve(3600).await;
    let config = oauth_server(&base);
    let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
    let sign_ins = SignIns::default();
    let request = SignInRequest::for_server(&config).unwrap();
    let started = sign_ins.begin(&config.id, &request, store).await.unwrap();
    assert!(sign_ins.cancel(&config.id));
    assert!(started.done.await.is_err(), "no outcome after a cancel");
    assert!(!sign_ins.is_running(&config.id));
}
