//! What changed since the version last run (ADR-0019, DATA-MODEL.md §11).
//!
//! `whats-new.json` is written by the release workflow from the commits and
//! the hand-written `release-notes/<version>.md`, and compiled into the app.
//! A development build carries an empty one.

use semver::Version;
use serde::Deserialize;

/// The `schemaVersion` this build reads.
pub const WHATS_NEW_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsNew {
    pub schema_version: u32,
    #[serde(default)]
    pub releases: Vec<ReleaseNotes>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseNotes {
    pub version: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub highlights: Vec<Highlight>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub fixes: Vec<String>,
}

impl ReleaseNotes {
    /// Whether there is anything to show: highlights, or else features.
    /// Fixes alone are not news (ADR-0019).
    pub fn worth_showing(&self) -> bool {
        !self.highlights.is_empty() || !self.features.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Highlight {
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// `app://<route>` only, checked when the file is built.
    #[serde(default)]
    pub link: Option<String>,
}

impl WhatsNew {
    /// The file as compiled in. One that cannot be read shows nothing: a
    /// broken release note must not break the app.
    pub fn parse(text: &str) -> Self {
        match serde_json::from_str::<WhatsNew>(text) {
            Ok(w) if w.schema_version <= WHATS_NEW_SCHEMA_VERSION => w,
            Ok(w) => {
                tracing::warn!(
                    schema = w.schema_version,
                    "whats-new.json is newer than this build reads"
                );
                Self::default()
            }
            Err(e) => {
                tracing::warn!(error = %e, "whats-new.json cannot be read");
                Self::default()
            }
        }
    }

    /// Every release worth showing, newest first.
    pub fn all(&self) -> Vec<&ReleaseNotes> {
        let mut all: Vec<&ReleaseNotes> = self
            .releases
            .iter()
            .filter(|r| r.worth_showing() && Version::parse(&r.version).is_ok())
            .collect();
        all.sort_by(|a, b| {
            Version::parse(&b.version)
                .ok()
                .cmp(&Version::parse(&a.version).ok())
        });
        all
    }

    /// The releases crossed since `last_seen`, up to `current`, newest
    /// first. No `last_seen`: nothing, since a fresh install has crossed
    /// nothing.
    pub fn since(&self, last_seen: Option<&str>, current: &str) -> Vec<&ReleaseNotes> {
        let (Some(seen), Ok(current)) = (
            last_seen.and_then(|v| Version::parse(v).ok()),
            Version::parse(current),
        ) else {
            return Vec::new();
        };
        self.all()
            .into_iter()
            .filter(|r| Version::parse(&r.version).is_ok_and(|v| v > seen && v <= current))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{
      "schemaVersion": 1,
      "releases": [
        { "version": "0.3.0", "date": "2027-01-10",
          "highlights": [{ "title": "Sign in to remote servers", "body": "OAuth.", "link": "app://servers" }],
          "features": ["oauth"], "fixes": [] },
        { "version": "0.2.1", "features": [], "fixes": ["a fix only"] },
        { "version": "0.2.0", "features": ["updates itself"], "fixes": ["x"] },
        { "version": "0.1.0", "features": ["first"] }
      ]
    }"#;

    #[test]
    fn every_release_crossed_is_shown_and_fixes_alone_are_not_news() {
        let notes = WhatsNew::parse(FILE);
        let crossed: Vec<&str> = notes
            .since(Some("0.1.0"), "0.3.0")
            .iter()
            .map(|r| r.version.as_str())
            .collect();
        assert_eq!(crossed, ["0.3.0", "0.2.0"]);
        assert!(notes.since(Some("0.3.0"), "0.3.0").is_empty());
        assert!(notes.since(None, "0.3.0").is_empty(), "a fresh install");
        assert_eq!(
            notes.since(Some("0.1.0"), "0.2.0").len(),
            1,
            "nothing newer than the running version"
        );
        assert_eq!(notes.all().len(), 3);
    }

    #[test]
    fn a_broken_or_newer_file_shows_nothing() {
        assert!(WhatsNew::parse("not json").all().is_empty());
        assert!(
            WhatsNew::parse(
                r#"{"schemaVersion": 99, "releases": [{"version": "1.0.0", "features": ["x"]}]}"#
            )
            .all()
            .is_empty()
        );
        assert!(
            WhatsNew::parse(r#"{"schemaVersion": 1, "releases": []}"#)
                .all()
                .is_empty()
        );
    }
}
