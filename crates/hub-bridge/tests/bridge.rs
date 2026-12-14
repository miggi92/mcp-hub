//! The real `mcp-hub-bridge` binary, spawned the way an MCP client spawns it,
//! against a hub served in-process. Each test gets its own runtime directory
//! through `MCP_HUB_RUNTIME_DIR`, so none of them can touch a real hub.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use hub_core::hub::{Published, serve_ipc};
use hub_ipc::{Endpoint, Listener, RUNTIME_DIR_ENV, RuntimeDescriptor, Token};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::serde_json::{Map, Value};
use rmcp::service::{RequestContext, ServiceExt};
use rmcp::transport::TokioChildProcess;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use tokio::sync::oneshot;

const BRIDGE: &str = env!("CARGO_BIN_EXE_mcp-hub-bridge");
const PROMPT: Duration = Duration::from_secs(10);

/// The smallest possible hub surface: one tool that echoes.
#[derive(Clone)]
struct Echo;

impl ServerHandler for Echo {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("test-hub", "0"))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let schema = Map::from_iter([("type".to_owned(), Value::from("object"))]);
        Ok(ListToolsResult::with_all_items(vec![Tool::new(
            "t_echo", "echo", schema,
        )]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let text = request
            .arguments
            .and_then(|a| a.get("text").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
    }
}

fn unique() -> (Endpoint, PathBuf) {
    let id = Token::generate().unwrap();
    let id = id.expose()[..12].to_owned();
    let dir = std::env::temp_dir().join(format!("mcp-hub-bridge-test-{id}"));
    std::fs::create_dir_all(&dir).unwrap();
    #[cfg(windows)]
    let endpoint = Endpoint::from_raw(format!(r"\\.\pipe\mcp-hub-bt-{id}"));
    #[cfg(unix)]
    let endpoint = Endpoint::from_raw(dir.join("hub.sock").to_string_lossy().into_owned());
    (endpoint, dir)
}

/// Serve `Echo` and publish a descriptor for it. Dropping the sender stops it.
fn start_hub(endpoint: &Endpoint, dir: &Path) -> (oneshot::Sender<()>, Published) {
    let token = Token::generate().unwrap();
    let listener = Listener::bind(endpoint).unwrap();
    let published = Published::publish(dir, endpoint, &token).unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(serve_ipc(
        listener,
        token,
        || Echo,
        async {
            let _ = stopped.await;
        },
        async {},
    ));
    (stop, published)
}

fn bridge_command(dir: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(BRIDGE);
    command.env(RUNTIME_DIR_ENV, dir);
    command
}

#[tokio::test]
async fn an_mcp_session_runs_through_the_bridge() {
    let (endpoint, dir) = unique();
    let (_stop, _published) = start_hub(&endpoint, &dir);

    let transport = TokioChildProcess::builder(bridge_command(&dir))
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap()
        .0;
    let client = tokio::time::timeout(PROMPT, ().serve(transport))
        .await
        .expect("handshake through the bridge must not hang")
        .expect("handshake through the bridge");

    let tools = client.peer().list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "t_echo");

    let mut args = Map::new();
    args.insert("text".into(), Value::from("über die Brücke"));
    let result = client
        .peer()
        .call_tool(CallToolRequestParams::new("t_echo").with_arguments(args))
        .await
        .unwrap();
    let text = rmcp::serde_json::to_string(&result.content).unwrap();
    assert!(text.contains("über die Brücke"), "{text}");

    client.cancel().await.unwrap();
}

/// An MCP client ends a stdio server by closing its stdin and waiting for it
/// to exit (MCP lifecycle, "Shutdown"). A named pipe has no half-close, so
/// on Windows the bridge has to hang up itself (ADR-0037).
#[tokio::test]
async fn the_bridge_exits_when_the_client_closes_stdin() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let (endpoint, dir) = unique();
    let (_stop, _published) = start_hub(&endpoint, &dir);
    let mut child = bridge_command(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
        )
        .await
        .unwrap();
    stdin.write_all(b"\n").await.unwrap();
    let mut answer = String::new();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    tokio::time::timeout(PROMPT, stdout.read_line(&mut answer))
        .await
        .expect("the hub answers through the bridge")
        .unwrap();
    assert!(answer.contains(r#""id":1"#), "{answer}");

    drop(stdin);
    let status = tokio::time::timeout(PROMPT, child.wait())
        .await
        .expect("the bridge must exit once the client closed stdin")
        .unwrap();
    assert!(status.success(), "{status}");
}

#[tokio::test]
async fn without_a_hub_the_bridge_says_so_and_fails() {
    let (_endpoint, dir) = unique(); // empty: no descriptor written

    let output = tokio::time::timeout(
        PROMPT,
        bridge_command(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .expect("must not hang")
    .unwrap();

    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "stdout is reserved for JSON-RPC");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not running"), "{stderr}");
}

#[tokio::test]
async fn a_rejected_hello_is_explained_not_swallowed() {
    let (endpoint, dir) = unique();
    let (_stop, published) = start_hub(&endpoint, &dir);
    // Overwrite the descriptor with the right endpoint but another token, as a
    // descriptor left over from an earlier hub run would look.
    drop(published);
    RuntimeDescriptor {
        pid: 1,
        version: "0.0.0-old".into(),
        endpoint: endpoint.clone(),
        token: Token::generate().unwrap(),
    }
    .write_to(&dir)
    .unwrap();

    let mut child = bridge_command(&dir)
        .stdin(Stdio::piped()) // held open: the client is still there
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take();
    let output = tokio::time::timeout(PROMPT, child.wait_with_output())
        .await
        .expect("must not hang")
        .unwrap();
    drop(stdin);

    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("closed the connection without answering"),
        "{stderr}"
    );
    // Enough to find the file that is wrong, and why it may be.
    let path = RuntimeDescriptor::path_in(&dir);
    assert!(stderr.contains(&path.display().to_string()), "{stderr}");
    assert!(stderr.contains("hub pid 1 (version 0.0.0-old)"), "{stderr}");
    assert!(stderr.contains(" s ago"), "{stderr}");
    assert!(stderr.contains("MSIX"), "{stderr}");
}
