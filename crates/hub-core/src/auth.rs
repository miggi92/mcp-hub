//! Telling a login failure from any other (ADR-0017, ADR-0034, BACKEND.md §2
//! "Classifying failures").
//!
//! For an arbitrary stdio server the hub cannot know whether a failure was a
//! wrong password. It looks at where in the start the failure happened, and at
//! the patterns the server's `auth` block declares. What it cannot place is
//! unknown, and the budget in the supervisor treats an unknown failure of a
//! server with credentials as a possible login.

use regex::Regex;
use tokio::sync::watch;

use crate::config::{AuthKind, ServerConfig, Transport};

/// What the person in front of Claude can do about a blocked server, until
/// the UI has a "try again" button (ADR-0034).
pub const TO_TRY_AGAIN: &str = "To try again, fix the credentials in config.json: any change \
     to this server's arguments or environment lifts the block.";

/// How much of a matched line the reason for a block keeps. The line is the
/// server's own, untrusted text.
const REASON_LINE_CHARS: usize = 300;

/// Watches one run of a server for a failed login after its start: its
/// stderr and the error text of calls to it, against its
/// `auth.failurePatterns` (ADR-0038). The first match is kept; the supervisor
/// waits for it and blocks the server.
#[derive(Debug)]
pub struct LoginWatch {
    patterns: Vec<Regex>,
    refused: watch::Sender<Option<String>>,
}

impl Default for LoginWatch {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl LoginWatch {
    pub fn new(patterns: Vec<Regex>) -> Self {
        Self {
            patterns,
            refused: watch::channel(None).0,
        }
    }

    /// Whether there is anything to look for. Without patterns a failed login
    /// during a call cannot be recognised.
    pub fn is_armed(&self) -> bool {
        !self.patterns.is_empty()
    }

    /// Look at text the server sent; `source` says where it came from. True
    /// if a line of it matched a pattern.
    pub fn check(&self, source: &str, text: &str) -> bool {
        if !self.is_armed() {
            return false;
        }
        let Some(line) = text
            .lines()
            .find(|line| self.patterns.iter().any(|p| p.is_match(line)))
        else {
            return false;
        };
        let line: String = line.trim().chars().take(REASON_LINE_CHARS).collect();
        self.refuse(format!(
            "The server reported a failed login in {source}: {line}"
        ));
        true
    }

    /// A failed login the hub recognised by itself, such as a remote server's
    /// 401 on a call: no pattern needed. The first refusal is kept.
    pub fn refuse(&self, reason: String) {
        self.refused.send_if_modified(|refused| {
            if refused.is_some() {
                return false;
            }
            *refused = Some(reason);
            true
        });
    }

    /// The first failed login seen, once there is one.
    pub fn refused(&self) -> watch::Receiver<Option<String>> {
        self.refused.subscribe()
    }
}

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
/// any header or a bearer token.
pub fn has_credentials(config: &ServerConfig) -> bool {
    match &config.transport {
        Transport::Stdio(stdio) => !stdio.env.is_empty(),
        // An OAuth token is not a credential in this sense: the hub never
        // sends a password, so refusing a token locks no account (ADR-0055).
        Transport::Http(http) | Transport::Sse(http) => {
            !http.headers.is_empty() || http.auth.kind == AuthKind::Bearer
        }
    }
}

/// Whether the server signs in with OAuth (ADR-0055).
pub fn signs_in(config: &ServerConfig) -> bool {
    matches!(&config.transport, Transport::Http(http) if http.auth.kind == AuthKind::Oauth)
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
    #[test]
    fn a_login_watch_keeps_the_first_matching_line() {
        let watch =
            super::LoginWatch::new(vec![regex::Regex::new("(?i)logon not possible").unwrap()]);
        let refused = watch.refused();
        assert!(!watch.check("stderr", "starting\nall fine"));
        assert!(refused.borrow().is_none());
        assert!(watch.check(
            "a call's answer",
            "step 1\n  LOGON NOT POSSIBLE: wrong password  \n"
        ));
        assert!(watch.check("stderr", "logon not possible again"));
        let reason = refused.borrow().clone().unwrap();
        assert_eq!(
            reason,
            "The server reported a failed login in a call's answer: LOGON NOT POSSIBLE: wrong password"
        );
        assert!(!super::LoginWatch::default().check("stderr", "logon not possible"));
    }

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
