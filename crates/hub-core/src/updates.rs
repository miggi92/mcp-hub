//! Which release the updater offers (UPDATES.md §3, ADR-0053).
//!
//! The releases come from the GitHub Releases API. Each one the release
//! workflow published carries a `latest.json`, the manifest
//! `tauri-plugin-updater` reads; this module only picks the release, the
//! plugin then checks its signature and installs it.
//!
//! - `stable` offers stable releases.
//! - `beta` offers every newer release, pre-releases included.
//! - A running pre-release is also offered the newer pre-releases on its way
//!   to the same version, whatever the channel: `0.1.0-alpha.1` sees
//!   `0.1.0-alpha.2` and `0.1.0`, but not `0.2.0-alpha.1` on `stable`.

use std::time::Duration;

use semver::Version;
use serde::Deserialize;

use crate::config::UpdateChannel;

/// The project's releases, newest first.
pub const RELEASES_API: &str = "https://api.github.com/repos/miggi92/mcp-hub/releases?per_page=30";

/// The manifest each release carries.
pub const MANIFEST: &str = "latest.json";

/// The most the release list may weigh.
const LIST_LIMIT: usize = 2 * 1024 * 1024;

/// One published release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub prerelease: bool,
    /// Where `latest.json` is; `None` for a release without one, such as the
    /// alphas before the updater.
    pub manifest_url: Option<String>,
    /// The release page, for a system that cannot install it itself.
    pub page_url: String,
    pub published_at: Option<String>,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

/// The releases in a GitHub API answer. Drafts and tags that are not
/// versions are left out; an answer that is not a list is an error.
pub fn parse_releases(json: &[u8]) -> Result<Vec<Release>, String> {
    let list: Vec<ApiRelease> =
        serde_json::from_slice(json).map_err(|e| format!("the release list is not valid: {e}"))?;
    Ok(list
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let version = Version::parse(r.tag_name.strip_prefix('v')?).ok()?;
            let manifest_url = r
                .assets
                .iter()
                .find(|a| a.name == MANIFEST)
                .map(|a| a.browser_download_url.clone());
            Some(Release {
                prerelease: r.prerelease || !version.pre.is_empty(),
                version,
                manifest_url,
                page_url: r.html_url,
                published_at: r.published_at,
            })
        })
        .collect())
}

/// Whether `candidate` is offered to `current` on `channel`.
fn offered(current: &Version, channel: UpdateChannel, candidate: &Version) -> bool {
    if candidate <= current {
        return false;
    }
    if candidate.pre.is_empty() || channel == UpdateChannel::Beta {
        return true;
    }
    // A pre-release on its way to the version a running pre-release is on.
    !current.pre.is_empty()
        && (candidate.major, candidate.minor, candidate.patch)
            == (current.major, current.minor, current.patch)
}

/// The newest release `current` is offered on `channel`, if any. Only a
/// release with a manifest can be installed by the updater.
pub fn pick<'a>(
    current: &str,
    channel: UpdateChannel,
    releases: &'a [Release],
) -> Option<&'a Release> {
    let current = Version::parse(current).ok()?;
    releases
        .iter()
        .filter(|r| r.manifest_url.is_some() && offered(&current, channel, &r.version))
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// Ask GitHub for the releases and pick one. The caller decides what a
/// failure means; a background check stays silent (UPDATES.md §3).
pub async fn check(current: &str, channel: UpdateChannel) -> Result<Option<Release>, String> {
    let client = crate::remote::client()?;
    let mut response = client
        .get(RELEASES_API)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        // GitHub refuses a request without one; no personal detail in it.
        .header(reqwest::header::USER_AGENT, format!("mcp-hub/{current}"))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("the release list cannot be fetched: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("the release list answered {}", response.status()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("the release list cannot be read: {e}"))?
    {
        if bytes.len() + chunk.len() > LIST_LIMIT {
            return Err("the release list is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let releases = parse_releases(&bytes)?;
    Ok(pick(current, channel, &releases).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, manifest: bool) -> serde_json::Value {
        let mut assets = vec![serde_json::json!({
            "name": "mcp-hub_x64-setup.exe",
            "browser_download_url": format!("https://example.com/{tag}/setup.exe"),
        })];
        if manifest {
            assets.push(serde_json::json!({
                "name": "latest.json",
                "browser_download_url": format!("https://example.com/{tag}/latest.json"),
            }));
        }
        serde_json::json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": prerelease,
            "html_url": format!("https://example.com/{tag}"),
            "published_at": "2026-12-15T10:00:00Z",
            "assets": assets,
        })
    }

    fn releases() -> Vec<Release> {
        let mut draft = release("v9.0.0", false, true);
        draft["draft"] = true.into();
        let list = serde_json::json!([
            draft,
            release("v0.2.0-alpha.1", true, true),
            release("v0.1.1", false, true),
            release("v0.1.0", false, true),
            release("v0.1.0-beta.1", true, true),
            release("v0.1.0-alpha.2", true, true),
            release("v0.1.0-alpha.1", true, false),
            release("nightly", true, true),
        ]);
        parse_releases(list.to_string().as_bytes()).unwrap()
    }

    fn picked(current: &str, channel: UpdateChannel, list: &[Release]) -> Option<String> {
        pick(current, channel, list).map(|r| r.version.to_string())
    }

    #[test]
    fn drafts_and_tags_that_are_not_versions_are_left_out() {
        let list = releases();
        assert_eq!(list.len(), 6);
        assert!(list.iter().all(|r| r.version.major == 0));
        let alpha1 = list
            .iter()
            .find(|r| r.version.to_string() == "0.1.0-alpha.1");
        assert_eq!(alpha1.unwrap().manifest_url, None);
    }

    #[test]
    fn stable_offers_stable_and_beta_everything_newer() {
        let list = releases();
        use UpdateChannel::{Beta, Stable};
        assert_eq!(picked("0.1.0", Stable, &list).as_deref(), Some("0.1.1"));
        assert_eq!(
            picked("0.1.0", Beta, &list).as_deref(),
            Some("0.2.0-alpha.1")
        );
        assert_eq!(picked("0.1.1", Stable, &list), None);
        assert_eq!(picked("0.2.0-alpha.1", Beta, &list), None);
    }

    #[test]
    fn a_running_pre_release_is_offered_its_own_line_on_stable() {
        let list = releases();
        use UpdateChannel::Stable;
        // The newest of the line and every stable one: 0.1.1 wins.
        assert_eq!(
            picked("0.1.0-alpha.1", Stable, &list).as_deref(),
            Some("0.1.1")
        );
        let line: Vec<Release> = list
            .iter()
            .filter(|r| r.version < Version::parse("0.1.0").unwrap())
            .cloned()
            .collect();
        assert_eq!(
            picked("0.1.0-alpha.1", Stable, &line).as_deref(),
            Some("0.1.0-beta.1")
        );
        // Another version's pre-release is not offered on stable.
        let other: Vec<Release> = list
            .iter()
            .filter(|r| r.version.to_string() == "0.2.0-alpha.1")
            .cloned()
            .collect();
        assert_eq!(picked("0.1.0-alpha.2", Stable, &other), None);
        assert_eq!(picked("not a version", Stable, &list), None);
    }

    #[test]
    fn an_answer_that_is_not_a_list_is_an_error() {
        assert!(parse_releases(br#"{"message":"API rate limit exceeded"}"#).is_err());
    }
}
