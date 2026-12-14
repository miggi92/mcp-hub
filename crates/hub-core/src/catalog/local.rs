//! Local templates (CATALOG.md §6, ADR-0050): the person's own, one file
//! each under `templates/<id>.json`, offered in the catalog under the source
//! `local`. They are imported or saved from a server, never edited in place;
//! a new version is a new import, and the servers built from the old one are
//! offered it as a template update.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::template::{Template, TemplateTransport, pieces};
use super::{CATALOG_SCHEMA_VERSION, Entry, IndexEntry, Skipped, entry_hash, version};
use crate::config::Issue;
use crate::config::store::write_atomically;
use crate::redact::{is_credential_env, is_credential_header};

/// The source id local templates go by.
pub const LOCAL: &str = "local";

/// The most a template file may weigh, as for a fetched entry.
const TEMPLATE_LIMIT: usize = 256 * 1024;

/// A template id is a file name too: lower-case letters, digits and dashes.
pub fn valid_template_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn issue(path: impl Into<String>, message: impl Into<String>) -> Issue {
    Issue {
        path: path.into(),
        message: message.into(),
    }
}

/// An env variable or header that looks like a credential and holds text
/// rather than a parameter: an export would carry it.
fn credential_literals(template: &Template) -> Vec<Issue> {
    let (values, is_credential, place): (_, fn(&str) -> bool, _) = match &template.transport {
        TemplateTransport::Stdio { env, .. } => (env, is_credential_env, "env"),
        TemplateTransport::Http { headers, .. } => (headers, is_credential_header, "headers"),
    };
    values
        .iter()
        .filter(|(name, text)| {
            is_credential(name)
                && pieces(text).is_ok_and(|p| {
                    !p.iter()
                        .any(|piece| matches!(piece, super::template::Piece::Param { .. }))
                })
                && !text.is_empty()
        })
        .map(|(name, _)| {
            issue(
                format!("transport.{place}.{name}"),
                "looks like a credential written into the template; make it a secret parameter",
            )
        })
        .collect()
}

/// A template as JSON, checked as an entry is and for a file name and
/// credentials of its own.
pub fn parse(text: &str) -> Result<(Value, Template), Vec<Issue>> {
    if text.len() > TEMPLATE_LIMIT {
        return Err(vec![issue(
            "",
            format!("is larger than {} KiB", TEMPLATE_LIMIT / 1024),
        )]);
    }
    let value: Value =
        serde_json::from_str(text).map_err(|e| vec![issue("", format!("is not JSON: {e}"))])?;
    if !value.is_object() {
        return Err(vec![issue("", "is not a template: expected a JSON object")]);
    }
    let template: Template = serde_path_to_error::deserialize(&value).map_err(|e| {
        vec![issue(
            e.path().to_string().trim_start_matches('.').to_owned(),
            e.inner().to_string(),
        )]
    })?;
    let mut issues = Vec::new();
    if template.schema_version > CATALOG_SCHEMA_VERSION {
        issues.push(issue(
            "schemaVersion",
            format!(
                "{} is newer than this app understands",
                template.schema_version
            ),
        ));
    }
    if !valid_template_id(&template.id) {
        issues.push(issue(
            "id",
            "must be lower-case letters, digits and dashes, at most 64",
        ));
    }
    if version(&template.version).is_none() {
        issues.push(issue("version", "must be a version such as 1.0.0"));
    }
    issues.extend(template.check());
    issues.extend(credential_literals(&template));
    if issues.is_empty() {
        Ok((value, template))
    } else {
        Err(issues)
    }
}

/// `templates/` of one hub.
#[derive(Debug, Clone)]
pub struct LocalTemplates {
    dir: PathBuf,
}

impl LocalTemplates {
    pub fn in_dir(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, id: &str) -> Option<PathBuf> {
        valid_template_id(id).then(|| self.dir.join(format!("{id}.json")))
    }

    /// The text of the template `id`, as stored.
    pub fn text(&self, id: &str) -> Option<String> {
        std::fs::read_to_string(self.file(id)?).ok()
    }

    /// Every template that reads, as catalog entries; the others skipped
    /// with their reason, never fatal.
    pub fn entries(&self) -> (Vec<Entry>, Vec<Skipped>) {
        let mut entries = Vec::new();
        let mut skipped = Vec::new();
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return (entries, skipped);
        };
        let mut paths: Vec<PathBuf> = files
            .filter_map(|f| f.ok().map(|f| f.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        paths.sort();
        for path in paths {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) => {
                    skipped.push(Skipped {
                        id: stem,
                        reason: format!("cannot be read: {e}"),
                    });
                    continue;
                }
            };
            match parse(&text) {
                Ok((_, template)) if template.id == stem => {
                    entries.push(Entry {
                        source_id: LOCAL.to_owned(),
                        trusted: false,
                        listed: IndexEntry {
                            id: template.id.clone(),
                            version: template.version.clone(),
                            name: template.name.clone(),
                            summary: template
                                .description
                                .lines()
                                .next()
                                .unwrap_or_default()
                                .to_owned(),
                            categories: Vec::new(),
                            keywords: Vec::new(),
                            docs_slug: template.docs_slug.clone(),
                            min_app_version: None,
                            entry_url: format!("{stem}.json"),
                            entry_hash: entry_hash(text.as_bytes()),
                        },
                        template,
                    });
                }
                Ok((_, template)) => skipped.push(Skipped {
                    id: stem,
                    reason: format!("its id is {:?}, not its file name", template.id),
                }),
                Err(issues) => skipped.push(Skipped {
                    id: stem,
                    reason: issues
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; "),
                }),
            }
        }
        (entries, skipped)
    }

    /// Keep the template in `text`. A template of the same id is replaced
    /// only by a newer version, so the servers built from the old one are
    /// offered the new one. The template as kept.
    pub fn import(&self, text: &str) -> Result<Template, Vec<Issue>> {
        let (value, template) = parse(text)?;
        let file = self
            .file(&template.id)
            .ok_or_else(|| vec![issue("id", "is not a usable file name")])?;
        if let Some(existing) = self.text(&template.id)
            && let Ok((_, existing)) = parse(&existing)
            && version(&existing.version) >= version(&template.version)
        {
            return Err(vec![issue(
                "version",
                format!(
                    "a local template {} exists at version {}; import a newer version, or delete it first",
                    template.id, existing.version
                ),
            )]);
        }
        let pretty = format!(
            "{}\n",
            serde_json::to_string_pretty(&value).expect("serialisable")
        );
        std::fs::create_dir_all(&self.dir)
            .and_then(|()| write_atomically(&file, pretty.as_bytes()))
            .map_err(|e| {
                vec![issue(
                    "",
                    format!("{} cannot be written: {e}", file.display()),
                )]
            })?;
        Ok(template)
    }

    /// Delete the template `id`. Servers built from it stay as they are.
    pub fn delete(&self, id: &str) -> Result<(), Issue> {
        let file = self
            .file(id)
            .ok_or_else(|| issue("id", "there is no such template"))?;
        std::fs::remove_file(&file).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => issue("id", "there is no such template"),
            _ => issue("", format!("{} cannot be deleted: {e}", file.display())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).unwrap();
        std::env::temp_dir().join(format!(
            "mcp-hub-templates-{}",
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        ))
    }

    fn template(version: &str) -> String {
        serde_json::json!({
            "schemaVersion": 1,
            "id": "my-tool",
            "version": version,
            "name": "My tool",
            "description": "First line.\nMore.",
            "parameters": [
                { "key": "alias", "label": "Alias", "type": "alias", "default": "my-tool" },
                { "key": "token", "label": "Token", "type": "string", "secret": true, "required": true }
            ],
            "transport": { "type": "stdio", "command": "my-tool", "env": { "API_TOKEN": "${token}" } },
            "instancing": { "multiple": true, "aliasFrom": "alias" }
        })
        .to_string()
    }

    #[test]
    fn a_template_is_imported_listed_and_replaced_only_by_a_newer_version() {
        let dir = temp_dir();
        let local = LocalTemplates::in_dir(dir.clone());
        assert!(
            local.entries().0.is_empty(),
            "no directory yet is no template"
        );

        local.import(&template("1.0.0")).unwrap();
        let (entries, skipped) = local.entries();
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source_id, LOCAL);
        assert!(!entries[0].trusted);
        assert_eq!(entries[0].listed.summary, "First line.");

        let same = local.import(&template("1.0.0")).unwrap_err();
        assert!(
            same[0].message.contains("exists at version 1.0.0"),
            "{same:?}"
        );
        local.import(&template("1.1.0")).unwrap();
        assert_eq!(local.entries().0[0].template.version, "1.1.0");

        // A file someone put there by hand is skipped, never fatal.
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        std::fs::write(dir.join("other-name.json"), template("1.0.0")).unwrap();
        let (entries, skipped) = local.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(skipped.len(), 2, "{skipped:?}");

        local.delete("my-tool").unwrap();
        assert!(local.delete("my-tool").is_err());
        assert!(local.delete("../config").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_cannot_be_a_local_template_is_refused_with_its_place() {
        let mut bad: Value = serde_json::from_str(&template("1.0.0")).unwrap();
        bad["id"] = "../../config".into();
        let issues = parse(&bad.to_string()).unwrap_err();
        assert_eq!(issues[0].path, "id");

        let mut literal: Value = serde_json::from_str(&template("1.0.0")).unwrap();
        literal["transport"]["env"]["API_TOKEN"] = "pasted-in".into();
        let issues = parse(&literal.to_string()).unwrap_err();
        assert!(
            issues.iter().any(|i| i.path == "transport.env.API_TOKEN"),
            "{issues:?}"
        );

        let mut defaulted: Value = serde_json::from_str(&template("1.0.0")).unwrap();
        defaulted["parameters"][1]["default"] = "a value".into();
        assert!(
            parse(&defaulted.to_string()).is_err(),
            "a secret has no default"
        );

        assert!(parse("[1]").is_err());
        assert!(parse(&"x".repeat(TEMPLATE_LIMIT + 1)).is_err());
        let issues = parse(r#"{"schemaVersion":1,"id":"x","version":"1.0.0","name":"X","transport":{"type":"ftp"}}"#)
            .unwrap_err();
        assert!(issues[0].path.starts_with("transport"), "{issues:?}");
    }
}
