//! The M1 proxy spike: one downstream stdio server behind the hub, served to
//! `mcp-hub-bridge` over IPC. Headless, no config, nothing persisted but the
//! runtime descriptor (`.agents/ROADMAP.md` M1).
//!
//! ```text
//! cargo run -p hub-core --example spike -- [--alias NAME] [--timeout-ms N] -- PROGRAM [ARGS...]
//! ```
//!
//! PROGRAM is resolved by the hub (a bare name on PATH, or an absolute path)
//! and started with ARGS as argv, no shell. On Windows `npx` works through its
//! npm shim; other batch files are refused (ADR-0030).
//! Stop with Ctrl-C; the descriptor is removed and the downstream shut down.

use std::ffi::OsString;
use std::time::Duration;

use anyhow::{Context, bail};
use hub_core::downstream::{Downstream, StdioSpec};
use hub_core::hub::{Published, serve_ipc};
use hub_core::proxy::{DEFAULT_CALL_TIMEOUT, HubProxy, ProxyOptions};
use hub_ipc::{Endpoint, Listener, Token, app_local_dir, runtime_dir};

struct Args {
    alias: String,
    call_timeout: Duration,
    program: String,
    args: Vec<OsString>,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut alias = "everything".to_owned();
    let mut call_timeout = DEFAULT_CALL_TIMEOUT;
    let mut rest = std::env::args_os().skip(1);
    loop {
        let Some(arg) = rest.next() else {
            bail!("missing `-- PROGRAM [ARGS...]`");
        };
        match arg.to_str() {
            Some("--") => break,
            Some("--alias") => {
                alias = rest
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .context("--alias needs a value")?;
            }
            Some("--timeout-ms") => {
                let ms: u64 = rest
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .context("--timeout-ms needs a value")?
                    .parse()
                    .context("--timeout-ms must be a number")?;
                call_timeout = Duration::from_millis(ms);
            }
            _ => bail!("unexpected argument {arg:?}; the downstream command goes after `--`"),
        }
    }
    let program = rest
        .next()
        .context("missing PROGRAM after `--`")?
        .into_string()
        .map_err(|p| anyhow::anyhow!("PROGRAM {p:?} is not valid Unicode"))?;
    Ok(Args {
        alias,
        call_timeout,
        program,
        args: rest.collect(),
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,downstream.stderr=debug".into()),
        )
        .init();

    let args = parse_args()?;
    let spec = StdioSpec {
        cwd: Some(app_local_dir()?.join("servers").join(&args.alias)),
        alias: args.alias,
        command: args.program,
        args: args.args,
        env: vec![],
    };

    let downstream = Downstream::start(&spec).await?;
    let proxy = HubProxy::new(
        &downstream,
        ProxyOptions {
            call_timeout: args.call_timeout,
        },
    )
    .await?;

    // Bind first, publish second (ADR-0026).
    let endpoint = Endpoint::for_current_user()?;
    let listener = Listener::bind(&endpoint)?;
    let token = Token::generate().context("no randomness for the bridge token")?;
    let published = Published::publish(&runtime_dir()?, &endpoint, &token)?;

    eprintln!();
    eprintln!(
        "  mcp-hub spike is serving {} tool(s) from {:?}",
        proxy.exposed_tools().len(),
        spec.alias
    );
    eprintln!("  endpoint    {endpoint}");
    eprintln!("  descriptor  {}", published.path().display());
    eprintln!("  attach      point your MCP client at the mcp-hub-bridge binary (no arguments)");
    eprintln!("  stop        Ctrl-C");
    eprintln!();

    serve_ipc(listener, token, proxy, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await;

    tracing::info!("shutting down");
    drop(published);
    downstream.shutdown().await;
    Ok(())
}
