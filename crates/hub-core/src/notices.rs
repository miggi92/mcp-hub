//! What the app tells the person with a desktop notification, and when
//! (ADR-0062). The shell sends them; this decides which state changes are
//! worth one and what it says.
//!
//! A notification names a server by its alias, or a version, and nothing
//! else: never the reason of a block or anything a downstream server wrote,
//! which is untrusted text in something that looks like the system speaking.

use std::collections::HashMap;

use crate::config::NotificationSettings;
use crate::ids::ServerId;
use crate::registry::Status;

/// A change worth a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Notice {
    /// A server was blocked after a failed login.
    LoginBlocked,
    /// A server waits for the person to sign in.
    SignInNeeded,
}

impl Notice {
    /// Whether the person wants this kind.
    pub fn wanted(self, settings: &NotificationSettings) -> bool {
        match self {
            Self::LoginBlocked => settings.login_blocked,
            Self::SignInNeeded => settings.sign_in_needed,
        }
    }
}

/// The states the shell has seen, so only a change is notified. A server's
/// first known state, the one it had when the app began to follow the hub
/// or when it was added, is never one.
#[derive(Debug, Default)]
pub struct Watch {
    known: HashMap<ServerId, Status>,
}

impl Watch {
    /// Take `status` as known, notifying nothing.
    pub fn seed(&mut self, id: &ServerId, status: Status) {
        self.known.insert(id.clone(), status);
    }

    /// `id` moved to `status`: the notice it is worth, if any.
    pub fn changed(&mut self, id: &ServerId, status: Status) -> Option<Notice> {
        let before = self.known.insert(id.clone(), status)?;
        if before == status {
            return None;
        }
        match status {
            // Enabling a server that was blocked before brings the block
            // back; no login failed.
            Status::AuthBlocked if before != Status::Disabled => Some(Notice::LoginBlocked),
            Status::NeedsAuth => Some(Notice::SignInNeeded),
            _ => None,
        }
    }

    /// `id` was removed.
    pub fn forget(&mut self, id: &ServerId) {
        self.known.remove(id);
    }
}

/// The title and text of a notification about `aliases`, which hold at least
/// one; changes that came together are told together.
pub fn text(notice: Notice, aliases: &[String]) -> (String, String) {
    let first = aliases.first().map_or("A server", String::as_str);
    let others = aliases.len().saturating_sub(1);
    let who = match others {
        0 => first.to_owned(),
        1 => format!("{first} and 1 other server"),
        n => format!("{first} and {n} other servers"),
    };
    let one = others == 0;
    match notice {
        Notice::LoginBlocked => (
            if one {
                "A server was blocked after a failed login".to_owned()
            } else {
                "Servers were blocked after a failed login".to_owned()
            },
            format!(
                "{who} {} blocked, so Claude cannot use {} tools. Open mcp-hub to check the password before trying again.",
                if one { "is" } else { "are" },
                if one { "its" } else { "their" },
            ),
        ),
        Notice::SignInNeeded => (
            if one {
                "A server needs you to sign in".to_owned()
            } else {
                "Servers need you to sign in".to_owned()
            },
            format!(
                "{who} {} for you to sign in. Open mcp-hub and choose Sign in.",
                if one { "waits" } else { "wait" },
            ),
        ),
    }
}

/// The title and text of a notification about a new version.
pub fn update_text(version: &str) -> (String, String) {
    (
        format!("mcp-hub {version} is available"),
        "Open mcp-hub to see what is new and install it.".to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> ServerId {
        ServerId::generate().unwrap()
    }

    #[test]
    fn a_first_known_state_is_never_notified() {
        let mut watch = Watch::default();
        let (a, b) = (id(), id());
        watch.seed(&a, Status::AuthBlocked);
        assert_eq!(watch.changed(&a, Status::AuthBlocked), None);
        // A server added while the app runs: its first state is known.
        assert_eq!(watch.changed(&b, Status::NeedsAuth), None);
    }

    #[test]
    fn a_block_and_a_sign_in_are_notified_when_they_happen() {
        let mut watch = Watch::default();
        let server = id();
        watch.seed(&server, Status::Starting);
        assert_eq!(
            watch.changed(&server, Status::AuthBlocked),
            Some(Notice::LoginBlocked)
        );
        assert_eq!(watch.changed(&server, Status::AuthBlocked), None);
        assert_eq!(watch.changed(&server, Status::Stopped), None);
        assert_eq!(
            watch.changed(&server, Status::NeedsAuth),
            Some(Notice::SignInNeeded)
        );
        assert_eq!(watch.changed(&server, Status::Ready), None);
    }

    #[test]
    fn enabling_a_blocked_server_again_is_no_new_block() {
        let mut watch = Watch::default();
        let server = id();
        watch.seed(&server, Status::Disabled);
        assert_eq!(watch.changed(&server, Status::AuthBlocked), None);
    }

    #[test]
    fn a_removed_server_starts_afresh() {
        let mut watch = Watch::default();
        let server = id();
        watch.seed(&server, Status::Ready);
        watch.forget(&server);
        assert_eq!(watch.changed(&server, Status::AuthBlocked), None);
    }

    #[test]
    fn the_text_names_the_servers_and_nothing_else() {
        let one = text(Notice::LoginBlocked, &["sap-notes".into()]);
        assert_eq!(one.0, "A server was blocked after a failed login");
        assert!(one.1.starts_with("sap-notes is blocked"), "{}", one.1);

        let three = text(
            Notice::LoginBlocked,
            &[
                "sap-notes".into(),
                "sap-apihub".into(),
                "sap-roadmap".into(),
            ],
        );
        assert_eq!(three.0, "Servers were blocked after a failed login");
        assert!(
            three
                .1
                .starts_with("sap-notes and 2 other servers are blocked"),
            "{}",
            three.1
        );

        let two = text(Notice::SignInNeeded, &["github".into(), "linear".into()]);
        assert!(
            two.1.starts_with("github and 1 other server wait"),
            "{}",
            two.1
        );
        assert_eq!(update_text("0.2.0").0, "mcp-hub 0.2.0 is available");
    }

    #[test]
    fn each_kind_follows_its_setting() {
        let mut settings = NotificationSettings::default();
        assert!(Notice::LoginBlocked.wanted(&settings));
        assert!(Notice::SignInNeeded.wanted(&settings));
        settings.login_blocked = false;
        assert!(!Notice::LoginBlocked.wanted(&settings));
        assert!(Notice::SignInNeeded.wanted(&settings));
    }
}
