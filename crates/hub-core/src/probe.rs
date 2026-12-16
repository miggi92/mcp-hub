//! Credential-free reachability probes (ADR-0016, ADR-0034, BACKEND.md §2
//! "Reachability probe").
//!
//! A probe answers one question: does something answer at the server's
//! endpoint, from here, right now? It never sends a credential, never trusts
//! what it receives, and is short. That is what makes it safe to repeat for as
//! long as a server stays `Unreachable`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{self, CryptoProvider};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, SignatureScheme};

use crate::config::{ProbeKind, ServerConfig, Transport};

/// Longest status line the `http` probe reads; anything longer is not HTTP.
const STATUS_LINE_MAX: usize = 256;

/// What a probe checks, resolved from a server's configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeTarget {
    Tcp { host: String, port: u16 },
    Tls { host: String, port: u16 },
    Http { url: url::Url },
}

impl std::fmt::Display for ProbeTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tcp { host, port } => write!(f, "tcp {host}:{port}"),
            Self::Tls { host, port } => write!(f, "tls {host}:{port}"),
            // Shown to the user and the model: no user info, query or fragment.
            Self::Http { url } => {
                let mut shown = url.clone();
                let _ = shown.set_username("");
                let _ = shown.set_password(None);
                shown.set_query(None);
                shown.set_fragment(None);
                write!(f, "http {shown}")
            }
        }
    }
}

/// The probe a server declares, or `None` when it has none: the probe is then
/// skipped, which is not a pass (ADR-0016). Inferring one from a remote
/// transport's URL arrives with remote servers (ADR-0034).
pub fn target_for(config: &ServerConfig) -> Option<ProbeTarget> {
    let Some(probe) = config.reachability.as_ref().and_then(|r| r.probe.as_ref()) else {
        // A remote server's own URL is the target (ADR-0016). The probe sends
        // a bare HEAD there: no headers, so no credential.
        return match &config.transport {
            Transport::Http(http) | Transport::Sse(http) => url::Url::parse(&http.url)
                .ok()
                .filter(|url| matches!(url.scheme(), "http" | "https"))
                .map(|url| ProbeTarget::Http { url }),
            Transport::Stdio(_) => None,
        };
    };
    let host = || probe.host.clone().filter(|h| !h.trim().is_empty());
    match probe.kind {
        ProbeKind::None => None,
        ProbeKind::Tcp => Some(ProbeTarget::Tcp {
            host: host()?,
            port: probe.port?,
        }),
        ProbeKind::Tls => Some(ProbeTarget::Tls {
            host: host()?,
            port: probe.port?,
        }),
        ProbeKind::Http => {
            let url = url::Url::parse(probe.url.as_deref()?).ok()?;
            matches!(url.scheme(), "http" | "https").then_some(ProbeTarget::Http { url })
        }
    }
}

/// Run one probe, bounded by `timeout`. `Ok` carries how long it took.
pub async fn probe(target: &ProbeTarget, timeout: Duration) -> Result<Duration, String> {
    let started = Instant::now();
    match tokio::time::timeout(timeout, run(target)).await {
        Ok(Ok(())) => Ok(started.elapsed()),
        Ok(Err(why)) => Err(why),
        Err(_) => Err(format!("no answer within {} ms", timeout.as_millis())),
    }
}

async fn run(target: &ProbeTarget) -> Result<(), String> {
    match target {
        ProbeTarget::Tcp { host, port } => connect(host, *port).await.map(drop),
        ProbeTarget::Tls { host, port } => {
            let tcp = connect(host, *port).await?;
            handshake(host, tcp).await.map(drop)
        }
        ProbeTarget::Http { url } => {
            let host = url.host_str().ok_or("the URL has no host")?;
            let port = url.port_or_known_default().ok_or("the URL has no port")?;
            let tcp = connect(host, port).await?;
            if url.scheme() == "https" {
                head(url, handshake(host, tcp).await?).await
            } else {
                head(url, tcp).await
            }
        }
    }
}

async fn connect(host: &str, port: u16) -> Result<TcpStream, String> {
    TcpStream::connect((host, port))
        .await
        .map_err(|e| format!("could not connect: {e}"))
}

/// A TLS handshake that checks no certificate. The probe sends nothing over
/// the connection but `HEAD /` and the host's name, and believes nothing it
/// receives; a certificate the hub would reject still proves the host is
/// there (ADR-0034, ADR-0057).
async fn handshake(
    host: &str,
    tcp: TcpStream,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, String> {
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| format!("{host:?} is not a host name TLS can use"))?;
    // Deprecated for lacking post-quantum key exchange, which protects the
    // secrecy of traffic. The probe sends nothing worth keeping secret, and
    // ring builds where aws-lc-rs needs cmake and NASM.
    #[allow(deprecated)]
    let provider = Arc::new(crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS is not available: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|e| format!("answered, but not with TLS: {e}"))
}

/// Send one `HEAD` without credentials, cookies or anything else, and read
/// the status line. Any status is reachability, `401` and `403` included.
async fn head<S: AsyncRead + AsyncWrite + Unpin>(
    url: &url::Url,
    mut stream: S,
) -> Result<(), String> {
    let host = url.host_str().unwrap_or_default();
    let host = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    // The root, never the configured path: the certificate is not checked,
    // and a hosted endpoint may carry its key in the path (ADR-0057).
    let request = format!(
        "HEAD / HTTP/1.1\r\nHost: {host}\r\nUser-Agent: mcp-hub-probe\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("the connection closed: {e}"))?;
    let mut line = Vec::with_capacity(32);
    let mut byte = [0u8; 1];
    while line.len() < STATUS_LINE_MAX {
        match stream.read(&mut byte).await {
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => line.push(byte[0]),
            Err(e) => return Err(format!("the connection closed: {e}")),
        }
    }
    let line = String::from_utf8_lossy(&line);
    let mut parts = line.split_whitespace();
    let is_http = parts.next().is_some_and(|v| v.starts_with("HTTP/"))
        && parts
            .next()
            .is_some_and(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()));
    if is_http {
        Ok(())
    } else {
        Err("answered, but not with HTTP".to_owned())
    }
}

/// Accepts every certificate, and checks only that the handshake's
/// signatures are well-formed, so the handshake completes as it would.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_http_targets_carry_no_credentials() {
        let target = ProbeTarget::Http {
            url: url::Url::parse("https://user:pw@host.example:8443/mcp?token=x#f").unwrap(),
        };
        assert_eq!(target.to_string(), "http https://host.example:8443/mcp");
    }

    #[tokio::test]
    async fn a_closed_port_is_unreachable() {
        // Bind, note the port, close: nothing listens there now.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let target = ProbeTarget::Tcp {
            host: "127.0.0.1".into(),
            port,
        };
        assert!(probe(&target, Duration::from_secs(5)).await.is_err());
    }
}
