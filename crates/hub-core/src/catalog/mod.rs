//! The catalog (CATALOG.md, ADR-0011, ADR-0012, ADR-0047): entries are
//! templates, rendered strictly into a server's configuration.
//!
//! The bundled catalog is `catalog/` of the repository as of the build,
//! under the official source's id; [`sources`] adds the fetched ones
//! (ADR-0049). Each entry is checked against its index's `entryHash`, its `schemaVersion` and
//! `minAppVersion`, and its own rules; one that fails is skipped and counted,
//! never fatal.

pub(crate) mod install;
pub mod local;
mod render;
pub mod save_as;
pub mod sources;
mod template;
pub mod update;

use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use install::AccountUse;
pub use local::{LOCAL, LocalTemplates};
pub use render::{
    Rendered, RenderedTransport, RenderedValue, has_bearer_prefix, next_free_alias, render,
    render_keeping,
};
pub use sources::{CatalogFrom, OFFICIAL_KEY, SourceStatus, Sources, verify};
/// The `schemaVersion` of an index this build understands. An entry has its
/// own, [`CATALOG_SCHEMA_VERSION`]; the index stays at 1 (ADR-0068).
pub const INDEX_SCHEMA_VERSION: u32 = 1;

pub use template::{
    CATALOG_SCHEMA_VERSION, Instancing, ParamType, Parameter, Requires, Runtime, Template,
    TemplateAccount, TemplateDefaults, TemplateHttpAuth, TemplateLimits, TemplateProbe,
    TemplateReachability, TemplateTransport,
};

mod seed {
    include!(concat!(env!("OUT_DIR"), "/seed.rs"));
}

/// The source id the bundled catalog goes by: the official one's.
pub const OFFICIAL: &str = "official";

/// The groups the catalog is shown in, in the order the app shows them
/// (ADR-0060). An entry's categories name its group; `other` takes the rest.
/// An account's kind (ADR-0061): the service it signs in to, such as
/// `sap-id`. Lower-case letters, digits, dots and dashes, at most 40.
pub fn valid_account_kind(kind: &str) -> bool {
    !kind.is_empty()
        && kind.len() <= 40
        && kind
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
}

pub const GROUPS: [&str; 7] = [
    "sap",
    "local",
    "development",
    "web",
    "data",
    "productivity",
    "other",
];

/// The group of an entry with these categories: the first that names a
/// group, else `other`. A local template has no categories and is `other`
/// until it gets some.
pub fn group_of(categories: &[String]) -> &'static str {
    categories
        .iter()
        .find_map(|c| GROUPS.iter().find(|g| c.eq_ignore_ascii_case(g)).copied())
        .unwrap_or("other")
}

/// What the index says about an entry: enough for a list.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexEntry {
    pub id: String,
    pub version: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub docs_slug: Option<String>,
    #[serde(default)]
    pub min_app_version: Option<String>,
    pub entry_url: String,
    pub entry_hash: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    schema_version: u32,
    #[serde(default)]
    entries: Vec<Value>,
}

/// An entry that can be installed.
#[derive(Debug, Clone)]
pub struct Entry {
    pub source_id: String,
    pub trusted: bool,
    pub listed: IndexEntry,
    pub template: Template,
}

/// An entry that is not offered, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// Its id, or its position in the index when it has none.
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub skipped: Vec<Skipped>,
}

/// `sha256-<base64>` of `bytes`, as `entryHash` carries it.
pub fn entry_hash(bytes: &[u8]) -> String {
    format!("sha256-{}", BASE64.encode(Sha256::digest(bytes)))
}

/// `a.b.c` as numbers, for comparing; `None` when it is not a version.
pub fn version_of(text: &str) -> Option<(u64, u64, u64)> {
    version(text)
}

/// `a.b.c` as numbers; anything after a `-` or `+` is ignored.
pub(crate) fn version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((
        parts.next()??,
        parts.next().flatten().unwrap_or(0),
        parts.next().flatten().unwrap_or(0),
    ))
}

impl Catalog {
    /// The catalog bundled with the app.
    pub fn bundled() -> &'static Catalog {
        static BUNDLED: OnceLock<Catalog> = OnceLock::new();
        BUNDLED.get_or_init(|| {
            let catalog = Self::read(OFFICIAL, true, seed::INDEX, |url| {
                seed::ENTRIES
                    .iter()
                    .find(|(path, _)| *path == url)
                    .map(|(_, text)| text.as_bytes().to_vec())
            });
            match catalog {
                Ok(catalog) => {
                    for skipped in &catalog.skipped {
                        tracing::warn!(entry = %skipped.id, reason = %skipped.reason, "a bundled catalog entry is skipped");
                    }
                    catalog
                }
                Err(e) => {
                    tracing::error!(error = %e, "the bundled catalog cannot be read");
                    Catalog::default()
                }
            }
        })
    }

    /// Read a source's index and the entries it names, as `entry` gives
    /// them by `entryUrl`. Only an index that cannot be read at all is an
    /// error.
    pub fn read(
        source_id: &str,
        trusted: bool,
        index: &str,
        entry: impl Fn(&str) -> Option<Vec<u8>>,
    ) -> Result<Catalog, String> {
        let index: Index =
            serde_json::from_str(index).map_err(|e| format!("the index is not valid: {e}"))?;
        if index.schema_version > INDEX_SCHEMA_VERSION {
            return Err(format!(
                "the index has schemaVersion {}, newer than this app understands",
                index.schema_version
            ));
        }
        let app = version(env!("CARGO_PKG_VERSION"));
        let mut catalog = Catalog::default();
        for (position, raw) in index.entries.into_iter().enumerate() {
            let fallback = raw["id"]
                .as_str()
                .map_or_else(|| format!("#{position}"), str::to_owned);
            let mut skip = |reason: String| {
                catalog.skipped.push(Skipped {
                    id: fallback.clone(),
                    reason,
                });
            };
            let listed: IndexEntry = match serde_json::from_value(raw) {
                Ok(listed) => listed,
                Err(e) => {
                    skip(format!("its index entry is not valid: {e}"));
                    continue;
                }
            };
            if let Some(needed) = &listed.min_app_version
                && version(needed) > app
            {
                skip(format!("it needs app version {needed} or newer"));
                continue;
            }
            let Some(bytes) = entry(&listed.entry_url) else {
                skip(format!("{} cannot be read", listed.entry_url));
                continue;
            };
            if entry_hash(&bytes) != listed.entry_hash {
                skip("its file does not match the index's entryHash".into());
                continue;
            }
            let template: Template = match serde_json::from_slice(&bytes) {
                Ok(template) => template,
                Err(e) => {
                    skip(format!("it is not a valid entry: {e}"));
                    continue;
                }
            };
            let problems = template.check();
            if let Some(first) = problems.first() {
                skip(format!("{}: {}", first.path, first.message));
                continue;
            }
            if template.id != listed.id || template.version != listed.version {
                skip("its id or version differs from the index".into());
                continue;
            }
            catalog.entries.push(Entry {
                source_id: source_id.to_owned(),
                trusted,
                listed,
                template,
            });
        }
        catalog
            .entries
            .sort_by(|a, b| a.listed.name.cmp(&b.listed.name));
        Ok(catalog)
    }

    pub fn find(&self, source_id: &str, id: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|e| e.source_id == source_id && e.listed.id == id)
    }

    /// Entries whose name, summary, categories or keywords hold every word
    /// of `query`, case ignored.
    pub fn search(&self, query: &str) -> Vec<&Entry> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.entries
            .iter()
            .filter(|e| {
                let haystack = format!(
                    "{} {} {} {} {}",
                    e.listed.id,
                    e.listed.name,
                    e.listed.summary,
                    e.listed.categories.join(" "),
                    e.listed.keywords.join(" ")
                )
                .to_lowercase();
                words.iter().all(|w| haystack.contains(w))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_in_the_group_its_first_named_category_says() {
        let cats = |c: &[&str]| c.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(group_of(&cats(&["enterprise", "sap"])), "sap");
        assert_eq!(group_of(&cats(&["Local", "files"])), "local");
        assert_eq!(group_of(&cats(&["web", "sap"])), "web");
        assert_eq!(group_of(&cats(&["files"])), "other");
        assert_eq!(group_of(&[]), "other");
        assert_eq!(GROUPS.last(), Some(&"other"));
    }

    #[test]
    fn the_bundled_catalog_reads_whole() {
        let catalog = Catalog::bundled();
        assert!(catalog.skipped.is_empty(), "{:?}", catalog.skipped);
        assert!(catalog.find(OFFICIAL, "sap-abap-adt").is_some());
        assert!(catalog.find(OFFICIAL, "filesystem").is_some());
        assert!(catalog.entries.iter().all(|e| e.trusted));
        let abap: Vec<_> = catalog
            .search("ABAP sap")
            .iter()
            .map(|e| e.listed.id.as_str())
            .collect();
        assert_eq!(abap, ["sap-abap-adt", "sap-adt-eclipse"]);
        assert_eq!(catalog.search("").len(), catalog.entries.len());
    }

    #[test]
    fn a_bad_entry_is_skipped_and_the_rest_stays() {
        let good = include_str!("../../../../catalog/entries/filesystem.json");
        // The index must name the entry's own version, whatever it is now.
        let version = serde_json::from_str::<serde_json::Value>(good).unwrap()["version"]
            .as_str()
            .unwrap()
            .to_owned();
        let index = serde_json::json!({
            "schemaVersion": 1,
            "entries": [
                { "id": "filesystem", "version": version, "name": "F", "entryUrl": "f.json", "entryHash": entry_hash(good.as_bytes()) },
                { "id": "tampered", "version": "1.0.0", "name": "T", "entryUrl": "f.json", "entryHash": "sha256-AAAA" },
                { "id": "future", "version": "1.0.0", "name": "N", "minAppVersion": "99.0.0", "entryUrl": "f.json", "entryHash": "" },
                { "id": "missing", "version": "1.0.0", "name": "M", "entryUrl": "gone.json", "entryHash": "" },
                { "name": "no id" }
            ]
        });
        let catalog = Catalog::read("test", false, &index.to_string(), |url| {
            (url == "f.json").then(|| good.as_bytes().to_vec())
        })
        .unwrap();
        assert_eq!(catalog.entries.len(), 1);
        let skipped: Vec<&str> = catalog.skipped.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(skipped, ["tampered", "future", "missing", "#4"]);
        assert!(catalog.skipped[0].reason.contains("entryHash"));
        assert!(!catalog.entries[0].trusted);

        let newer = serde_json::json!({ "schemaVersion": 2, "entries": [] });
        assert!(Catalog::read("test", false, &newer.to_string(), |_| None).is_err());
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version("0.10.0") > version("0.9.9"));
        assert_eq!(version("1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(version("2"), Some((2, 0, 0)));
        assert_eq!(version("x"), None);
    }
}
