//! Catalog sources (ADR-0011, ADR-0023, ADR-0049): each source's index and
//! entries, fetched over HTTPS with `If-None-Match`, cached under
//! `catalog-cache/<sourceId>.json`, and read from that cache when offline.
//!
//! The official source is the one whose index carries a minisign signature
//! made with the key built into the app. It replaces the bundled catalog only
//! when the signature holds and its `updatedAt` is not older; a fetched index
//! that fails either is refused and the copy in use stays. Every other source
//! is untrusted, whatever `config.json` says about it.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use super::{Catalog, LOCAL, LocalTemplates, OFFICIAL, Skipped, entry_hash, seed};
use crate::config::CatalogSource;
use crate::config::store::write_atomically;

/// The public key the official index is signed with: a minisign public key
/// file as `minisign -G` writes it. SLH-DSA, made by the maintainer; CI
/// signs with its secret half (ADR-0049, ADR-0051). Without one, the
/// official source is never fetched and the bundled catalog stays.
pub const OFFICIAL_KEY: Option<&str> = Some(
    "untrusted comment: minisign2 public key: A5B0DBA079BCAF8A
U0yKr7x5oNuwpcTzjOd4qTcXXhvDc9Cg+Vjdj9goTyJxtPJjLRN5JMs7
",
);

/// The most a source's index may weigh.
const INDEX_LIMIT: usize = 1024 * 1024;
/// The most one entry may weigh.
const ENTRY_LIMIT: usize = 256 * 1024;
/// The most a signature file may weigh. An SLH-DSA signature is about
/// 10.6 KB, always: room for it and its comments (ADR-0049).
const SIGNATURE_LIMIT: usize = 16 * 1024;
/// The cache file's own format.
const CACHE_SCHEMA_VERSION: u32 = 1;

/// What a request for one file returned.
#[derive(Debug)]
pub(crate) enum Fetched {
    /// The server says the copy with this ETag is still current.
    NotModified,
    Body {
        bytes: Vec<u8>,
        etag: Option<String>,
    },
}

/// How files are fetched: HTTP in the app, a map in tests.
pub(crate) trait Fetch: Send + Sync {
    /// `url`, at most `limit` bytes, sending `etag` as `If-None-Match`.
    fn get(
        &self,
        url: &Url,
        etag: Option<&str>,
        limit: usize,
    ) -> impl Future<Output = Result<Fetched, String>> + Send;
}

/// Whether a source may be fetched from `url`: HTTPS, or plain HTTP to this
/// machine, which never leaves it.
pub fn allowed_url(url: &Url) -> Result<(), String> {
    match url.scheme() {
        "https" if url.host().is_some() => Ok(()),
        "http" if crate::config::is_loopback(url) => Ok(()),
        _ => Err(format!(
            "{url} is not an https URL; a catalog is only fetched over HTTPS"
        )),
    }
}

/// Fetches over HTTPS: the system's certificate store, redirects only within
/// the same origin, a timeout, and a size limit on every body.
pub(crate) struct HttpFetch {
    client: reqwest::Client,
}

impl HttpFetch {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            client: crate::remote::client()?,
        })
    }
}

impl Fetch for HttpFetch {
    async fn get(&self, url: &Url, etag: Option<&str>, limit: usize) -> Result<Fetched, String> {
        allowed_url(url)?;
        let mut request = self
            .client
            .get(url.clone())
            .timeout(Duration::from_secs(30));
        if let Some(etag) = etag {
            request = request.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let mut response = request
            .send()
            .await
            .map_err(|e| format!("{url} cannot be fetched: {e}"))?;
        if response.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(Fetched::NotModified);
        }
        if !response.status().is_success() {
            return Err(format!("{url} answered {}", response.status()));
        }
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("{url} cannot be read: {e}"))?
        {
            if bytes.len() + chunk.len() > limit {
                return Err(format!("{url} is larger than {} KiB", limit / 1024));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(Fetched::Body { bytes, etag })
    }
}

/// A source as `catalog-cache/<sourceId>.json` keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cached {
    schema_version: u32,
    /// The index URL it was fetched from; a source whose URL changed starts
    /// over.
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    fetched_at: DateTime<Utc>,
    index: String,
    /// The official source's signature over `index`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signature: Option<String>,
    /// Entry files by `entryUrl`, each as fetched.
    #[serde(default)]
    entries: BTreeMap<String, String>,
}

/// Where the entries in use came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CatalogFrom {
    /// The catalog built into the app.
    Bundled,
    /// The last copy fetched.
    Cache,
    /// Nothing yet: never fetched, or switched off.
    Nothing,
}

/// One source as the settings show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceStatus {
    pub id: String,
    pub url: String,
    pub official: bool,
    pub trusted: bool,
    pub enabled: bool,
    pub from: CatalogFrom,
    /// When it was last fetched, or found unchanged.
    pub fetched_at: Option<DateTime<Utc>>,
    /// The `updatedAt` of the index in use.
    pub updated_at: Option<DateTime<Utc>>,
    pub entries: usize,
    pub skipped: usize,
    /// Why the last refresh did not take, if it did not.
    pub problem: Option<String>,
}

#[derive(Default)]
struct State {
    configured: Vec<CatalogSource>,
    catalog: Arc<Catalog>,
    statuses: Vec<SourceStatus>,
    /// The last refresh's problem, by source.
    problems: BTreeMap<String, String>,
}

/// Every configured source, as one catalog.
pub struct Sources {
    dir: PathBuf,
    key: Option<String>,
    state: RwLock<State>,
    refreshing: tokio::sync::Mutex<()>,
    changed: tokio::sync::watch::Sender<u64>,
    /// The person's own templates, offered as the source `local` (ADR-0050).
    local: Option<LocalTemplates>,
}

/// `updatedAt` of an index, if it has one that parses.
fn updated_at(index: &str) -> Option<DateTime<Utc>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Stamp {
        updated_at: Option<DateTime<Utc>>,
    }
    serde_json::from_str::<Stamp>(index).ok()?.updated_at
}

/// Whether `signature` is `key`'s over `index`, as the app checks the
/// official index. CI checks its own signature with it too (ADR-0051).
pub fn verify(key: Option<&str>, index: &str, signature: Option<&str>) -> Result<(), String> {
    let key = key.ok_or("this build of mcp-hub has no key for the official catalog")?;
    let key = minisign_verify::PublicKey::decode(key)
        .or_else(|_| minisign_verify::PublicKey::from_base64(key.trim()))
        .map_err(|e| format!("the official catalog key cannot be read: {e}"))?;
    let signature = signature.ok_or("the official index carries no signature")?;
    let signature = minisign_verify::Signature::decode(signature)
        .map_err(|e| format!("the official index's signature cannot be read: {e}"))?;
    key.verify(index.as_bytes(), &signature, false)
        .map_err(|e| format!("the official index's signature does not verify: {e}"))
}

/// A source id is a file name too: lower-case letters, digits and dashes.
pub fn valid_source_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// An id for a new source at `url`, not one of `taken`: its host, as a slug.
pub fn source_id_for(url: &Url, taken: impl Fn(&str) -> bool) -> String {
    let mut base = String::new();
    for c in url.host_str().unwrap_or("source").chars() {
        if c.is_ascii_alphanumeric() {
            base.push(c.to_ascii_lowercase());
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    let mut base: String = base.trim_matches('-').chars().take(32).collect();
    if base.is_empty() || base == OFFICIAL || base == LOCAL || !valid_source_id(&base) {
        base = format!("source-{base}").trim_end_matches('-').to_owned();
    }
    let mut id = base.clone();
    let mut n = 2;
    while taken(&id) || id == OFFICIAL || id == LOCAL {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

impl Sources {
    /// The sources in `configured`, from their caches under `dir`.
    pub fn open(dir: PathBuf, key: Option<&str>, configured: &[CatalogSource]) -> Self {
        let sources = Self {
            dir,
            key: key.map(str::to_owned),
            state: RwLock::new(State::default()),
            refreshing: tokio::sync::Mutex::new(()),
            changed: tokio::sync::watch::Sender::new(0),
            local: None,
        };
        sources.assemble(configured.to_vec());
        sources
    }

    /// Offer the templates in `local` too.
    #[must_use]
    pub fn with_local(mut self, local: LocalTemplates) -> Self {
        self.local = Some(local);
        self.reload();
        self
    }

    pub fn local(&self) -> Option<&LocalTemplates> {
        self.local.as_ref()
    }

    /// Assemble again from what is on disk: after a local template came or
    /// went.
    pub fn reload(&self) {
        let configured = self.state.read().expect("not poisoned").configured.clone();
        self.assemble(configured);
    }

    /// The catalog as it stands.
    pub fn catalog(&self) -> Arc<Catalog> {
        self.state.read().expect("not poisoned").catalog.clone()
    }

    pub fn statuses(&self) -> Vec<SourceStatus> {
        self.state.read().expect("not poisoned").statuses.clone()
    }

    /// Counts up each time the catalog changes.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Follow `config.json`'s sources: assembled again only when they
    /// differ from the ones in use.
    pub fn configure(&self, configured: &[CatalogSource]) {
        if self.state.read().expect("not poisoned").configured == configured {
            return;
        }
        self.assemble(configured.to_vec());
    }

    fn cache_file(&self, id: &str) -> Option<PathBuf> {
        valid_source_id(id).then(|| self.dir.join(format!("{id}.json")))
    }

    /// The cached copy of `source`, if there is one for its URL.
    fn cached(&self, source: &CatalogSource) -> Option<Cached> {
        let path = self.cache_file(&source.id)?;
        let text = std::fs::read_to_string(&path).ok()?;
        let cached: Cached = match serde_json::from_str(&text) {
            Ok(cached) => cached,
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "a catalog cache is not readable and is ignored");
                return None;
            }
        };
        (cached.schema_version == CACHE_SCHEMA_VERSION && cached.url == source.url)
            .then_some(cached)
    }

    fn write(&self, id: &str, cached: &Cached) -> Result<(), String> {
        let path = self
            .cache_file(id)
            .ok_or_else(|| format!("{id:?} is not a usable source id"))?;
        std::fs::create_dir_all(&self.dir)
            .and_then(|()| {
                write_atomically(
                    &path,
                    &serde_json::to_vec_pretty(cached).expect("serialisable"),
                )
            })
            .map_err(|e| format!("{} cannot be written: {e}", path.display()))
    }

    /// One source's catalog: for the official source the newer of the bundled
    /// copy and a cached copy whose signature holds.
    fn read_source(&self, source: &CatalogSource) -> (Catalog, SourceStatus) {
        let official = source.id == OFFICIAL;
        let mut status = SourceStatus {
            id: source.id.clone(),
            url: source.url.clone(),
            official,
            trusted: official,
            enabled: source.enabled,
            from: CatalogFrom::Nothing,
            fetched_at: None,
            updated_at: None,
            entries: 0,
            skipped: 0,
            problem: None,
        };
        if !source.enabled {
            return (Catalog::default(), status);
        }
        let cached = self.cached(source);
        if let Some(cached) = &cached {
            status.fetched_at = Some(cached.fetched_at);
        }
        let cached = cached.filter(|c| {
            !official
                || match verify(self.key.as_deref(), &c.index, c.signature.as_deref()) {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::warn!(error = %e, "the cached official catalog is ignored");
                        false
                    }
                }
        });
        let bundled_at = updated_at(seed::INDEX);
        let use_cache = match &cached {
            Some(c) if official => updated_at(&c.index) >= bundled_at,
            Some(_) => true,
            None => false,
        };
        let catalog = if use_cache {
            let cached = cached.expect("checked above");
            status.from = CatalogFrom::Cache;
            status.updated_at = updated_at(&cached.index);
            Catalog::read(&source.id, official, &cached.index, |url| {
                cached.entries.get(url).map(|t| t.as_bytes().to_vec())
            })
        } else if official {
            status.from = CatalogFrom::Bundled;
            status.updated_at = bundled_at;
            Ok(Catalog::bundled().clone())
        } else {
            Ok(Catalog::default())
        };
        let catalog = catalog.unwrap_or_else(|e| Catalog {
            entries: Vec::new(),
            skipped: vec![Skipped {
                id: source.id.clone(),
                reason: e,
            }],
        });
        status.entries = catalog.entries.len();
        status.skipped = catalog.skipped.len();
        (catalog, status)
    }

    fn assemble(&self, configured: Vec<CatalogSource>) {
        let mut catalog = Catalog::default();
        let mut statuses = Vec::new();
        for source in &configured {
            let (one, status) = self.read_source(source);
            catalog.entries.extend(one.entries);
            catalog.skipped.extend(one.skipped);
            statuses.push(status);
        }
        if let Some(local) = &self.local {
            let (entries, skipped) = local.entries();
            catalog.entries.extend(entries);
            catalog.skipped.extend(skipped);
        }
        catalog
            .entries
            .sort_by(|a, b| a.listed.name.cmp(&b.listed.name));
        let mut state = self.state.write().expect("not poisoned");
        for status in &mut statuses {
            status.problem = state.problems.get(&status.id).cloned();
        }
        state.configured = configured;
        state.catalog = Arc::new(catalog);
        state.statuses = statuses;
        drop(state);
        self.changed.send_modify(|n| *n += 1);
    }

    /// Fetch every enabled source not fetched within `interval`, or every
    /// one with `force`. A source that fails keeps the copy it had.
    pub async fn refresh(&self, force: bool, interval: Duration) {
        match HttpFetch::new() {
            Ok(fetch) => self.refresh_with(&fetch, force, interval).await,
            Err(e) => tracing::warn!(error = %e, "the catalog cannot be fetched"),
        }
    }

    pub(crate) async fn refresh_with(&self, fetch: &impl Fetch, force: bool, interval: Duration) {
        let _one_at_a_time = self.refreshing.lock().await;
        let (configured, mut problems) = {
            let state = self.state.read().expect("not poisoned");
            (state.configured.clone(), state.problems.clone())
        };
        problems.retain(|id, _| configured.iter().any(|s| &s.id == id));
        for source in configured.iter().filter(|s| s.enabled) {
            let cached = self.cached(source);
            let due = force
                || cached.as_ref().is_none_or(|c| {
                    let age = Utc::now().signed_duration_since(c.fetched_at);
                    age.to_std().map_or(true, |age| age >= interval)
                });
            if !due {
                continue;
            }
            if source.id == OFFICIAL && self.key.is_none() {
                // No key, nothing that could be accepted: not even asked.
                continue;
            }
            match self.fetch_source(fetch, source, cached).await {
                Ok(()) => {
                    tracing::info!(source = %source.id, "catalog source refreshed");
                    problems.remove(&source.id);
                }
                Err(e) => {
                    tracing::warn!(source = %source.id, error = %e, "catalog source not refreshed");
                    problems.insert(source.id.clone(), e);
                }
            }
        }
        self.state.write().expect("not poisoned").problems = problems;
        let configured = self.state.read().expect("not poisoned").configured.clone();
        self.assemble(configured);
    }

    async fn fetch_source(
        &self,
        fetch: &impl Fetch,
        source: &CatalogSource,
        cached: Option<Cached>,
    ) -> Result<(), String> {
        let official = source.id == OFFICIAL;
        let index_url =
            Url::parse(&source.url).map_err(|e| format!("{} is not a URL: {e}", source.url))?;
        allowed_url(&index_url)?;
        let etag = cached.as_ref().and_then(|c| c.etag.as_deref());
        let (index, etag) = match fetch.get(&index_url, etag, INDEX_LIMIT).await? {
            Fetched::NotModified => {
                let mut cached = cached.ok_or("the server answered 304 to a first request")?;
                cached.fetched_at = Utc::now();
                return self.write(&source.id, &cached);
            }
            Fetched::Body { bytes, etag } => (
                String::from_utf8(bytes).map_err(|_| "the index is not UTF-8")?,
                etag,
            ),
        };

        let signature = if official {
            let mut signature_url = index_url.clone();
            signature_url.set_path(&format!("{}.minisig", index_url.path()));
            let signature = match fetch.get(&signature_url, None, SIGNATURE_LIMIT).await? {
                Fetched::Body { bytes, .. } => {
                    String::from_utf8(bytes).map_err(|_| "the signature is not UTF-8")?
                }
                Fetched::NotModified => return Err("the signature answered 304".into()),
            };
            verify(self.key.as_deref(), &index, Some(&signature))?;
            let fetched_at = updated_at(&index);
            let in_use = cached
                .as_ref()
                .filter(|c| verify(self.key.as_deref(), &c.index, c.signature.as_deref()).is_ok())
                .and_then(|c| updated_at(&c.index))
                .max(updated_at(seed::INDEX));
            if fetched_at < in_use {
                return Err(
                    "the fetched official index is older than the one in use and is refused".into(),
                );
            }
            Some(signature)
        } else {
            None
        };

        let parsed: Value =
            serde_json::from_str(&index).map_err(|e| format!("the index is not valid: {e}"))?;
        let mut entries = BTreeMap::new();
        for raw in parsed["entries"].as_array().into_iter().flatten() {
            let (Some(entry_url), Some(hash)) =
                (raw["entryUrl"].as_str(), raw["entryHash"].as_str())
            else {
                continue;
            };
            if let Some(text) = cached.as_ref().and_then(|c| c.entries.get(entry_url))
                && entry_hash(text.as_bytes()) == hash
            {
                entries.insert(entry_url.to_owned(), text.clone());
                continue;
            }
            let url = match index_url.join(entry_url) {
                Ok(url) if url.origin() == index_url.origin() => url,
                // Left out; reading the index skips it with its reason.
                _ => continue,
            };
            match fetch.get(&url, None, ENTRY_LIMIT).await {
                Ok(Fetched::Body { bytes, .. }) => {
                    if let Ok(text) = String::from_utf8(bytes) {
                        entries.insert(entry_url.to_owned(), text);
                    }
                }
                Ok(Fetched::NotModified) => {}
                Err(e) => {
                    tracing::warn!(entry = %entry_url, error = %e, "a catalog entry cannot be fetched")
                }
            }
        }
        // Readable as a whole before it replaces anything.
        Catalog::read(&source.id, official, &index, |url| {
            entries.get(url).map(|t| t.as_bytes().to_vec())
        })?;
        self.write(
            &source.id,
            &Cached {
                schema_version: CACHE_SCHEMA_VERSION,
                url: source.url.clone(),
                etag,
                fetched_at: Utc::now(),
                index,
                signature,
                entries,
            },
        )
    }

    /// Delete `id`'s cached copy, once the source is gone.
    pub fn forget(&self, id: &str) {
        if let Some(path) = self.cache_file(id)
            && let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(file = %path.display(), error = %e, "a catalog cache stays on disk");
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;
    use crate::config::Extra;

    /// Files by URL, and every request made.
    #[derive(Default)]
    struct Files {
        files: Mutex<HashMap<String, (Vec<u8>, String)>>,
        asked: Mutex<Vec<(String, Option<String>)>>,
    }

    impl Files {
        fn put(&self, url: &str, body: &str) {
            let etag = format!("\"{}\"", entry_hash(body.as_bytes()));
            self.files
                .lock()
                .unwrap()
                .insert(url.to_owned(), (body.as_bytes().to_vec(), etag));
        }
        fn asked(&self) -> Vec<(String, Option<String>)> {
            std::mem::take(&mut self.asked.lock().unwrap())
        }
    }

    impl Fetch for Files {
        async fn get(
            &self,
            url: &Url,
            etag: Option<&str>,
            limit: usize,
        ) -> Result<Fetched, String> {
            self.asked
                .lock()
                .unwrap()
                .push((url.to_string(), etag.map(str::to_owned)));
            let files = self.files.lock().unwrap();
            let (bytes, tag) = files
                .get(url.as_str())
                .ok_or(format!("{url} answered 404"))?;
            if bytes.len() > limit {
                return Err("too large".into());
            }
            if etag == Some(tag.as_str()) {
                return Ok(Fetched::NotModified);
            }
            Ok(Fetched::Body {
                bytes: bytes.clone(),
                etag: Some(tag.clone()),
            })
        }
    }

    fn temp_dir() -> PathBuf {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "mcp-hub-catalog-{}",
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn source(id: &str, url: &str) -> CatalogSource {
        CatalogSource {
            id: id.into(),
            url: url.into(),
            // What the file says is not what decides.
            trusted: true,
            enabled: true,
            extra: Extra::new(),
        }
    }

    const FS: &str = include_str!("../../../../catalog/entries/filesystem.json");

    fn index(version: &str, updated: &str, entry: &str) -> String {
        let entry_text = entry_with_version(version);
        let hash = entry_hash(entry_text.as_bytes());
        serde_json::json!({
            "schemaVersion": 1,
            "updatedAt": updated,
            "entries": [
                { "id": "filesystem", "version": version, "name": "Filesystem", "entryUrl": entry, "entryHash": hash }
            ]
        })
        .to_string()
    }

    fn entry_with_version(version: &str) -> String {
        let mut entry: Value = serde_json::from_str(FS).unwrap();
        entry["version"] = Value::String(version.into());
        entry.to_string()
    }

    struct Keys {
        public: String,
        secret: minisign::SecretKey,
        pk: minisign::PublicKey,
    }

    fn keys() -> Keys {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        Keys {
            public: pair.pk.to_box().unwrap().into_string(),
            secret: pair.sk,
            pk: pair.pk,
        }
    }

    fn sign(keys: &Keys, text: &str) -> String {
        minisign::sign(
            Some(&keys.pk),
            &keys.secret,
            std::io::Cursor::new(text.as_bytes()),
            Some("mcp-hub catalog"),
            None,
        )
        .unwrap()
        .into_string()
    }

    const DAY: Duration = Duration::from_secs(24 * 3600);

    #[tokio::test]
    async fn a_third_party_source_is_fetched_cached_and_never_trusted() {
        let dir = temp_dir();
        let url = "https://catalog.example.com/c/index.json";
        let files = Files::default();
        files.put(
            url,
            &index("2.0.0", "2026-12-01T00:00:00Z", "entries/fs.json"),
        );
        files.put(
            "https://catalog.example.com/c/entries/fs.json",
            &entry_with_version("2.0.0"),
        );
        let configured = [source("example", url)];
        let sources = Sources::open(dir.clone(), None, &configured);
        assert!(sources.catalog().entries.is_empty());
        assert_eq!(sources.statuses()[0].from, CatalogFrom::Nothing);

        sources.refresh_with(&files, false, DAY).await;
        let catalog = sources.catalog();
        assert_eq!(catalog.entries.len(), 1);
        assert!(
            !catalog.entries[0].trusted,
            "a source is never trusted by its config"
        );
        assert_eq!(catalog.entries[0].template.version, "2.0.0");
        assert_eq!(files.asked().len(), 2);

        // Fresh enough: not asked again. Forced: asked with its ETag.
        sources.refresh_with(&files, false, DAY).await;
        assert!(files.asked().is_empty());
        sources.refresh_with(&files, true, DAY).await;
        let asked = files.asked();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].1.is_some(), "If-None-Match is sent");

        // Offline: the cache alone, in a new process.
        let again = Sources::open(dir.clone(), None, &configured);
        assert_eq!(again.catalog().entries.len(), 1);
        assert_eq!(again.statuses()[0].from, CatalogFrom::Cache);

        // A failure keeps the copy in use and says why.
        let broken = Files::default();
        sources.refresh_with(&broken, true, DAY).await;
        assert_eq!(sources.catalog().entries.len(), 1);
        assert!(
            sources.statuses()[0]
                .problem
                .as_deref()
                .unwrap()
                .contains("404")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn the_official_index_needs_its_signature_and_is_never_rolled_back() {
        let dir = temp_dir();
        let url = "https://hub.example.com/catalog/index.json";
        let keys = keys();
        let files = Files::default();
        let newer = index("9.0.0", "2099-01-01T00:00:00Z", "entries/filesystem.json");
        files.put(url, &newer);
        files.put(
            "https://hub.example.com/catalog/entries/filesystem.json",
            &entry_with_version("9.0.0"),
        );
        let configured = [source(OFFICIAL, url)];

        // Unsigned: refused, the bundled catalog stays.
        let sources = Sources::open(dir.clone(), Some(&keys.public), &configured);
        sources.refresh_with(&files, true, DAY).await;
        assert_eq!(sources.statuses()[0].from, CatalogFrom::Bundled);
        assert!(sources.statuses()[0].problem.is_some());

        // Signed by another key: refused.
        let other = self::keys();
        files.put(&format!("{url}.minisig"), &sign(&other, &newer));
        sources.refresh_with(&files, true, DAY).await;
        assert_eq!(sources.statuses()[0].from, CatalogFrom::Bundled);
        assert!(
            sources.statuses()[0]
                .problem
                .as_deref()
                .unwrap()
                .contains("signature")
        );

        // Signed by the app's key: taken, and trusted.
        files.put(&format!("{url}.minisig"), &sign(&keys, &newer));
        sources.refresh_with(&files, true, DAY).await;
        let status = &sources.statuses()[0];
        assert_eq!(status.from, CatalogFrom::Cache, "{status:?}");
        assert!(status.problem.is_none());
        let fs = sources
            .catalog()
            .find(OFFICIAL, "filesystem")
            .cloned()
            .unwrap();
        assert_eq!(fs.template.version, "9.0.0");
        assert!(fs.trusted);

        // An older index, even signed, does not replace it.
        let older = index("8.0.0", "2098-01-01T00:00:00Z", "entries/filesystem.json");
        files.put(url, &older);
        files.put(&format!("{url}.minisig"), &sign(&keys, &older));
        sources.refresh_with(&files, true, DAY).await;
        assert!(
            sources.statuses()[0]
                .problem
                .as_deref()
                .unwrap()
                .contains("older")
        );
        assert_eq!(
            sources
                .catalog()
                .find(OFFICIAL, "filesystem")
                .unwrap()
                .template
                .version,
            "9.0.0"
        );

        // A cache tampered with on disk is not used; nor without the key.
        let file = dir.join("official.json");
        let text = std::fs::read_to_string(&file)
            .unwrap()
            .replace("9.0.0", "9.0.1");
        std::fs::write(&file, text).unwrap();
        let reopened = Sources::open(dir.clone(), Some(&keys.public), &configured);
        assert_eq!(reopened.statuses()[0].from, CatalogFrom::Bundled);
        let keyless = Sources::open(dir.clone(), None, &configured);
        assert_eq!(keyless.statuses()[0].from, CatalogFrom::Bundled);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn without_a_key_the_official_source_is_not_even_asked() {
        let dir = temp_dir();
        let files = Files::default();
        let sources = Sources::open(
            dir.clone(),
            None,
            &[source(OFFICIAL, "https://hub.example.com/index.json")],
        );
        sources.refresh_with(&files, true, DAY).await;
        assert!(files.asked().is_empty());
        assert_eq!(sources.statuses()[0].from, CatalogFrom::Bundled);
        assert!(!sources.catalog().entries.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn entries_stay_on_the_index_origin_and_plain_http_stays_local() {
        let dir = temp_dir();
        let url = "https://catalog.example.com/index.json";
        let files = Files::default();
        files.put(
            url,
            &index(
                "1.0.0",
                "2026-12-01T00:00:00Z",
                "https://elsewhere.example.org/fs.json",
            ),
        );
        files.put(
            "https://elsewhere.example.org/fs.json",
            &entry_with_version("1.0.0"),
        );
        let sources = Sources::open(dir.clone(), None, &[source("example", url)]);
        sources.refresh_with(&files, true, DAY).await;
        assert!(
            !files.asked().iter().any(|(u, _)| u.contains("elsewhere")),
            "another origin is never asked"
        );
        assert!(sources.catalog().entries.is_empty());
        assert_eq!(sources.catalog().skipped.len(), 1);

        assert!(allowed_url(&Url::parse("http://catalog.example.com/i.json").unwrap()).is_err());
        assert!(allowed_url(&Url::parse("http://127.0.0.1:8080/i.json").unwrap()).is_ok());
        assert!(allowed_url(&Url::parse("file:///etc/passwd").unwrap()).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_slh_dsa_signature_fits_the_limit_and_verifies() {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::SlhDsa)
            .unwrap();
        let public = pair.pk.to_box().unwrap().into_string();
        let index = seed::INDEX;
        let signature = minisign::sign(
            None,
            &pair.sk,
            std::io::Cursor::new(index.as_bytes()),
            Some("mcp-hub catalog 2026-12-15T00:00:00Z"),
            None,
        )
        .unwrap()
        .into_string();
        assert!(
            signature.len() <= SIGNATURE_LIMIT,
            "{} bytes",
            signature.len()
        );
        verify(Some(&public), index, Some(&signature)).unwrap();
    }

    #[test]
    fn the_official_key_is_readable() {
        let key = OFFICIAL_KEY.expect("the official key is set");
        let error = verify(Some(key), seed::INDEX, Some("not a signature")).unwrap_err();
        assert!(error.contains("signature cannot be read"), "{error}");
    }

    #[test]
    fn source_ids_are_file_names() {
        let url = Url::parse("https://SAP.Example.com/catalog/index.json").unwrap();
        assert_eq!(source_id_for(&url, |_| false), "sap-example-com");
        assert_eq!(
            source_id_for(&url, |id| id == "sap-example-com"),
            "sap-example-com-2"
        );
        assert!(valid_source_id("official"));
        assert!(!valid_source_id("../x"));
        assert!(!valid_source_id("A"));
        assert!(!valid_source_id(""));
        let local = Url::parse("http://127.0.0.1:8080/index.json").unwrap();
        assert!(valid_source_id(&source_id_for(&local, |_| false)));
        let named_local = Url::parse("https://local/index.json").unwrap();
        assert_eq!(source_id_for(&named_local, |_| false), "source-local");
    }

    #[tokio::test]
    async fn the_http_fetch_sends_the_etag_and_limits_the_size() {
        use axum::http::{HeaderMap, StatusCode, header};
        use axum::routing::get;

        async fn index(headers: HeaderMap) -> (StatusCode, HeaderMap, String) {
            let mut out = HeaderMap::new();
            out.insert(header::ETAG, "\"v1\"".parse().unwrap());
            if headers
                .get(header::IF_NONE_MATCH)
                .is_some_and(|v| v == "\"v1\"")
            {
                return (StatusCode::NOT_MODIFIED, out, String::new());
            }
            (StatusCode::OK, out, "{}".into())
        }
        let app = axum::Router::new()
            .route("/index.json", get(index))
            .route("/big.json", get(|| async { "x".repeat(4096) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let fetch = HttpFetch::new().unwrap();
        let url = Url::parse(&format!("http://{address}/index.json")).unwrap();
        let Fetched::Body { bytes, etag } = fetch.get(&url, None, 1024).await.unwrap() else {
            panic!("a body first");
        };
        assert_eq!(bytes, b"{}");
        assert_eq!(etag.as_deref(), Some("\"v1\""));
        assert!(matches!(
            fetch.get(&url, Some("\"v1\""), 1024).await.unwrap(),
            Fetched::NotModified
        ));
        let big = Url::parse(&format!("http://{address}/big.json")).unwrap();
        assert!(
            fetch
                .get(&big, None, 1024)
                .await
                .unwrap_err()
                .contains("larger")
        );
    }
}
