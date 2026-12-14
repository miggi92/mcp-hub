//! Serving the hub over IPC (BACKEND.md §2 `transport`, ADR-0029).
//!
//! Every accepted connection must open with a valid hello. After that it is an
//! ordinary MCP session against a handler of its own from `connect`, so
//! several bridges — Claude Desktop and Claude Code at once, say — share one
//! set of downstream servers, and each is one connected client (ADR-0044).

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hub_ipc::{Endpoint, Listener, RuntimeDescriptor, ServerStream, Token, read_hello};
use rmcp::ServerHandler;
use rmcp::service::ServiceExt;
use tokio::task::JoinSet;

/// Accept bridges on `listener` until `shutdown` completes, then run
/// `wind_down` with the listener closed but every open session still served —
/// so calls draining under ADR-0022 can still deliver their answers — and
/// only then close the sessions. `connect` makes the handler for each
/// connection whose hello was accepted.
pub async fn serve_ipc<H, C, F, W>(
    mut listener: Listener,
    token: Token,
    connect: C,
    shutdown: F,
    wind_down: W,
) where
    H: ServerHandler,
    C: Fn() -> H + Send + Sync + 'static,
    F: Future<Output = ()>,
    W: Future<Output = ()>,
{
    let connect = Arc::new(connect);
    let mut sessions = JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    sessions.spawn(session(stream, token.clone(), connect.clone()));
                }
                Err(e) => {
                    // A failed accept on one connection is not a reason to
                    // stop serving everyone else.
                    tracing::warn!(error = %e, "accepting a bridge connection failed");
                }
            },
            // Reap finished sessions so the set does not grow for ever.
            Some(_) = sessions.join_next(), if !sessions.is_empty() => {}
        }
    }
    drop(listener);
    wind_down.await;
    sessions.shutdown().await;
}

async fn session<H, C>(stream: ServerStream, token: Token, connect: Arc<C>)
where
    H: ServerHandler,
    C: Fn() -> H,
{
    let (read, write) = tokio::io::split(stream);
    let (read, hello) = match read_hello(read, &token).await {
        Ok(ok) => ok,
        Err(e) => {
            // Logged for the user, never answered: the peer learns nothing.
            tracing::warn!(reason = %e, "refused an IPC connection");
            return;
        }
    };
    tracing::info!(bridge = %hello.bridge, "bridge connected");

    match connect().serve((read, write)).await {
        Ok(running) => {
            let reason = running.waiting().await;
            tracing::info!(?reason, "bridge session ended");
        }
        Err(e) => tracing::warn!(error = %e, "MCP initialisation with a bridge failed"),
    }
}

/// The runtime descriptor for this hub run, removed again when dropped.
///
/// Create it only after the listener is bound (ADR-0026): a descriptor must
/// never advertise an endpoint that does not exist.
pub struct Published {
    dir: PathBuf,
    descriptor: RuntimeDescriptor,
}

impl Published {
    pub fn publish(dir: &Path, endpoint: &Endpoint, token: &Token) -> io::Result<Self> {
        let descriptor = RuntimeDescriptor {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            endpoint: endpoint.clone(),
            token: token.clone(),
        };
        descriptor.write_to(dir)?;
        Ok(Self {
            dir: dir.to_owned(),
            descriptor,
        })
    }

    pub fn path(&self) -> PathBuf {
        RuntimeDescriptor::path_in(&self.dir)
    }
}

impl Drop for Published {
    fn drop(&mut self) {
        if let Err(e) = self.descriptor.remove_from(&self.dir) {
            tracing::warn!(error = %e, "could not remove the runtime descriptor");
        }
    }
}
