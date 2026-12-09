//! The local IPC endpoint: a named pipe on Windows, a Unix domain socket
//! elsewhere (BACKEND.md §2 `transport`, ADR-0029).

use std::fmt;
use std::io;

/// Where the hub listens and the bridge connects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint(String);

impl Endpoint {
    /// Use an explicit name or path. For tests and for the descriptor, which
    /// stores the endpoint the hub actually bound.
    pub fn from_raw(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The endpoint for the current user, derived as ADR-0029 describes.
    pub fn for_current_user() -> io::Result<Self> {
        platform::default_endpoint()
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub use platform::{ClientStream, Listener, ServerStream, connect};

#[cfg(windows)]
mod platform {
    use std::io;
    use std::time::Duration;

    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    use super::Endpoint;
    use crate::fnv1a64;

    pub type ServerStream = NamedPipeServer;
    pub type ClientStream = NamedPipeClient;

    // winerror.h; named here rather than pulling in a Windows bindings crate.
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_PIPE_BUSY: i32 = 231;

    pub(super) fn default_endpoint() -> io::Result<Endpoint> {
        let profile = dirs::data_local_dir().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "no local app data directory")
        })?;
        let key = profile.to_string_lossy().to_lowercase();
        Ok(Endpoint(format!(
            r"\\.\pipe\mcp-hub.{:016x}",
            fnv1a64(key.as_bytes())
        )))
    }

    /// Accepts bridge connections. Creating it is also the single-instance
    /// lock (ADR-0026): the first instance of a pipe name can exist only once.
    pub struct Listener {
        endpoint: Endpoint,
        next: NamedPipeServer,
    }

    impl Listener {
        pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
            let next = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(endpoint.as_str())
                .map_err(|e| match e.raw_os_error() {
                    Some(ERROR_ACCESS_DENIED) => io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!(
                            "{endpoint} already exists: another mcp-hub is running, \
                             or something else took the name"
                        ),
                    ),
                    _ => e,
                })?;
            Ok(Self {
                endpoint: endpoint.clone(),
                next,
            })
        }

        pub fn endpoint(&self) -> &Endpoint {
            &self.endpoint
        }

        /// Wait for the next bridge. A new instance is created before the
        /// connected one is handed out, so there is never a moment in which a
        /// connecting bridge finds no pipe.
        pub async fn accept(&mut self) -> io::Result<ServerStream> {
            self.next.connect().await?;
            let fresh = ServerOptions::new()
                .reject_remote_clients(true)
                .create(self.endpoint.as_str())?;
            Ok(std::mem::replace(&mut self.next, fresh))
        }
    }

    /// Connect to a running hub. Retries briefly while every pipe instance is
    /// busy; fails at once when there is no pipe at all.
    pub async fn connect(endpoint: &Endpoint) -> io::Result<ClientStream> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            match ClientOptions::new().open(endpoint.as_str()) {
                Ok(client) => return Ok(client),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(e);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("no hub is listening on {endpoint}"),
                    ));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use tokio::net::{UnixListener, UnixStream};

    use super::Endpoint;

    pub type ServerStream = UnixStream;
    pub type ClientStream = UnixStream;

    pub(super) fn default_endpoint() -> io::Result<Endpoint> {
        let dir = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => crate::app_local_dir()?,
        };
        Ok(Endpoint(
            dir.join("mcp-hub.sock").to_string_lossy().into_owned(),
        ))
    }

    pub struct Listener {
        endpoint: Endpoint,
        inner: UnixListener,
    }

    impl Listener {
        pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
            let path = PathBuf::from(endpoint.as_str());
            let inner = match UnixListener::bind(&path) {
                Ok(listener) => listener,
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                    // A socket file survives a crash. It is stale exactly when
                    // nobody answers on it; then, and only then, replace it.
                    if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!("{endpoint} is in use: another mcp-hub is running"),
                        ));
                    }
                    std::fs::remove_file(&path)?;
                    UnixListener::bind(&path)?
                }
                Err(e) => return Err(e),
            };
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self {
                endpoint: endpoint.clone(),
                inner,
            })
        }

        pub fn endpoint(&self) -> &Endpoint {
            &self.endpoint
        }

        pub async fn accept(&mut self) -> io::Result<ServerStream> {
            let (stream, _addr) = self.inner.accept().await?;
            Ok(stream)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.endpoint.as_str());
        }
    }

    pub async fn connect(endpoint: &Endpoint) -> io::Result<ClientStream> {
        UnixStream::connect(endpoint.as_str()).await.map_err(|e| {
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no hub is listening on {endpoint}"),
                )
            } else {
                e
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn unique_endpoint() -> Endpoint {
        let n = crate::Token::generate().unwrap();
        let id = &n.expose()[..12];
        #[cfg(windows)]
        return Endpoint::from_raw(format!(r"\\.\pipe\mcp-hub-test-{id}"));
        #[cfg(unix)]
        return Endpoint::from_raw(
            std::env::temp_dir()
                .join(format!("mcp-hub-test-{id}.sock"))
                .to_string_lossy()
                .into_owned(),
        );
    }

    #[test]
    fn default_endpoint_is_stable() {
        let a = Endpoint::for_current_user().unwrap();
        let b = Endpoint::for_current_user().unwrap();
        assert_eq!(a, b);
        assert!(a.as_str().contains("mcp-hub"));
    }

    #[tokio::test]
    async fn bytes_flow_both_ways() {
        let endpoint = unique_endpoint();
        let mut listener = Listener::bind(&endpoint).unwrap();

        let server = tokio::spawn(async move {
            let mut s = listener.accept().await.unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).await.unwrap();
            s.write_all(b"pong").await.unwrap();
            buf
        });

        let mut c = connect(&endpoint).await.unwrap();
        c.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        c.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"pong");
        assert_eq!(&server.await.unwrap(), b"ping");
    }

    #[tokio::test]
    async fn a_second_listener_on_the_same_endpoint_is_refused() {
        // ADR-0026: binding the endpoint is the single-instance lock.
        let endpoint = unique_endpoint();
        let _first = Listener::bind(&endpoint).unwrap();
        let second = Listener::bind(&endpoint);
        assert_eq!(
            second.err().map(|e| e.kind()),
            Some(std::io::ErrorKind::AddrInUse)
        );
    }

    #[tokio::test]
    async fn connecting_to_nothing_says_so() {
        let err = connect(&unique_endpoint()).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }
}
