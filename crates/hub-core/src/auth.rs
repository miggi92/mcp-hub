//! Telling a login failure from any other (ADR-0017, ADR-0034, BACKEND.md §2
//! "Classifying failures").
//!
//! For an arbitrary stdio server the hub cannot know whether a failure was a
//! wrong password. It looks at where in the start the failure happened, and at
//! the patterns the server's `auth` block declares. What it cannot place is
//! unknown, and the budget in the supervisor treats an unknown failure of a
//! server with credentials as a possible login.

use regex::Regex;

use crate::config::{AuthKind, ServerConfig, Transport};

/// What the person in front of Claude can do about a blocked server, until
/// the UI has a "try again" button (ADR-0034).
pub const TO_TRY_AGAIN: &str = "To try again, fix the credentials in config.json: any change \
     to this server's command, arguments or environment lifts the block.";

/// Where in a server's life a failure happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Before the process ran: resolving the program, spawning it, its working
    /// directory. No credential was used.
    Launch,
    /// The process ran but the server never became ready: it exited, the
    /// handshake failed or timed out, or listing failed.
    Startup,
    /// The server was ready, then crashed or stopped answering.
    Running,
}

/// What a failure was, as far as the hub can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Not a login: back off and retry.
    Transport,
    /// A login failure: block, never retry automatically.
    Auth,
    /// Could be either.
    Unknown,
}

/// Whether a server is configured with anything that may be a credential
/// (ADR-0034): any environment value, literal or secret; for a remote server
/// any header or an `auth` block.
pub fn has_credentials(config: &ServerConfig) -> bool {
    match &config.transport {
        Transport::Stdio(stdio) => !stdio.env.is_empty(),
        Transport::Http(http) | Transport::Sse(http) => {
            !http.headers.is_empty() || http.auth.kind != AuthKind::None
        }
    }
}

/// The server's login-failure patterns, compiled. Validation already refused
/// a pattern that does not compile; one that slips through is skipped.
pub fn failure_patterns(config: &ServerConfig) -> Vec<Regex> {
    config
        .auth
        .iter()
        .flat_map(|auth| auth.failure_patterns.iter())
        .filter_map(|pattern| Regex::new(pattern).ok())
        .collect()
}

/// Classify one failure from where it happened, its message, and what the
/// server wrote to stderr during the run that failed.
pub fn classify(stage: Stage, message: &str, stderr: &[String], patterns: &[Regex]) -> Class {
    if stage == Stage::Launch {
        return Class::Transport;
    }
    let matches = |text: &str| patterns.iter().any(|p| p.is_match(text));
    if matches(message) || stderr.iter().any(|line| matches(line)) {
        return Class::Auth;
    }
    match stage {
        Stage::Startup => Class::Unknown,
        Stage::Launch | Stage::Running => Class::Transport,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterns() -> Vec<Regex> {
        vec![Regex::new("(?i)logon not possible").unwrap()]
    }

    #[test]
    fn nothing_before_the_process_ran_is_a_login() {
        let stderr = ["logon not possible".to_owned()];
        assert_eq!(
            classify(Stage::Launch, "logon not possible", &stderr, &patterns()),
            Class::Transport
        );
    }

    #[test]
    fn a_pattern_in_stderr_or_the_message_is_a_login() {
        let stderr = ["E: Logon NOT possible (wrong password)".to_owned()];
        assert_eq!(
            classify(Stage::Startup, "handshake failed", &stderr, &patterns()),
            Class::Auth
        );
        assert_eq!(
            classify(Stage::Running, "logon not possible", &[], &patterns()),
            Class::Auth
        );
    }

    #[test]
    fn without_a_match_startup_is_unknown_and_running_is_transport() {
        let stderr = ["Error: cannot find module 'x'".to_owned()];
        assert_eq!(
            classify(Stage::Startup, "connection closed", &stderr, &patterns()),
            Class::Unknown
        );
        assert_eq!(
            classify(Stage::Running, "connection closed", &stderr, &patterns()),
            Class::Transport
        );
        assert_eq!(
            classify(Stage::Startup, "connection closed", &stderr, &[]),
            Class::Unknown
        );
    }
}
