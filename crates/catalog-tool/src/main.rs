//! `mcp-hub-catalog`: CI for `catalog/` (CATALOG.md §7, ADR-0051).
//!
//! - `check <catalog-dir> [--base <catalog-dir>]` reads the catalog as the app
//!   does and fails on anything the app would skip, on a credential written
//!   into an entry, and, against the catalog on `main`, on a changed entry
//!   whose version did not go up or a changed index whose `updatedAt` did not.
//! - `sign <index.json>` writes `index.json.minisig` next to it, with the key
//!   in `CATALOG_MINISIGN_KEY` and its password in
//!   `CATALOG_MINISIGN_PASSWORD`, and checks the signature as the app will.
//!
//! - `verify-update <tauri.conf.json> <version> <file>...` checks that each
//!   updater artifact's `.sig` verifies with the updater key the app is
//!   built with, as the updater will, and is bound to `<version>`
//!   (ADR-0053). A release signed with the wrong key would leave every
//!   install unable to update.
//!
//! The key comes from the environment only, never from an argument, and is
//! never printed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Utc};
use hub_core::catalog::{self, Catalog, GROUPS, OFFICIAL, OFFICIAL_KEY, version_of};
use serde_json::Value;
use zeroize::Zeroizing;

const USAGE: &str = "usage: mcp-hub-catalog check <catalog-dir> [--base <catalog-dir>]
       mcp-hub-catalog sign <index.json>
       mcp-hub-catalog verify-update <tauri.conf.json> <version> <file>...";

/// How far ahead of now `updatedAt` may be. Further, and every index
/// published before then would be refused as older (ADR-0049).
const FUTURE_SLACK: Duration = Duration::hours(1);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["check", dir] => report(&check(Path::new(dir), None, Utc::now())),
        ["check", dir, "--base", base] => {
            report(&check(Path::new(dir), Some(Path::new(base)), Utc::now()))
        }
        ["sign", index] => sign_from_env(Path::new(index)),
        ["verify-update", conf, version, ref files @ ..] if !files.is_empty() => {
            verify_updates(Path::new(conf), version, files)
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn report(problems: &[String]) -> Result<()> {
    for problem in problems {
        // A GitHub annotation, and readable anywhere else.
        println!("::error::{problem}");
    }
    if problems.is_empty() {
        println!("the catalog is fine");
        Ok(())
    } else {
        bail!("{} problem(s) in the catalog", problems.len())
    }
}

/// `relative` under `dir`, if it stays there.
fn inside(dir: &Path, relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative);
    path.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| dir.join(path))
}

fn valid_docs_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.split('/').all(|part| {
            part.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

/// What the index says, by entry id.
struct Listed {
    updated_at: Option<DateTime<Utc>>,
    index: Value,
    entries: BTreeMap<String, (String, String)>,
}

fn listed(dir: &Path) -> Result<Listed> {
    let path = dir.join("index.json");
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let index: Value = serde_json::from_str(&text).context("index.json is not JSON")?;
    let updated_at = index["updatedAt"]
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&Utc));
    let entries = index["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some((
                e["id"].as_str()?.to_owned(),
                (
                    e["version"].as_str().unwrap_or_default().to_owned(),
                    e["entryHash"].as_str().unwrap_or_default().to_owned(),
                ),
            ))
        })
        .collect();
    Ok(Listed {
        updated_at,
        index,
        entries,
    })
}

/// Everything wrong with the catalog in `dir`; with `base`, also against it.
fn check(dir: &Path, base: Option<&Path>, now: DateTime<Utc>) -> Vec<String> {
    let mut problems = Vec::new();
    let index_path = dir.join("index.json");
    let text = match std::fs::read_to_string(&index_path) {
        Ok(text) => text,
        Err(e) => return vec![format!("{}: {e}", index_path.display())],
    };
    let current = match listed(dir) {
        Ok(listed) => listed,
        Err(e) => return vec![format!("{e:#}")],
    };

    // As the app reads it: anything it would skip is a problem here.
    match Catalog::read(OFFICIAL, true, &text, |url| {
        std::fs::read(inside(dir, url)?).ok()
    }) {
        Ok(read) => problems.extend(
            read.skipped
                .into_iter()
                .map(|s| format!("{}: the app would skip it: {}", s.id, s.reason)),
        ),
        Err(e) => problems.push(format!("index.json: {e}")),
    }

    match current.updated_at {
        None => problems.push("index.json: updatedAt must be an RFC 3339 time".into()),
        Some(t) if t > now + FUTURE_SLACK => problems.push(format!(
            "index.json: updatedAt {t} is in the future; the app would refuse every index published before then"
        )),
        Some(_) => {}
    }

    let mut ids = BTreeSet::new();
    let mut listed_files = BTreeSet::new();
    for raw in current.index["entries"].as_array().into_iter().flatten() {
        let Some(id) = raw["id"].as_str() else {
            continue;
        };
        if !ids.insert(id.to_owned()) {
            problems.push(format!("{id}: listed twice in index.json"));
        }
        let expected = format!("entries/{id}.json");
        if raw["entryUrl"].as_str() != Some(expected.as_str()) {
            problems.push(format!("{id}: entryUrl must be {expected}"));
        }
        listed_files.insert(expected.clone());
        // Every official entry is shown in a group of its own choosing, not
        // in "other" by accident (ADR-0060).
        let named = raw["categories"].as_array().into_iter().flatten().any(|c| {
            c.as_str()
                .is_some_and(|c| GROUPS.iter().any(|g| c.eq_ignore_ascii_case(g)))
        });
        if !named {
            problems.push(format!(
                "{id}: needs a category that names its group: one of {}",
                GROUPS.join(", ")
            ));
        }
        match raw.get("docsSlug").and_then(Value::as_str) {
            Some(slug) if !valid_docs_slug(slug) => problems.push(format!(
                "{id}: docsSlug {slug:?} must be lower-case words with dashes, separated by /"
            )),
            Some(_) => {}
            None => problems.push(format!("{id}: needs a docsSlug (CATALOG.md §7)")),
        }
        // The rules for a local template too: one more than the app's
        // reading, a credential written in as a literal.
        if let Ok(text) = std::fs::read_to_string(dir.join(&expected))
            && let Err(issues) = catalog::local::parse(&text)
        {
            problems.extend(
                issues
                    .into_iter()
                    .map(|i| format!("{expected}: {}: {}", i.path, i.message)),
            );
        }
    }
    if let Ok(files) = std::fs::read_dir(dir.join("entries")) {
        for file in files.flatten() {
            let name = format!("entries/{}", file.file_name().to_string_lossy());
            if !listed_files.contains(&name) {
                problems.push(format!("{name}: not listed in index.json"));
            }
        }
    }

    if let Some(base) = base {
        match listed(base) {
            Ok(before) => problems.extend(against(&current, &before)),
            Err(e) => problems.push(format!("the base catalog: {e:#}")),
        }
    }
    problems
}

/// What a change from `before` to `now` must also do.
fn against(now: &Listed, before: &Listed) -> Vec<String> {
    let mut problems = Vec::new();
    for (id, (version, hash)) in &now.entries {
        let Some((old_version, old_hash)) = before.entries.get(id) else {
            continue;
        };
        let (new, old) = (version_of(version), version_of(old_version));
        if new < old {
            problems.push(format!(
                "{id}: version {version} is lower than {old_version} on main"
            ));
        } else if hash != old_hash && new <= old {
            problems.push(format!(
                "{id}: the entry changed, so its version must be higher than {old_version} (CATALOG.md §7)"
            ));
        }
    }
    if now.index != before.index {
        match (now.updated_at, before.updated_at) {
            (Some(t), Some(old)) if t <= old => problems.push(format!(
                "index.json: the catalog changed, so updatedAt must be later than {old}; run node scripts/catalog-hashes.mjs --touch"
            )),
            _ => {}
        }
    }
    problems
}

/// Each file's `.sig` against the updater key in `conf`, as the updater
/// checks it, and bound to `version`.
fn verify_updates(conf: &Path, version: &str, files: &[&str]) -> Result<()> {
    let text = std::fs::read_to_string(conf).with_context(|| conf.display().to_string())?;
    let conf: Value = serde_json::from_str(&text).context("tauri.conf.json is not JSON")?;
    let key = conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .context("tauri.conf.json has no plugins.updater.pubkey")?;
    if key.trim().is_empty() {
        bail!("tauri.conf.json has no updater key yet: no install could take this release");
    }
    for file in files {
        let bytes = std::fs::read(file).with_context(|| (*file).to_owned())?;
        let signature = std::fs::read_to_string(format!("{file}.sig"))
            .with_context(|| format!("{file}.sig"))?;
        verify_update(key, version, &bytes, &signature).with_context(|| (*file).to_owned())?;
        println!("{file}: signed for {version} with the app's updater key");
    }
    Ok(())
}

/// `signature` (base64, as `tauri signer sign` writes it) over `bytes`, by
/// `key` (base64, as tauri.conf.json holds it), naming `version`.
fn verify_update(key: &str, version: &str, bytes: &[u8], signature: &str) -> Result<()> {
    use base64::Engine;
    let decode = |text: &str, what: &str| -> Result<String> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(text.trim())
            .with_context(|| format!("the {what} is not base64"))?;
        String::from_utf8(raw).with_context(|| format!("the {what} is not text"))
    };
    let key = minisign_verify::PublicKey::decode(&decode(key, "updater key")?)
        .map_err(|e| anyhow::anyhow!("the updater key cannot be read: {e}"))?;
    let signature = minisign_verify::Signature::decode(&decode(signature, "signature")?)
        .map_err(|e| anyhow::anyhow!("the signature cannot be read: {e}"))?;
    key.verify(bytes, &signature, true).map_err(|e| {
        anyhow::anyhow!("the signature does not verify with the app's updater key: {e}")
    })?;
    let signed = signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"));
    match signed {
        Some(v) if v.trim_start_matches('v') == version.trim_start_matches('v') => Ok(()),
        Some(v) => bail!("the signature is for version {v}, not {version}"),
        None => bail!("the signature names no version; sign with --app-version"),
    }
}

fn sign_from_env(index: &Path) -> Result<()> {
    let key = Zeroizing::new(std::env::var("CATALOG_MINISIGN_KEY").unwrap_or_default());
    if key.trim().is_empty() {
        bail!("CATALOG_MINISIGN_KEY is not set");
    }
    let password = std::env::var("CATALOG_MINISIGN_PASSWORD")
        .ok()
        .filter(|p| !p.is_empty());
    let text = std::fs::read_to_string(index).with_context(|| index.display().to_string())?;
    let signature = sign(&text, &key, password)?;
    catalog::verify(OFFICIAL_KEY, &text, Some(&signature))
        .or_else(|e| {
            if OFFICIAL_KEY.is_none() {
                println!("::warning::this build has no OFFICIAL_KEY, so the signature is not checked against it");
                Ok(())
            } else {
                Err(e)
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}; is CATALOG_MINISIGN_KEY the key OFFICIAL_KEY belongs to?"))?;
    let mut target = index.as_os_str().to_owned();
    target.push(".minisig");
    std::fs::write(&target, signature)
        .with_context(|| PathBuf::from(&target).display().to_string())?;
    println!("signed {}", index.display());
    Ok(())
}

/// The minisign signature of `index` by the secret key in `key`. An error
/// never names the key or the password.
fn sign(index: &str, key: &str, password: Option<String>) -> Result<String> {
    let secret = minisign::SecretKeyBox::from_string(key.trim())
        .and_then(|b| b.into_secret_key(password))
        .map_err(|_| anyhow::anyhow!("the signing key cannot be opened: wrong key or password"))?;
    let updated_at = serde_json::from_str::<Value>(index)
        .ok()
        .and_then(|v| v["updatedAt"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let signature = minisign::sign(
        None,
        &secret,
        std::io::Cursor::new(index.as_bytes()),
        Some(&format!("mcp-hub catalog {updated_at}")),
        None,
    )
    .map_err(|_| anyhow::anyhow!("the index could not be signed"))?;
    Ok(signature.into_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_core::catalog::entry_hash;

    fn repository_catalog() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalog")
    }

    fn temp_dir() -> PathBuf {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).unwrap();
        let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("catalog-tool-{name}"));
        std::fs::create_dir_all(dir.join("entries")).unwrap();
        dir
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::copy(from.join("index.json"), to.join("index.json")).unwrap();
        for file in std::fs::read_dir(from.join("entries")).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), to.join("entries").join(file.file_name())).unwrap();
        }
    }

    fn rewrite_index(dir: &Path, change: impl FnOnce(&mut Value)) {
        let path = dir.join("index.json");
        let mut index: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        change(&mut index);
        std::fs::write(path, serde_json::to_string_pretty(&index).unwrap()).unwrap();
    }

    /// Change the filesystem entry's description and fix its hash, as
    /// catalog-hashes.mjs would.
    fn edit_entry(dir: &Path, version: Option<&str>) {
        let path = dir.join("entries/filesystem.json");
        let mut entry: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        entry["description"] = "Changed.".into();
        if let Some(v) = version {
            entry["version"] = v.into();
        }
        let text = serde_json::to_string_pretty(&entry).unwrap();
        std::fs::write(&path, &text).unwrap();
        rewrite_index(dir, |index| {
            for e in index["entries"].as_array_mut().unwrap() {
                if e["id"] == "filesystem" {
                    e["entryHash"] = entry_hash(text.as_bytes()).into();
                    if let Some(v) = version {
                        e["version"] = v.into();
                    }
                }
            }
        });
    }

    #[test]
    fn the_repository_catalog_is_fine() {
        let problems = check(&repository_catalog(), None, Utc::now());
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn a_changed_entry_needs_a_new_version_and_a_later_updated_at() {
        let base = repository_catalog();
        let dir = temp_dir();
        copy(&base, &dir);
        assert!(check(&dir, Some(&base), Utc::now()).is_empty());

        edit_entry(&dir, None);
        let problems = check(&dir, Some(&base), Utc::now());
        assert!(
            problems
                .iter()
                .any(|p| p.contains("filesystem: the entry changed")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("updatedAt must be later"))
        );

        // One patch version above what the repository has now.
        let entry: Value = serde_json::from_str(
            &std::fs::read_to_string(base.join("entries/filesystem.json")).unwrap(),
        )
        .unwrap();
        let mut parts: Vec<u64> = entry["version"]
            .as_str()
            .unwrap()
            .split('.')
            .map(|p| p.parse().unwrap())
            .collect();
        parts[2] += 1;
        let next = format!("{}.{}.{}", parts[0], parts[1], parts[2]);
        edit_entry(&dir, Some(&next));
        rewrite_index(&dir, |i| i["updatedAt"] = Utc::now().to_rfc3339().into());
        let problems = check(&dir, Some(&base), Utc::now());
        assert!(problems.is_empty(), "{problems:?}");

        // Never down, and never so far ahead that it blocks what follows.
        edit_entry(&dir, Some("0.9.0"));
        rewrite_index(&dir, |i| {
            i["updatedAt"] = (Utc::now() + Duration::days(30)).to_rfc3339().into();
        });
        let problems = check(&dir, Some(&base), Utc::now());
        assert!(
            problems.iter().any(|p| p.contains("is lower than")),
            "{problems:?}"
        );
        assert!(problems.iter().any(|p| p.contains("in the future")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_entry_needs_a_category_that_names_its_group() {
        let dir = temp_dir();
        copy(&repository_catalog(), &dir);
        rewrite_index(&dir, |index| {
            for e in index["entries"].as_array_mut().unwrap() {
                if e["id"] == "filesystem" {
                    e["categories"] = serde_json::json!(["files"]);
                }
            }
        });
        let problems = check(&dir, None, Utc::now());
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("filesystem: needs a category that names its group")),
            "{problems:?}"
        );
    }

    #[test]
    fn what_the_app_would_skip_or_a_written_in_credential_fails() {
        let dir = temp_dir();
        copy(&repository_catalog(), &dir);
        // A stale hash: the app would skip the entry.
        std::fs::write(dir.join("entries/filesystem.json"), "{}").unwrap();
        // An unlisted file.
        std::fs::write(dir.join("entries/stray.json"), "{}").unwrap();
        let problems = check(&dir, None, Utc::now());
        assert!(
            problems
                .iter()
                .any(|p| p.contains("filesystem: the app would skip it")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("stray.json: not listed"))
        );

        // A token written into an entry, with a hash that matches.
        copy(&repository_catalog(), &dir);
        std::fs::remove_file(dir.join("entries/stray.json")).unwrap();
        let path = dir.join("entries/filesystem.json");
        let mut entry: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).unwrap();
        let made_up: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        entry["transport"]["env"] = serde_json::json!({ "API_TOKEN": made_up });
        let text = serde_json::to_string_pretty(&entry).unwrap();
        std::fs::write(&path, &text).unwrap();
        rewrite_index(&dir, |index| {
            for e in index["entries"].as_array_mut().unwrap() {
                if e["id"] == "filesystem" {
                    e["entryHash"] = entry_hash(text.as_bytes()).into();
                }
            }
        });
        let problems = check(&dir, None, Utc::now());
        assert!(
            problems
                .iter()
                .any(|p| p.contains("transport.env.API_TOKEN") && !p.contains(&made_up)),
            "{problems:?}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The key the app is built with reads as the updater reads it, and is
    /// the maintainer's (ADR-0053). A broken key would leave every install
    /// unable to update, found only at the first release.
    #[test]
    fn the_apps_updater_key_is_the_maintainers() {
        use base64::Engine;
        let conf: Value =
            serde_json::from_str(include_str!("../../../src-tauri/tauri.conf.json")).unwrap();
        let key = conf["plugins"]["updater"]["pubkey"].as_str().unwrap();
        let text = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(key)
                .unwrap(),
        )
        .unwrap();
        assert!(text.starts_with("untrusted comment: minisign public key: 9719BBBFD6F3753C\n"));
        minisign_verify::PublicKey::decode(&text).unwrap();
        assert_eq!(conf["plugins"]["updater"]["requireSignedVersion"], true);
    }

    #[test]
    fn an_update_verifies_only_with_the_key_and_the_version_it_was_signed_for() {
        use base64::Engine;
        let b64 = |s: String| base64::engine::general_purpose::STANDARD.encode(s);
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        let key = b64(pair.pk.to_box().unwrap().into_string());
        let bytes = b"an installer".to_vec();
        let sign = |comment: &str| {
            b64(minisign::sign(
                Some(&pair.pk),
                &pair.sk,
                std::io::Cursor::new(&bytes),
                Some(comment),
                None,
            )
            .unwrap()
            .into_string())
        };
        let signature = sign("timestamp:1\tfile:x\tversion:0.2.0");
        verify_update(&key, "0.2.0", &bytes, &signature).unwrap();
        verify_update(&key, "v0.2.0", &bytes, &signature).unwrap();
        assert!(verify_update(&key, "0.3.0", &bytes, &signature).is_err());
        assert!(verify_update(&key, "0.2.0", b"another", &signature).is_err());
        assert!(verify_update(&key, "0.2.0", &bytes, &sign("timestamp:1\tfile:x")).is_err());

        let other =
            minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
                .unwrap();
        let other_key = b64(other.pk.to_box().unwrap().into_string());
        assert!(verify_update(&other_key, "0.2.0", &bytes, &signature).is_err());
    }

    #[test]
    fn a_signature_made_with_a_password_verifies_as_the_app_checks_it() {
        let mut bytes = [0u8; 12];
        getrandom::fill(&mut bytes).unwrap();
        let password: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let pair = minisign::KeyPair::generate_encrypted_keypair(
            minisign::KeyAlgorithm::Ed25519,
            Some(password.clone()),
        )
        .unwrap();
        let secret = pair.sk.to_box(None).unwrap().into_string();
        let public = pair.pk.to_box().unwrap().into_string();
        let index = std::fs::read_to_string(repository_catalog().join("index.json")).unwrap();

        let signature = sign(&index, &secret, Some(password)).unwrap();
        catalog::verify(Some(&public), &index, Some(&signature)).unwrap();
        assert!(catalog::verify(Some(&public), &format!("{index} "), Some(&signature)).is_err());

        let wrong = sign(&index, &secret, Some("wrong".into())).unwrap_err();
        assert!(!format!("{wrong:#}").contains(&secret));
    }
}
