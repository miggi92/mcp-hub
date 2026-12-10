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
use std::time::Duration;

use anyhow::{Context, bail};
use hub_ipc::{RuntimeDescriptor, connect, runtime_dir, write_hello};
use tokio::io::AsyncWriteExt;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// After the client closes stdin, how long the hub has to finish what it is
/// still sending. A named pipe has no half-close, so on Windows the hub cannot
/// see that end by itself; the bridge then hangs up (ADR-0037).
const LINGER: Duration = Duration::from_secs(2);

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

    // Client → hub. When the client closes stdin, pass the end on where the
    // transport can (a Unix socket); a named pipe cannot, see LINGER.
    let mut upstream = tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        let copied = tokio::io::copy(&mut stdin, &mut to_hub).await;
        let _ = to_hub.shutdown().await;
        copied
    });

    // Hub → client, until the hub closes its end, or until the client has
    // gone and the hub has had LINGER to finish.
    let mut stdout = tokio::io::stdout();
    let (received, client_still_there) = {
        let downstream = tokio::io::copy(&mut from_hub, &mut stdout);
        tokio::pin!(downstream);
        tokio::select! {
            received = &mut downstream => (Some(received), !upstream.is_finished()),
            _ = &mut upstream => {
                (tokio::time::timeout(LINGER, &mut downstream).await.ok(), false)
            }
        }
    };
    stdout
        .flush()
        .await
        .context("writing to the client failed")?;
    upstream.abort();
    // None: the client is gone and the hub had nothing more to say. Returning
    // drops the connection, which is how the hub learns the session is over.
    let Some(received) = received else {
        return Ok(());
    };
    let received = received.context("reading from the hub failed")?;

    if received == 0 && client_still_there {
        // The hub hung up without a word while the client was still talking:
        // that is how it refuses a hello (ADR-0029).
        let path = RuntimeDescriptor::path_in(&dir);
        bail!(
            "the hub at {} closed the connection without answering: it does not accept the \
             token in {}, which hub pid {} (version {}) wrote {}. Either that hub has since \
             stopped and another one runs, which a restart of the hub fixes; or this process \
             sees another copy of that file than the hub wrote, because one of them runs \
             inside a packaged Windows app (MSIX, such as the Claude desktop app), which keeps \
             a private copy of what it writes under %LOCALAPPDATA%: start the hub outside that \
             app, and delete the copy from inside it (ADR-0037). This bridge is version \
             {VERSION}",
            descriptor.endpoint,
            path.display(),
            descriptor.pid,
            descriptor.version,
            written(&path),
        );
    }
    Ok(())
}

/// When a file was last written, as "5 min ago"; "at an unknown time" if that
/// cannot be read.
fn written(path: &std::path::Path) -> String {
    let age = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok());
    let Some(age) = age else {
        return "at an unknown time".to_owned();
    };
    let s = age.as_secs();
    match s {
        0..120 => format!("{s} s ago"),
        120..7_200 => format!("{} min ago", s / 60),
        7_200..172_800 => format!("{} h ago", s / 3_600),
        _ => format!("{} days ago", s / 86_400),
    }
}
