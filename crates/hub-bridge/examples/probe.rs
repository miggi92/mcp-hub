//! A minimal MCP client that attaches through `mcp-hub-bridge` exactly the way
//! Claude Desktop does: it spawns the bridge and speaks MCP over its stdio.
//! For checking a running hub by hand (ROADMAP.md M1).
//!
//! ```text
//! cargo run -p hub-bridge --example probe                      # list tools
//! cargo run -p hub-bridge --example probe -- TOOL '{"k":"v"}'  # call one
//! ```
//!
//! The bridge is looked up next to this example's own build output
//! (`target/<profile>/mcp-hub-bridge`), or taken from `MCP_HUB_BRIDGE`.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Instant;

use anyhow::{Context, bail};
use rmcp::model::CallToolRequestParams;
use rmcp::serde_json::{self, Value};
use rmcp::service::ServiceExt;
use rmcp::transport::TokioChildProcess;

fn bridge_path() -> anyhow::Result<PathBuf> {
    if let Some(p) = std::env::var_os("MCP_HUB_BRIDGE") {
        return Ok(p.into());
    }
    // target/<profile>/examples/probe(.exe) → target/<profile>/mcp-hub-bridge(.exe)
    let me = std::env::current_exe()?;
    let profile_dir = me
        .parent()
        .and_then(|examples| examples.parent())
        .context("cannot locate the build directory")?;
    let bridge = profile_dir.join(format!("mcp-hub-bridge{}", std::env::consts::EXE_SUFFIX));
    if !bridge.exists() {
        bail!(
            "{} not found; build it with `cargo build -p hub-bridge`",
            bridge.display()
        );
    }
    Ok(bridge)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let tool = args.next();
    let arguments: Option<serde_json::Map<String, Value>> = match args.next() {
        Some(json) => Some(serde_json::from_str(&json).context("arguments must be a JSON object")?),
        None => None,
    };

    let (transport, _) = TokioChildProcess::builder(tokio::process::Command::new(bridge_path()?))
        .stderr(Stdio::inherit()) // the bridge's own messages, verbatim
        .spawn()
        .context("could not start the bridge")?;
    let client = ().serve(transport).await.context("MCP handshake through the bridge failed")?;

    if let Some(server) = client.peer_info().and_then(|i| i.server_info.clone()) {
        eprintln!("connected to {} {}", server.name, server.version);
    }

    match tool {
        None => {
            let tools = client.peer().list_all_tools().await?;
            println!("{} tool(s):", tools.len());
            for t in tools {
                let description = t
                    .description
                    .as_deref()
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("");
                println!("  {:<48} {description}", t.name);
            }
        }
        Some(name) => {
            let mut params = CallToolRequestParams::new(name.clone());
            if let Some(arguments) = arguments {
                params = params.with_arguments(arguments);
            }
            let started = Instant::now();
            let outcome = client.peer().call_tool(params).await;
            let elapsed = started.elapsed();
            match outcome {
                Ok(result) => {
                    println!(
                        "{name} → isError={} after {:.1}s",
                        result.is_error.unwrap_or(false),
                        elapsed.as_secs_f32()
                    );
                    println!("{}", serde_json::to_string_pretty(&result.content)?);
                }
                Err(e) => println!(
                    "{name} → protocol error after {:.1}s: {e}",
                    elapsed.as_secs_f32()
                ),
            }
        }
    }

    client.cancel().await?;
    Ok(())
}
