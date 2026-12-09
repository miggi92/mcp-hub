//! `mcp-hub-bridge` — the stdio binary an MCP client spawns (ADR-0004).
//!
//! It reads the running hub's runtime descriptor, connects to the local IPC
//! endpoint, says hello with the per-run token (ADR-0029) and then copies
//! bytes in both directions. It holds no configuration and no secrets of its
//! own, and understands nothing of MCP: stdout carries only what the hub sent.
//!
//! Everything it has to say for itself goes to stderr, which MCP clients show
//! in their server log.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use anyhow::{Context, bail};
use hub_ipc::{RuntimeDescriptor, connect, runtime_dir, write_hello};
use tokio::io::AsyncWriteExt;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("mcp-hub-bridge {VERSION}");
        return ExitCode::SUCCESS;
    }

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("mcp-hub-bridge: could not start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let outcome = runtime.block_on(run());
    // tokio reads stdin on a blocking thread that cannot be interrupted; a
    // normal runtime drop would wait on it for as long as the client keeps
    // stdin open. Nothing is left to do, so do not wait.
    runtime.shutdown_background();

    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mcp-hub-bridge: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let dir = runtime_dir().context("cannot locate the hub's runtime directory")?;
    // The error already says "mcp-hub is not running" when the file is missing.
    let descriptor = RuntimeDescriptor::read_from(&dir)?;

    let stream = connect(&descriptor.endpoint).await.with_context(|| {
        format!(
            "the runtime descriptor names {} (hub pid {}), but connecting failed; \
             if the hub is not running, the descriptor is left over from a crash \
             and starting the hub will replace it",
            descriptor.endpoint, descriptor.pid
        )
    })?;
    let (mut from_hub, mut to_hub) = tokio::io::split(stream);
    write_hello(&mut to_hub, VERSION, &descriptor.token)
        .await
        .context("sending the hello to the hub failed")?;

    // Client → hub. When the client closes stdin, pass the end on, so the hub
    // ends the session and the other direction finishes too.
    let upstream = tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        let copied = tokio::io::copy(&mut stdin, &mut to_hub).await;
        let _ = to_hub.shutdown().await;
        copied
    });

    // Hub → client, until the hub closes its end.
    let mut stdout = tokio::io::stdout();
    let received = tokio::io::copy(&mut from_hub, &mut stdout)
        .await
        .context("reading from the hub failed")?;
    stdout
        .flush()
        .await
        .context("writing to the client failed")?;

    let client_still_there = !upstream.is_finished();
    upstream.abort();

    if received == 0 && client_still_there {
        // The hub hung up without a word while the client was still talking:
        // that is how it refuses a hello (ADR-0029).
        bail!(
            "the hub at {} closed the connection without answering. Usually this means \
             the runtime descriptor is stale (restart the hub), or this bridge ({VERSION}) \
             and the hub ({}) are different versions",
            descriptor.endpoint,
            descriptor.version
        );
    }
    Ok(())
}
