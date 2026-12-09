//! The wire contract between the hub and `mcp-hub-bridge` (ADR-0004, ADR-0029).
//!
//! Everything both sides must agree on lives here and nowhere else: where the
//! runtime descriptor is, what the IPC endpoint is called, what the hello line
//! looks like and how the token in it is checked. It deliberately contains no
//! MCP code, so the bridge can depend on it and stay a small binary.

#![forbid(unsafe_code)]

mod descriptor;
mod endpoint;
mod hello;
mod token;

pub use descriptor::{DescriptorError, RuntimeDescriptor, app_local_dir, runtime_dir};
pub use endpoint::{ClientStream, Endpoint, Listener, ServerStream, connect};
pub use hello::{HELLO_MAX_BYTES, HELLO_TIMEOUT, Hello, HelloError, read_hello, write_hello};
pub use token::Token;

/// Tauri identifier; names the per-user app directories (DATA-MODEL.md §1).
pub const APP_IDENTIFIER: &str = "de.miggi92.mcp-hub";

/// Overrides the directory holding `runtime.json`. Used by tests, and by anyone
/// running a second, isolated hub for development. It changes nothing about
/// what a bridge trusts: whoever controls the bridge's environment already
/// controls the bridge.
pub const RUNTIME_DIR_ENV: &str = "MCP_HUB_RUNTIME_DIR";

/// FNV-1a, 64-bit. Not a security primitive: it only has to be stable and
/// well spread, so two profiles on one machine get different endpoint names.
/// Only the Windows pipe name needs it; a Unix socket path is per-user anyway.
#[cfg(any(windows, test))]
pub(crate) fn fnv1a64(input: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_is_stable() {
        // Changing the hash would rename every user's endpoint between
        // versions, and a newer bridge would no longer find an older hub.
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
