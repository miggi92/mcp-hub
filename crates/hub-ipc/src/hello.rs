//! The first line on every IPC connection (ADR-0029).
//!
//! ```text
//! {"type":"hello","bridge":"0.1.0","token":"<64 hex chars>"}\n
//! ```
//!
//! The hub reads it with a byte limit and a time limit, and answers nothing:
//! a valid hello is followed by MCP stdio framing, anything else by a closed
//! connection. Saying *why* would only help whoever is guessing.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::Token;

/// Upper bound for the hello line, newline included. A real one is ~110 bytes.
pub const HELLO_MAX_BYTES: usize = 1024;

/// How long the hub waits for the hello before closing the connection.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

const HELLO_TYPE: &str = "hello";

#[derive(Debug, Serialize, Deserialize)]
pub struct Hello {
    #[serde(rename = "type")]
    kind: String,
    /// Bridge version, for the hub's log when a mismatch needs explaining.
    pub bridge: String,
    token: String,
}

impl Hello {
    pub fn new(bridge_version: &str, token: &Token) -> Self {
        Self {
            kind: HELLO_TYPE.to_owned(),
            bridge: bridge_version.to_owned(),
            token: token.expose().to_owned(),
        }
    }
}

/// Why a hello was refused. For the hub's own log; never sent to the peer.
#[derive(Debug, thiserror::Error)]
pub enum HelloError {
    #[error("no hello within {}s", HELLO_TIMEOUT.as_secs())]
    Timeout,
    #[error("the peer closed the connection before saying hello")]
    Closed,
    #[error("hello longer than {HELLO_MAX_BYTES} bytes")]
    TooLong,
    #[error("hello is not valid JSON of the expected shape: {0}")]
    Malformed(String),
    #[error(
        "hello carried a token from another hub run: the bridge read an older runtime descriptor (ADR-0037)"
    )]
    WrongToken,
    #[error("reading the hello failed: {0}")]
    Io(#[from] std::io::Error),
}

/// Write the hello line. Bridge side.
pub async fn write_hello<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bridge_version: &str,
    token: &Token,
) -> std::io::Result<()> {
    let mut line =
        serde_json::to_vec(&Hello::new(bridge_version, token)).map_err(std::io::Error::other)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

/// Read and check the hello. Hub side.
///
/// Returns the `BufReader` the line was read through, because it may already
/// hold the first bytes of the MCP stream that followed the hello in the same
/// read: the caller must keep reading from it, not from the raw stream.
pub async fn read_hello<R: AsyncRead + Unpin>(
    reader: R,
    expected: &Token,
) -> Result<(BufReader<R>, Hello), HelloError> {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::with_capacity(128);

    // One byte past the limit, so an over-long line is detectable as such.
    let limit = u64::try_from(HELLO_MAX_BYTES + 1).unwrap_or(u64::MAX);
    let read = tokio::time::timeout(
        HELLO_TIMEOUT,
        (&mut reader).take(limit).read_until(b'\n', &mut line),
    )
    .await
    .map_err(|_| HelloError::Timeout)??;

    if read == 0 {
        return Err(HelloError::Closed);
    }
    if line.last() != Some(&b'\n') {
        return Err(if line.len() > HELLO_MAX_BYTES {
            HelloError::TooLong
        } else {
            HelloError::Closed
        });
    }

    let hello: Hello =
        serde_json::from_slice(&line).map_err(|e| HelloError::Malformed(e.to_string()))?;
    if hello.kind != HELLO_TYPE {
        return Err(HelloError::Malformed(format!(
            "type is {:?}, expected {HELLO_TYPE:?}",
            hello.kind
        )));
    }
    if !expected.matches(&hello.token) {
        return Err(HelloError::WrongToken);
    }
    Ok((reader, hello))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, duplex};

    async fn send(bytes: &[u8]) -> Result<(BufReader<tokio::io::DuplexStream>, Hello), HelloError> {
        let token = Token::parse(&"a".repeat(64)).unwrap();
        let (mut client, server) = duplex(4096);
        // Written concurrently, as a real peer would: writing more than the
        // pipe buffer before anyone reads would deadlock the test itself.
        let bytes = bytes.to_vec();
        let writer = tokio::spawn(async move {
            // The reader may stop early (that is the point of the size limit),
            // which closes the pipe under the writer; that error is expected.
            let _ = client.write_all(&bytes).await;
        });
        let result = read_hello(server, &token).await;
        writer.abort();
        result
    }

    #[tokio::test]
    async fn valid_hello_is_accepted_and_keeps_what_followed() {
        let token = Token::parse(&"a".repeat(64)).unwrap();
        let (mut client, server) = duplex(4096);
        write_hello(&mut client, "9.9.9", &token).await.unwrap();
        // MCP traffic sent in the same burst must not be lost.
        client.write_all(b"{\"jsonrpc\":\"2.0\"}\n").await.unwrap();
        drop(client);

        let (mut rest, hello) = read_hello(server, &token).await.unwrap();
        assert_eq!(hello.bridge, "9.9.9");
        let mut after = String::new();
        rest.read_to_string(&mut after).await.unwrap();
        assert_eq!(after, "{\"jsonrpc\":\"2.0\"}\n");
    }

    #[tokio::test]
    async fn wrong_token_is_refused() {
        let line = format!(
            "{{\"type\":\"hello\",\"bridge\":\"x\",\"token\":\"{}\"}}\n",
            "b".repeat(64)
        );
        assert!(matches!(
            send(line.as_bytes()).await,
            Err(HelloError::WrongToken)
        ));
    }

    #[tokio::test]
    async fn oversized_hello_is_refused_without_reading_it_all() {
        let mut line = vec![b' '; 10 * HELLO_MAX_BYTES];
        line.push(b'\n');
        assert!(matches!(send(&line).await, Err(HelloError::TooLong)));
    }

    #[tokio::test]
    async fn garbage_and_eof_are_refused() {
        assert!(matches!(
            send(b"not json\n").await,
            Err(HelloError::Malformed(_))
        ));
        assert!(matches!(send(b"").await, Err(HelloError::Closed)));
        assert!(matches!(
            send(b"{\"type\":\"hel").await,
            Err(HelloError::Closed)
        ));
        let wrong_type = format!(
            "{{\"type\":\"bye\",\"bridge\":\"x\",\"token\":\"{}\"}}\n",
            "a".repeat(64)
        );
        assert!(matches!(
            send(wrong_type.as_bytes()).await,
            Err(HelloError::Malformed(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn silence_times_out() {
        let token = Token::parse(&"a".repeat(64)).unwrap();
        let (_client, server) = duplex(64); // kept open, never written to
        assert!(matches!(
            read_hello(server, &token).await,
            Err(HelloError::Timeout)
        ));
    }
}
