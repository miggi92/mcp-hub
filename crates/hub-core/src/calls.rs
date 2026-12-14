//! The call log: one record per request and its answer, bounded, at a capture
//! level the user controls (ADR-0014, ADR-0036, BACKEND.md §8.2,
//! DATA-MODEL.md §9).
//!
//! Payloads can hold anything the user's systems hold, so the level is checked
//! before a payload is copied: at `summary` only its size is measured, by
//! serialising into a counter that keeps nothing. Every buffer is capped in
//! entries and in bytes, and a single payload is cut at `maxPayloadBytes`
//! before it is kept, so one huge result cannot push out the whole history.
//!
//! What a server's run must not show is masked before anything is kept
//! (ADR-0039): in payloads, in raw frames, and in the error of a failed call.
//!
//! At `trace` the raw JSON-RPC frames are kept too (ADR-0042): each with the
//! call it belongs to, matched by its JSON-RPC id, or else in a short stream
//! per server.
//!
//! A server that writes its calls to disk has each finished call appended to
//! its files, and gets the newest of them back when the hub starts (ADR-0046).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use tokio::sync::broadcast;
use zeroize::Zeroizing;

use crate::call_files::{CallFiles, Policy};
use crate::config::{CallLogSettings, CaptureLevel, ServerCallLog};
use crate::ids::ServerId;
use crate::redact::Redactor;
use crate::registry::ErrorRecord;

/// A record's identity: a ULID, monotonic within the hub, usable as a cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallId(u128);

impl CallId {
    fn last() -> &'static Mutex<u128> {
        static LAST: Mutex<u128> = Mutex::new(0);
        &LAST
    }

    /// Never hand out an id at or below one read back from disk.
    fn observe(id: Self) {
        let mut last = Self::last().lock().unwrap_or_else(|e| e.into_inner());
        *last = (*last).max(id.0);
    }

    fn next() -> Self {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
            & ((1u128 << 48) - 1);
        let mut random = [0u8; 10];
        // Uniqueness comes from the counter below; randomness only spreads ids.
        let _ = getrandom::fill(&mut random);
        let mut value = millis << 80;
        for (i, byte) in random.iter().enumerate() {
            value |= u128::from(*byte) << (8 * (9 - i));
        }
        let mut last = Self::last().lock().unwrap_or_else(|e| e.into_inner());
        if value <= *last {
            value = *last + 1;
        }
        *last = value;
        Self(value)
    }

    pub fn parse(s: &str) -> Option<Self> {
        const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        if s.len() != 26 {
            return None;
        }
        let mut value: u128 = 0;
        for (i, byte) in s.bytes().enumerate() {
            let digit = CROCKFORD.iter().position(|c| *c == byte)? as u128;
            if i == 0 && digit > 7 {
                return None;
            }
            value = (value << 5) | digit;
        }
        Some(Self(value))
    }
}

impl fmt::Display for CallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        for i in 0..26 {
            let shift = 5 * (25 - i);
            let c = CROCKFORD[((self.0 >> shift) & 0x1f) as usize];
            write!(f, "{}", char::from(c))?;
        }
        Ok(())
    }
}

impl Serialize for CallId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for CallId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom("not a call id"))
    }
}

/// Who asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Origin {
    /// A connected client; its name as it introduced itself, if it did.
    #[serde(rename_all = "camelCase")]
    Client { client_name: Option<String> },
    /// The tool runner (M4).
    Manual,
    /// The hub itself: the handshake, listing, health checks. Recorded only at
    /// `trace` (ADR-0036).
    Hub,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallKind {
    ToolCall,
    ResourceRead,
    PromptGet,
    ListTools,
    Ping,
    Initialize,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    InFlight,
    Ok,
    /// The server answered with `isError: true`: a round trip that reports a
    /// failure, not a failed round trip.
    ToolError,
    /// The server answered with a JSON-RPC error.
    ProtocolError,
    Timeout,
    Cancelled,
    TransportError,
}

/// A payload as kept: complete, or cut at `maxPayloadBytes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Payload {
    /// The JSON as it went over the wire, or, when cut, the start of its text
    /// as a string.
    pub json: Value,
    /// How many bytes were dropped; 0 when complete.
    pub truncated_bytes: u64,
    /// How many values were masked (ADR-0039).
    pub redactions: u32,
}

/// One raw JSON-RPC message between the hub and a server, kept at `trace`
/// (ADR-0042). Masked and cut like a payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    /// Sent by the hub, rather than by the server.
    pub outgoing: bool,
    pub at: DateTime<Utc>,
    /// The method of a request or notification; `None` for an answer.
    pub method: Option<String>,
    /// Its size on the wire.
    pub bytes: u64,
    pub message: Payload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallRecord {
    pub id: CallId,
    pub server_id: ServerId,
    /// Kept with the record, so a removed server's history still reads.
    pub alias: String,
    pub origin: Origin,
    pub kind: CallKind,
    pub method: String,
    /// The tool, resource or prompt as the client named it.
    pub target: Option<String>,
    /// What it was routed to on the server.
    pub original_target: Option<String>,
    pub started_at: DateTime<Utc>,
    /// `None` while in flight.
    pub duration_ms: Option<u64>,
    pub outcome: Outcome,
    /// `None` below `full`.
    pub request: Option<Payload>,
    pub response: Option<Payload>,
    /// The raw frames of the call at `trace`, oldest first; `None` below it
    /// (ADR-0042).
    pub frames: Option<Vec<Frame>>,
    /// Frames of this call not kept, past `MAX_FRAMES_PER_CALL`.
    pub dropped_frames: u32,
    /// Recorded at every level but `off`.
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub error: Option<ErrorRecord>,
    pub pinned: bool,
    /// Read back from disk when the hub started: from an earlier run
    /// (ADR-0046).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restored: bool,
}

impl CallRecord {
    /// The record without its payloads, as lists and live updates carry it.
    pub fn summary(&self) -> Self {
        Self {
            request: None,
            response: None,
            frames: None,
            ..self.clone()
        }
    }

    /// What one line in a console shows: never a payload.
    pub fn line(&self) -> String {
        let target = self.target.as_deref().unwrap_or(&self.method);
        let took = self
            .duration_ms
            .map_or_else(|| "…".to_owned(), |ms| format!("{ms} ms"));
        let error = self
            .error
            .as_ref()
            .map(|e| format!(" — {}", e.message))
            .unwrap_or_default();
        format!(
            "{} {:?} {took}, {} B out, {} B back{error}",
            target, self.outcome, self.request_bytes, self.response_bytes
        )
    }
}

/// What a caller says about a call before it is sent.
#[derive(Debug, Clone)]
pub struct NewCall {
    pub origin: Origin,
    pub kind: CallKind,
    pub method: &'static str,
    pub target: Option<String>,
    pub original_target: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinError {
    /// No such record, or it was evicted.
    NotFound,
    /// `maxPinnedPerServer` reached; unpin one first.
    Limit(u32),
}

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("there is no such call in the log"),
            Self::Limit(n) => write!(f, "{n} calls of this server are pinned already"),
        }
    }
}

impl std::error::Error for PinError {}

/// How full one server's buffer is, for "N of M" in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub entries: usize,
    pub max_entries: u32,
    pub bytes: u64,
    pub max_bytes: u64,
    pub pinned: u32,
    pub max_pinned: u32,
}

/// Which records `list` returns.
#[derive(Debug, Clone, Default)]
pub struct CallFilter {
    pub server: Option<ServerId>,
    /// Only records newer than this one: a cursor for following live.
    pub after: Option<CallId>,
    /// The newest this many; all when `None`.
    pub limit: Option<usize>,
}

/// How full the whole log is, against `maxBytesTotal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TotalUsage {
    pub entries: usize,
    pub bytes: u64,
    pub max_bytes: u64,
    pub pinned: u32,
}

/// A call as it starts and as it ends, without its payloads.
#[derive(Debug, Clone)]
pub enum CallEvent {
    Started(CallRecord),
    Finished(CallRecord),
}

impl CallEvent {
    pub fn record(&self) -> &CallRecord {
        match self {
            Self::Started(record) | Self::Finished(record) => record,
        }
    }
}

/// Room a record takes besides its payloads and strings: an estimate, so the
/// byte caps bound memory, not exactly count it.
const RECORD_OVERHEAD: u64 = 256;

/// Room a frame takes besides its message.
const FRAME_OVERHEAD: u64 = 64;

/// Frames one call keeps; a long run of progress notifications is cut here,
/// and the record says how many were dropped (ADR-0042).
pub const MAX_FRAMES_PER_CALL: usize = 64;

/// Frames that belong to no call — notifications, the server's own requests
/// — kept per server, each cut at `STREAM_FRAME_BYTES`. Together at most
/// 800 KiB a server, outside the record caps (ADR-0042).
pub const STREAM_FRAMES: usize = 200;
pub const STREAM_FRAME_BYTES: u64 = 4 * 1024;

/// The longest method name a frame keeps.
const MAX_METHOD: usize = 200;

/// Live updates a UI may fall behind on; it re-lists after `Lagged`.
const EVENT_BUFFER: usize = 1024;

pub struct CallLog {
    inner: Mutex<Inner>,
    events: broadcast::Sender<CallEvent>,
}

#[derive(Default)]
struct Inner {
    settings: CallLogSettings,
    /// Per-server levels from `config.json`; absent means the default.
    overrides: HashMap<ServerId, CaptureLevel>,
    rings: HashMap<ServerId, Ring>,
    /// What each server's current run must not show.
    redactors: HashMap<ServerId, Arc<Redactor>>,
    /// Bytes of unpinned records across all servers.
    total: u64,
    /// Each configured server's retention and cap on disk (ADR-0046).
    policies: HashMap<ServerId, Policy>,
    /// The servers whose calls are written to disk.
    writing: HashSet<ServerId>,
    /// The writer, once the hub has a directory for it.
    files: Option<Arc<CallFiles>>,
}

/// Where a server's calls go on disk, and how much is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskStatus {
    pub writing: bool,
    /// `None` when this hub has no place for the files.
    pub dir: Option<std::path::PathBuf>,
    pub retention_days: u32,
    pub max_bytes: u64,
    pub bytes: u64,
}

#[derive(Default)]
struct Ring {
    records: VecDeque<Stored>,
    /// Bytes and count of the unpinned records.
    bytes: u64,
    unpinned: usize,
    pinned: u32,
    /// Frames that belong to no call, oldest first.
    stream: VecDeque<Frame>,
}

struct Stored {
    record: CallRecord,
    size: u64,
    /// The JSON-RPC ids the hub sent this call's requests under, as JSON
    /// text; more than one when a list is paged.
    rpc_ids: Vec<String>,
    /// Progress tokens its requests carried.
    progress: Vec<String>,
}

/// What a frame says about itself, read without keeping anything else of it.
#[derive(Default, Deserialize)]
struct Head {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<HeadParams>,
}

#[derive(Default, Deserialize)]
struct HeadParams {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    uri: Option<String>,
    #[serde(default, rename = "_meta")]
    meta: Option<HeadMeta>,
    #[serde(default, rename = "progressToken")]
    progress_token: Option<Value>,
    #[serde(default, rename = "requestId")]
    request_id: Option<Value>,
}

#[derive(Default, Deserialize)]
struct HeadMeta {
    #[serde(default, rename = "progressToken")]
    progress_token: Option<Value>,
}

impl Default for CallLog {
    fn default() -> Self {
        Self::new(CallLogSettings::default())
    }
}

impl fmt::Debug for CallLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallLog").finish_non_exhaustive()
    }
}

impl CallLog {
    pub fn new(settings: CallLogSettings) -> Self {
        Self {
            inner: Mutex::new(Inner {
                settings,
                ..Inner::default()
            }),
            events: broadcast::channel(EVENT_BUFFER).0,
        }
    }

    /// Apply new settings at once: the default level, and the caps, which
    /// evict what no longer fits.
    pub fn configure(&self, settings: CallLogSettings) {
        let mut inner = self.lock();
        inner.settings = settings;
        let ids: Vec<ServerId> = inner.rings.keys().cloned().collect();
        for id in &ids {
            inner.enforce_server(id);
        }
        inner.enforce_total();
    }

    /// The level `config.json` sets for one server; `None` for the default.
    pub fn set_override(&self, server: &ServerId, level: Option<CaptureLevel>) {
        let mut inner = self.lock();
        match level {
            Some(level) => inner.overrides.insert(server.clone(), level),
            None => inner.overrides.remove(server),
        };
    }

    /// A server's call-log settings for disk: whether it writes, and what its
    /// files are held to. `None` when it is removed.
    pub fn set_disk(&self, server: &ServerId, settings: Option<&ServerCallLog>) {
        let mut inner = self.lock();
        let policy = settings.map(|s| Policy {
            retention_days: s.retention_days,
            max_bytes: s.max_file_bytes,
        });
        match (settings, policy) {
            (Some(settings), Some(policy)) => {
                inner.policies.insert(server.clone(), policy);
                if settings.persist_to_disk {
                    inner.writing.insert(server.clone());
                } else {
                    inner.writing.remove(server);
                }
            }
            _ => {
                inner.policies.remove(server);
                inner.writing.remove(server);
            }
        }
        if let Some(files) = &inner.files {
            files.set_policy(server, policy);
        }
    }

    /// Start writing to `dir`: prune what is there, and read back the newest
    /// calls of every server that writes (ADR-0046). Once per log.
    pub fn open_files(&self, dir: &std::path::Path) -> std::io::Result<()> {
        let (policies, writing, max_entries, max_bytes) = {
            let inner = self.lock();
            if inner.files.is_some() {
                return Ok(());
            }
            (
                inner.policies.clone(),
                inner.writing.clone(),
                inner.settings.max_entries_per_server as usize,
                inner.settings.max_bytes_per_server,
            )
        };
        let files = Arc::new(CallFiles::open(dir, policies)?);
        let mut restored = Vec::new();
        for server in &writing {
            restored.extend(files.restore(server, max_entries, max_bytes));
        }
        restored.sort_by_key(|r| r.id);
        let mut inner = self.lock();
        if let Some(newest) = restored.last() {
            CallId::observe(newest.id);
            tracing::info!(
                calls = restored.len(),
                "calls of an earlier run read back from disk"
            );
        }
        for record in restored {
            inner.insert(record);
        }
        inner.files = Some(files);
        Ok(())
    }

    /// Where a server's calls go on disk.
    pub fn disk(&self, server: &ServerId) -> DiskStatus {
        let (writing, policy, files) = {
            let inner = self.lock();
            (
                inner.writing.contains(server),
                inner.policies.get(server).copied(),
                inner.files.clone(),
            )
        };
        let defaults = ServerCallLog::default();
        DiskStatus {
            writing,
            dir: files.as_ref().map(|f| f.dir().to_owned()),
            retention_days: policy.map_or(defaults.retention_days, |p| p.retention_days),
            max_bytes: policy.map_or(defaults.max_file_bytes, |p| p.max_bytes),
            bytes: files.map_or(0, |f| f.bytes(server)),
        }
    }

    /// Delete one server's files on disk, or all, after what is queued is
    /// written. How many went.
    pub fn delete_files(&self, server: Option<&ServerId>) -> std::io::Result<usize> {
        let files = self.lock().files.clone();
        match files {
            Some(files) => files.delete(server),
            None => Ok(0),
        }
    }

    /// Wait until every finished call is on disk: for tests.
    pub fn flush_files(&self) {
        let files = self.lock().files.clone();
        if let Some(files) = files {
            files.flush();
        }
    }

    /// What a server's run must not show, from its start on; `None` once the
    /// run is over (ADR-0039).
    pub fn set_redactor(&self, server: &ServerId, redactor: Option<Arc<Redactor>>) {
        let mut inner = self.lock();
        match redactor {
            Some(redactor) => inner.redactors.insert(server.clone(), redactor),
            None => inner.redactors.remove(server),
        };
    }

    /// What the server's current run must not show; nothing when it is not
    /// running.
    pub fn redactor(&self, server: &ServerId) -> Arc<Redactor> {
        self.lock()
            .redactors
            .get(server)
            .cloned()
            .unwrap_or_default()
    }

    /// Forget `redactor`, unless a newer run has set its own since.
    pub fn clear_redactor(&self, server: &ServerId, redactor: &Arc<Redactor>) {
        let mut inner = self.lock();
        if inner
            .redactors
            .get(server)
            .is_some_and(|current| Arc::ptr_eq(current, redactor))
        {
            inner.redactors.remove(server);
        }
    }

    /// The level of every server that sets none of its own.
    pub fn default_level(&self) -> CaptureLevel {
        self.lock().settings.default_capture_level
    }

    /// Change the default level while the hub runs (`calls_set_capture_level`).
    pub fn set_default_level(&self, level: CaptureLevel) {
        self.lock().settings.default_capture_level = level;
    }

    /// The level a server's calls are captured at now.
    pub fn level(&self, server: &ServerId) -> CaptureLevel {
        self.lock().level(server)
    }

    /// Record the start of a call. `None` when nothing is captured, so the
    /// caller does nothing more. `request` is only measured below `full`.
    pub fn begin<T: Serialize + ?Sized>(
        self: &Arc<Self>,
        server: &ServerId,
        alias: &str,
        call: NewCall,
        request: Option<&T>,
    ) -> Option<CallGuard> {
        let (level, max_payload, redactor) = {
            let inner = self.lock();
            (
                inner.level(server),
                inner.settings.max_payload_bytes,
                inner.redactors.get(server).cloned().unwrap_or_default(),
            )
        };
        let recorded = match call.origin {
            Origin::Hub => level == CaptureLevel::Trace,
            Origin::Client { .. } | Origin::Manual => level != CaptureLevel::Off,
        };
        if !recorded {
            return None;
        }
        let (request_bytes, request) = match request {
            Some(request) => capture(request, level, max_payload, &redactor),
            None => (0, None),
        };
        let record = CallRecord {
            id: CallId::next(),
            server_id: server.clone(),
            alias: alias.to_owned(),
            origin: call.origin,
            kind: call.kind,
            method: call.method.to_owned(),
            target: call.target,
            original_target: call.original_target,
            started_at: Utc::now(),
            duration_ms: None,
            outcome: Outcome::InFlight,
            request,
            response: None,
            frames: (level == CaptureLevel::Trace).then(Vec::new),
            dropped_frames: 0,
            request_bytes,
            response_bytes: 0,
            error: None,
            pinned: false,
            restored: false,
        };
        let id = record.id;
        let started = record.summary();
        self.lock().insert(record);
        let _ = self.events.send(CallEvent::Started(started));
        Some(CallGuard {
            log: self.clone(),
            server: server.clone(),
            id,
            level,
            max_payload,
            redactor,
            started: Instant::now(),
            finished: false,
        })
    }

    /// Records, oldest first, without their payloads.
    pub fn list(&self, filter: &CallFilter) -> Vec<CallRecord> {
        let inner = self.lock();
        let mut found: Vec<CallRecord> = inner
            .rings
            .iter()
            .filter(|(id, _)| filter.server.as_ref().is_none_or(|s| s == *id))
            .flat_map(|(_, ring)| ring.records.iter())
            .filter(|s| filter.after.is_none_or(|after| s.record.id > after))
            .map(|s| s.record.summary())
            .collect();
        found.sort_by_key(|r| r.id);
        if let Some(limit) = filter.limit {
            let skip = found.len().saturating_sub(limit);
            found.drain(..skip);
        }
        found
    }

    /// One record with its payloads.
    pub fn get(&self, id: CallId) -> Option<CallRecord> {
        let inner = self.lock();
        inner
            .rings
            .values()
            .flat_map(|ring| ring.records.iter())
            .find(|s| s.record.id == id)
            .map(|s| s.record.clone())
    }

    /// Pin a record so eviction passes it by, or unpin it.
    pub fn pin(&self, id: CallId, pinned: bool) -> Result<(), PinError> {
        let mut inner = self.lock();
        let max_pinned = inner.settings.max_pinned_per_server;
        let (server, size) = {
            let Some((server, ring)) = inner
                .rings
                .iter_mut()
                .find(|(_, ring)| ring.records.iter().any(|s| s.record.id == id))
            else {
                return Err(PinError::NotFound);
            };
            if pinned && ring.pinned >= max_pinned {
                let stored = ring.records.iter().find(|s| s.record.id == id);
                if !stored.is_some_and(|s| s.record.pinned) {
                    return Err(PinError::Limit(max_pinned));
                }
            }
            let stored = ring
                .records
                .iter_mut()
                .find(|s| s.record.id == id)
                .ok_or(PinError::NotFound)?;
            if stored.record.pinned == pinned {
                return Ok(());
            }
            stored.record.pinned = pinned;
            let size = stored.size;
            if pinned {
                ring.pinned += 1;
                ring.unpinned -= 1;
                ring.bytes -= size;
            } else {
                ring.pinned -= 1;
                ring.unpinned += 1;
                ring.bytes += size;
            }
            (server.clone(), size)
        };
        if pinned {
            inner.total -= size;
        } else {
            inner.total += size;
            inner.enforce_server(&server);
            inner.enforce_total();
        }
        Ok(())
    }

    /// Forget the unpinned records of one server, or of all, and the frames
    /// that belong to no call. Pinned ones stay until they are unpinned. The
    /// files on disk go too (ADR-0046).
    pub fn clear(&self, server: Option<&ServerId>) -> std::io::Result<usize> {
        self.clear_memory(server);
        self.delete_files(server)
    }

    fn clear_memory(&self, server: Option<&ServerId>) {
        let mut inner = self.lock();
        let mut freed = 0;
        for (id, ring) in &mut inner.rings {
            if server.is_some_and(|s| s != id) {
                continue;
            }
            ring.records.retain(|s| s.record.pinned);
            ring.stream.clear();
            freed += ring.bytes;
            ring.bytes = 0;
            ring.unpinned = 0;
        }
        inner.total -= freed;
    }

    pub fn usage(&self, server: &ServerId) -> Usage {
        let inner = self.lock();
        let ring = inner.rings.get(server);
        Usage {
            entries: ring.map_or(0, |r| r.records.len()),
            max_entries: inner.settings.max_entries_per_server,
            bytes: ring.map_or(0, |r| r.bytes),
            max_bytes: inner.settings.max_bytes_per_server,
            pinned: ring.map_or(0, |r| r.pinned),
            max_pinned: inner.settings.max_pinned_per_server,
        }
    }

    /// Unpinned bytes across all servers.
    pub fn total_bytes(&self) -> u64 {
        self.lock().total
    }

    /// How full the whole log is.
    pub fn total_usage(&self) -> TotalUsage {
        let inner = self.lock();
        TotalUsage {
            entries: inner.rings.values().map(|r| r.records.len()).sum(),
            bytes: inner.total,
            max_bytes: inner.settings.max_bytes_total,
            pinned: inner.rings.values().map(|r| r.pinned).sum(),
        }
    }

    /// Every call as it starts and as it ends, without payloads.
    pub fn subscribe(&self) -> broadcast::Receiver<CallEvent> {
        self.events.subscribe()
    }

    /// Keep one raw frame of a server's connection, at `trace` only
    /// (ADR-0042). `wire` is the message as sent or received; it is masked
    /// with `redactor` before anything of it is kept.
    pub fn frame(&self, server: &ServerId, outgoing: bool, wire: &str, redactor: &Redactor) {
        if self.level(server) != CaptureLevel::Trace {
            return;
        }
        let head: Head = serde_json::from_str(wire).unwrap_or_default();
        let (text, redactions) = redactor.redact(wire);
        let mut method = head.method.clone();
        if let Some(m) = &mut method
            && m.len() > MAX_METHOD
        {
            let mut end = MAX_METHOD;
            while !m.is_char_boundary(end) {
                end -= 1;
            }
            m.truncate(end);
        }
        let frame = |max: u64| Frame {
            outgoing,
            at: Utc::now(),
            method: method.clone(),
            bytes: wire.len() as u64,
            message: kept(&text, redactions, max),
        };

        let mut inner = self.lock();
        let max = inner.settings.max_payload_bytes;
        let owner = inner
            .rings
            .entry(server.clone())
            .or_default()
            .owner(outgoing, &head);
        match owner {
            Some(at) => {
                let frame = frame(max);
                let request_id = (outgoing && head.method.is_some())
                    .then(|| head.id.as_ref().map(Value::to_string))
                    .flatten();
                let token = head
                    .params
                    .as_ref()
                    .and_then(|p| p.meta.as_ref())
                    .and_then(|m| m.progress_token.as_ref())
                    .map(Value::to_string);
                inner.modify(server, at, |stored| {
                    stored.rpc_ids.extend(request_id);
                    stored.progress.extend(token);
                    let frames = stored.record.frames.get_or_insert_with(Vec::new);
                    if frames.len() < MAX_FRAMES_PER_CALL {
                        frames.push(frame);
                    } else {
                        stored.record.dropped_frames += 1;
                    }
                });
            }
            None => {
                let frame = frame(max.min(STREAM_FRAME_BYTES));
                if let Some(ring) = inner.rings.get_mut(server) {
                    ring.stream.push_back(frame);
                    while ring.stream.len() > STREAM_FRAMES {
                        ring.stream.pop_front();
                    }
                }
            }
        }
    }

    /// The frames of a server's connection that belong to no call, oldest
    /// first.
    pub fn stream(&self, server: &ServerId) -> Vec<Frame> {
        self.lock()
            .rings
            .get(server)
            .map(|ring| ring.stream.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn finish(&self, server: &ServerId, id: CallId, update: impl FnOnce(&mut CallRecord)) {
        let (finished, to_disk) = {
            let mut inner = self.lock();
            let Some(at) = inner
                .rings
                .get(server)
                .and_then(|ring| ring.records.iter().position(|s| s.record.id == id))
            else {
                // Evicted while in flight.
                return;
            };
            let files = inner
                .files
                .clone()
                .filter(|_| inner.writing.contains(server));
            let mut whole = None;
            let finished = inner.modify(server, at, |stored| {
                update(&mut stored.record);
                if files.is_some() {
                    whole = Some(stored.record.clone());
                }
            });
            (finished, files.zip(whole))
        };
        if let Some((files, record)) = to_disk {
            files.write(record);
        }
        if let Some(finished) = finished {
            let _ = self.events.send(CallEvent::Finished(finished));
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Inner {
    fn level(&self, server: &ServerId) -> CaptureLevel {
        self.overrides
            .get(server)
            .copied()
            .unwrap_or(self.settings.default_capture_level)
    }

    fn insert(&mut self, record: CallRecord) {
        let size = size_of(&record);
        let server = record.server_id.clone();
        let ring = self.rings.entry(server.clone()).or_default();
        ring.records.push_back(Stored {
            record,
            size,
            rpc_ids: Vec::new(),
            progress: Vec::new(),
        });
        ring.bytes += size;
        ring.unpinned += 1;
        self.total += size;
        self.enforce_server(&server);
        self.enforce_total();
    }

    /// Change the record at `at` in a server's ring, keep the byte counts
    /// right, and evict what no longer fits. Its summary after the change.
    fn modify(
        &mut self,
        server: &ServerId,
        at: usize,
        change: impl FnOnce(&mut Stored),
    ) -> Option<CallRecord> {
        let ring = self.rings.get_mut(server)?;
        let stored = ring.records.get_mut(at)?;
        change(stored);
        let size = size_of(&stored.record);
        let grown = size.saturating_sub(stored.size);
        let shrunk = stored.size.saturating_sub(size);
        stored.size = size;
        let summary = stored.record.summary();
        if !stored.record.pinned {
            ring.bytes = ring.bytes + grown - shrunk;
            self.total = self.total + grown - shrunk;
        }
        self.enforce_server(server);
        self.enforce_total();
        Some(summary)
    }

    /// Evict a server's oldest unpinned records until it is within its caps.
    fn enforce_server(&mut self, server: &ServerId) {
        let max_entries = self.settings.max_entries_per_server as usize;
        let max_bytes = self.settings.max_bytes_per_server;
        let Some(ring) = self.rings.get_mut(server) else {
            return;
        };
        let mut freed = 0;
        while ring.unpinned > max_entries || ring.bytes > max_bytes {
            match ring.evict_oldest() {
                Some(size) => freed += size,
                None => break,
            }
        }
        self.total -= freed;
    }

    /// Evict the oldest unpinned record across all servers until the total
    /// is within `maxBytesTotal`.
    fn enforce_total(&mut self) {
        while self.total > self.settings.max_bytes_total {
            let oldest = self
                .rings
                .iter()
                .filter_map(|(id, ring)| {
                    ring.records
                        .iter()
                        .find(|s| !s.record.pinned)
                        .map(|s| (s.record.id, id.clone()))
                })
                .min();
            let Some((_, server)) = oldest else {
                break;
            };
            let Some(size) = self.rings.get_mut(&server).and_then(Ring::evict_oldest) else {
                break;
            };
            self.total -= size;
        }
    }
}

impl Ring {
    /// The record a frame belongs to: where in `records`, or `None` for one
    /// that belongs to no call (ADR-0042).
    fn owner(&self, outgoing: bool, head: &Head) -> Option<usize> {
        let id = head.id.as_ref().map(Value::to_string);
        let params = head.params.as_ref();
        let traced = |s: &Stored| s.record.frames.is_some();
        let in_flight = |s: &Stored| traced(s) && s.record.outcome == Outcome::InFlight;
        match (outgoing, head.method.as_deref(), id) {
            // A request of the hub's: the oldest call in flight it can be,
            // or one already sent under another id, for a paged list.
            (true, Some(method), Some(_)) => {
                let target = params.and_then(|p| p.name.as_deref().or(p.uri.as_deref()));
                let fits = |s: &Stored| {
                    in_flight(s)
                        && s.record.method == method
                        && s.record
                            .original_target
                            .as_deref()
                            .is_none_or(|t| Some(t) == target)
                };
                self.records
                    .iter()
                    .position(|s| fits(s) && s.rpc_ids.is_empty())
                    .or_else(|| self.records.iter().rposition(fits))
            }
            // An answer to one: a call in flight first, since ids start
            // again with each connection.
            (false, None, Some(id)) => {
                let asked = |s: &Stored| traced(s) && s.rpc_ids.contains(&id);
                self.records
                    .iter()
                    .rposition(|s| in_flight(s) && asked(s))
                    .or_else(|| self.records.iter().rposition(asked))
            }
            // Progress the server reports on one.
            (false, Some("notifications/progress"), None) => {
                let token = params?.progress_token.as_ref()?.to_string();
                self.records
                    .iter()
                    .rposition(|s| traced(s) && s.progress.contains(&token))
            }
            // The hub cancelling one.
            (true, Some("notifications/cancelled"), None) => {
                let request = params?.request_id.as_ref()?.to_string();
                self.records
                    .iter()
                    .rposition(|s| traced(s) && s.rpc_ids.contains(&request))
            }
            _ => None,
        }
    }

    /// Drop the oldest unpinned record; its size, or `None` if all are pinned.
    fn evict_oldest(&mut self) -> Option<u64> {
        let at = self.records.iter().position(|s| !s.record.pinned)?;
        let stored = self.records.remove(at)?;
        self.bytes -= stored.size;
        self.unpinned -= 1;
        Some(stored.size)
    }
}

/// A call on its way: finish it with the answer. Dropped unfinished, it is
/// recorded as cancelled — the caller went away.
pub struct CallGuard {
    log: Arc<CallLog>,
    server: ServerId,
    id: CallId,
    level: CaptureLevel,
    max_payload: u64,
    redactor: Arc<Redactor>,
    started: Instant,
    finished: bool,
}

impl CallGuard {
    pub fn id(&self) -> CallId {
        self.id
    }

    /// The server answered. `outcome` is `Ok`, or `ToolError` for a result
    /// with `isError: true`.
    pub fn answered<T: Serialize + ?Sized>(mut self, outcome: Outcome, response: &T) {
        let (bytes, payload) = capture(response, self.level, self.max_payload, &self.redactor);
        let took = self.took();
        self.finished = true;
        self.log.finish(&self.server, self.id, |record| {
            record.outcome = outcome;
            record.duration_ms = Some(took);
            record.response_bytes = bytes;
            record.response = payload;
        });
    }

    /// The call failed without an answer, or with a JSON-RPC error.
    pub fn failed(mut self, outcome: Outcome, message: String) {
        let message = self.redactor.apply(&message);
        let took = self.took();
        self.finished = true;
        self.log.finish(&self.server, self.id, |record| {
            record.outcome = outcome;
            record.duration_ms = Some(took);
            record.error = Some(ErrorRecord {
                message,
                at: Utc::now(),
            });
        });
    }

    fn took(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if !self.finished {
            let took = self.took();
            self.log.finish(&self.server, self.id, |record| {
                record.outcome = Outcome::Cancelled;
                record.duration_ms = Some(took);
            });
        }
    }
}

/// Measure a payload, and keep it at `full` and above, masked and then cut at
/// `max` bytes, so a cut cannot leave half a value behind. Below `full`
/// nothing is kept: the bytes go to a counter and are gone.
fn capture<T: Serialize + ?Sized>(
    value: &T,
    level: CaptureLevel,
    max: u64,
    redactor: &Redactor,
) -> (u64, Option<Payload>) {
    if !matches!(level, CaptureLevel::Full | CaptureLevel::Trace) {
        let mut counter = Counter(0);
        let _ = serde_json::to_writer(&mut counter, value);
        return (counter.0, None);
    }
    let Ok(wire) = serde_json::to_string(value).map(Zeroizing::new) else {
        return (0, None);
    };
    let bytes = wire.len() as u64;
    let (text, redactions) = redactor.redact(&wire);
    (bytes, Some(kept(&text, redactions, max)))
}

/// `value` as the app may show it outside the log, a manual call's answer:
/// masked with `redactor`, its start only when longer than `max` bytes.
pub fn masked<T: Serialize + ?Sized>(value: &T, redactor: &Redactor, max: u64) -> Payload {
    let wire = serde_json::to_string(value)
        .map(Zeroizing::new)
        .unwrap_or_else(|_| Zeroizing::new(String::new()));
    let (text, redactions) = redactor.redact(&wire);
    kept(&text, redactions, max)
}

/// Masked JSON text as kept: parsed when whole, its start as a string when
/// longer than `max` bytes.
fn kept(text: &str, redactions: u32, max: u64) -> Payload {
    let max = usize::try_from(max).unwrap_or(usize::MAX);
    if text.len() <= max {
        Payload {
            // A value that spanned JSON syntax leaves text that no longer
            // parses: kept as text, still masked.
            json: serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned())),
            truncated_bytes: 0,
            redactions,
        }
    } else {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Payload {
            truncated_bytes: (text.len() - end) as u64,
            json: Value::String(text[..end].to_owned()),
            redactions,
        }
    }
}

struct Counter(u64);

impl std::io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What a record holds in memory, roughly: the caps bound this.
fn size_of(record: &CallRecord) -> u64 {
    let text = |s: &Option<String>| s.as_ref().map_or(0, String::len) as u64;
    let payload = |p: &Option<Payload>| match p {
        Some(Payload {
            json: Value::String(s),
            ..
        }) => s.len() as u64,
        // Kept whole, so it fit within its wire size.
        Some(_) => 0,
        None => 0,
    };
    let kept = |p: &Option<Payload>, wire: u64| match p {
        Some(Payload {
            truncated_bytes: 0,
            json,
            ..
        }) if !json.is_string() => wire,
        _ => payload(p),
    };
    RECORD_OVERHEAD
        + record.alias.len() as u64
        + record.method.len() as u64
        + text(&record.target)
        + text(&record.original_target)
        + kept(&record.request, record.request_bytes)
        + kept(&record.response, record.response_bytes)
        + record.error.as_ref().map_or(0, |e| e.message.len() as u64)
        + record.frames.as_ref().map_or(0, |frames| {
            frames
                .iter()
                .map(|f| {
                    let message = match &f.message.json {
                        Value::String(s) => s.len() as u64,
                        _ => f.bytes,
                    };
                    FRAME_OVERHEAD + f.method.as_ref().map_or(0, String::len) as u64 + message
                })
                .sum()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(level: CaptureLevel) -> CallLogSettings {
        CallLogSettings {
            default_capture_level: level,
            max_entries_per_server: 3,
            max_bytes_per_server: 100_000,
            max_bytes_total: 1_000_000,
            max_payload_bytes: 32,
            max_pinned_per_server: 1,
            ..CallLogSettings::default()
        }
    }

    fn tool(name: &str) -> NewCall {
        NewCall {
            origin: Origin::Client { client_name: None },
            kind: CallKind::ToolCall,
            method: "tools/call",
            target: Some(name.to_owned()),
            original_target: None,
        }
    }

    fn server() -> ServerId {
        ServerId::generate().unwrap()
    }

    #[test]
    fn ids_are_monotonic_and_round_trip() {
        let a = CallId::next();
        let b = CallId::next();
        assert!(b > a);
        assert_eq!(CallId::parse(&a.to_string()), Some(a));
        assert_eq!(CallId::parse("not an id"), None);
    }

    #[test]
    fn summary_measures_without_keeping_and_off_records_nothing() {
        let log = Arc::new(CallLog::new(settings(CaptureLevel::Summary)));
        let s = server();
        let args = json!({ "text": "a secret table row" });
        let call = log.begin(&s, "a", tool("a_echo"), Some(&args)).unwrap();
        call.answered(Outcome::Ok, &json!({ "content": [] }));
        let record = &log.list(&CallFilter::default())[0];
        let got = log.get(record.id).unwrap();
        assert_eq!(got.request, None);
        assert_eq!(got.response, None);
        assert_eq!(got.request_bytes, args.to_string().len() as u64);
        assert!(got.response_bytes > 0);
        assert_eq!(got.outcome, Outcome::Ok);

        log.set_override(&s, Some(CaptureLevel::Off));
        assert!(log.begin(&s, "a", tool("a_echo"), Some(&args)).is_none());
    }

    #[test]
    fn full_keeps_payloads_and_cuts_big_ones_visibly() {
        let log = Arc::new(CallLog::new(settings(CaptureLevel::Full)));
        let s = server();
        let small = json!({ "n": 1 });
        let big = json!({ "text": "x".repeat(100) });
        log.begin(&s, "a", tool("a_t"), Some(&small))
            .unwrap()
            .answered(Outcome::Ok, &big);
        let id = log.list(&CallFilter::default())[0].id;
        let got = log.get(id).unwrap();
        assert_eq!(got.request.unwrap().json, small);
        let response = got.response.unwrap();
        assert_eq!(response.truncated_bytes, got.response_bytes - 32);
        assert!(response.json.is_string());
    }

    #[test]
    fn values_are_masked_before_they_are_kept() {
        let log = Arc::new(CallLog::new(CallLogSettings {
            max_payload_bytes: 1_000,
            ..settings(CaptureLevel::Full)
        }));
        let s = server();
        let redactor = Arc::new(Redactor::new(["canary-0451"]));
        log.set_redactor(&s, Some(redactor.clone()));

        let args = json!({ "text": "canary-0451" });
        log.begin(&s, "a", tool("a_echo"), Some(&args))
            .unwrap()
            .answered(
                Outcome::Ok,
                &json!({ "echo": "canary-0451 and canary-0451" }),
            );
        log.begin(&s, "a", tool("a_fail"), Some(&json!({})))
            .unwrap()
            .failed(Outcome::ProtocolError, "bad password canary-0451".into());

        let records = log.list(&CallFilter::default());
        let echo = log.get(records[0].id).unwrap();
        let request = echo.request.unwrap();
        assert_eq!(request.json, json!({ "text": "[redacted]" }));
        assert_eq!(request.redactions, 1);
        let response = echo.response.unwrap();
        assert_eq!(
            response.json,
            json!({ "echo": "[redacted] and [redacted]" })
        );
        assert_eq!(response.redactions, 2);
        assert_eq!(
            echo.request_bytes,
            args.to_string().len() as u64,
            "wire size"
        );
        let failed = log.get(records[1].id).unwrap();
        assert_eq!(failed.error.unwrap().message, "bad password [redacted]");

        // A newer run's redactor is not cleared by the old run ending.
        let newer = Arc::new(Redactor::new(["canary-0452"]));
        log.set_redactor(&s, Some(newer));
        log.clear_redactor(&s, &redactor);
        log.begin(
            &s,
            "a",
            tool("a_echo"),
            Some(&json!({ "text": "canary-0452" })),
        )
        .unwrap()
        .answered(Outcome::Ok, &json!({}));
        let last = log.list(&CallFilter::default()).pop().unwrap();
        let kept = log.get(last.id).unwrap().request.unwrap();
        assert_eq!(kept.json, json!({ "text": "[redacted]" }));
    }

    #[test]
    fn hub_calls_only_at_trace() {
        let log = Arc::new(CallLog::new(settings(CaptureLevel::Full)));
        let s = server();
        let ping = NewCall {
            origin: Origin::Hub,
            kind: CallKind::Ping,
            method: "ping",
            target: None,
            original_target: None,
        };
        assert!(log.begin::<Value>(&s, "a", ping.clone(), None).is_none());
        log.set_default_level(CaptureLevel::Trace);
        assert!(log.begin::<Value>(&s, "a", ping, None).is_some());
    }

    #[test]
    fn entries_are_capped_oldest_first_and_pinned_ones_stay() {
        let log = Arc::new(CallLog::new(settings(CaptureLevel::Summary)));
        let s = server();
        let mut ids = Vec::new();
        for i in 0..5 {
            let call = log
                .begin::<Value>(&s, "a", tool(&format!("a_{i}")), None)
                .unwrap();
            ids.push(call.id());
            call.answered(Outcome::Ok, &json!(null));
            if i == 0 {
                log.pin(ids[0], true).unwrap();
                assert_eq!(log.pin(ids[0], true), Ok(()));
            }
        }
        let kept: Vec<CallId> = log
            .list(&CallFilter::default())
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(kept, [ids[0], ids[2], ids[3], ids[4]]);
        assert_eq!(log.pin(ids[2], true), Err(PinError::Limit(1)));
        assert_eq!(log.pin(ids[1], true), Err(PinError::NotFound));

        log.clear(Some(&s)).unwrap();
        let kept: Vec<CallId> = log
            .list(&CallFilter::default())
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(kept, [ids[0]]);
    }

    #[test]
    fn bytes_are_capped_per_server_and_in_total() {
        let mut caps = settings(CaptureLevel::Full);
        caps.max_entries_per_server = 1000;
        caps.max_payload_bytes = 10_000;
        caps.max_bytes_per_server = 5_000;
        caps.max_bytes_total = 8_000;
        let log = Arc::new(CallLog::new(caps));
        let (a, b) = (server(), server());
        let blob = json!("y".repeat(2_000));
        for _ in 0..10 {
            for s in [&a, &b] {
                log.begin::<Value>(s, "x", tool("x_t"), None)
                    .unwrap()
                    .answered(Outcome::Ok, &blob);
            }
            assert!(log.usage(&a).bytes <= 5_000);
            assert!(log.usage(&b).bytes <= 5_000);
            assert!(log.total_bytes() <= 8_000);
        }
        assert!(log.usage(&a).entries >= 1 && log.usage(&b).entries >= 1);
    }

    #[test]
    fn frames_belong_to_their_call_and_the_rest_to_the_stream() {
        let log = Arc::new(CallLog::new(CallLogSettings {
            max_payload_bytes: 1_000,
            ..settings(CaptureLevel::Trace)
        }));
        let s = server();
        let redactor = Redactor::new(["canary-0451"]);
        let mut events = log.subscribe();
        let call = log
            .begin(
                &s,
                "a",
                NewCall {
                    original_target: Some("echo".into()),
                    ..tool("a_echo")
                },
                Some(&json!({})),
            )
            .unwrap();
        let other = log
            .begin(
                &s,
                "a",
                NewCall {
                    original_target: Some("other".into()),
                    ..tool("a_other")
                },
                Some(&json!({})),
            )
            .unwrap();
        let frame = |outgoing, value: Value| log.frame(&s, outgoing, &value.to_string(), &redactor);
        frame(
            true,
            json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
                "name": "echo", "arguments": { "t": "canary-0451" },
                "_meta": { "progressToken": "p1" } } }),
        );
        frame(
            false,
            json!({ "jsonrpc": "2.0", "method": "notifications/progress",
                "params": { "progressToken": "p1", "progress": 1 } }),
        );
        frame(
            false,
            json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }),
        );
        frame(
            false,
            json!({ "jsonrpc": "2.0", "id": 7, "result": { "content": [] } }),
        );
        let id = call.id();
        call.answered(Outcome::Ok, &json!({ "content": [] }));
        drop(other);

        let record = log.get(id).unwrap();
        let frames = record.frames.unwrap();
        assert_eq!(frames.len(), 3, "{frames:?}");
        assert!(frames[0].outgoing);
        assert_eq!(frames[0].method.as_deref(), Some("tools/call"));
        assert_eq!(frames[0].message.redactions, 1);
        assert!(!frames[0].message.json.to_string().contains("canary-0451"));
        assert_eq!(frames[1].method.as_deref(), Some("notifications/progress"));
        assert_eq!(frames[2].method, None);
        let stream = log.stream(&s);
        assert_eq!(stream.len(), 1);
        assert_eq!(
            stream[0].method.as_deref(),
            Some("notifications/tools/list_changed")
        );
        // Lists and live updates carry no frames.
        assert!(log.list(&CallFilter::default())[0].frames.is_none());

        let mut seen = Vec::new();
        while let Ok(event) = events.try_recv() {
            seen.push(match event {
                CallEvent::Started(r) => ("started", r.outcome),
                CallEvent::Finished(r) => ("finished", r.outcome),
            });
        }
        assert_eq!(
            seen,
            [
                ("started", Outcome::InFlight),
                ("started", Outcome::InFlight),
                ("finished", Outcome::Ok),
                ("finished", Outcome::Cancelled),
            ]
        );

        // Below `trace`, nothing of a frame is kept.
        log.clear(Some(&s)).unwrap();
        log.set_default_level(CaptureLevel::Full);
        frame(
            false,
            json!({ "jsonrpc": "2.0", "method": "notifications/message" }),
        );
        assert!(log.stream(&s).is_empty());
    }

    #[test]
    fn frames_are_capped_per_call_and_in_the_stream() {
        let log = Arc::new(CallLog::new(settings(CaptureLevel::Trace)));
        let s = server();
        let redactor = Redactor::default();
        let call = log.begin::<Value>(&s, "a", tool("a_t"), None).unwrap();
        let frame = |outgoing, value: Value| log.frame(&s, outgoing, &value.to_string(), &redactor);
        frame(
            true,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "t", "_meta": { "progressToken": 9 } } }),
        );
        for i in 0..MAX_FRAMES_PER_CALL + 4 {
            frame(
                false,
                json!({ "jsonrpc": "2.0", "method": "notifications/progress",
                    "params": { "progressToken": 9, "progress": i } }),
            );
        }
        let record = log.get(call.id()).unwrap();
        assert_eq!(record.frames.unwrap().len(), MAX_FRAMES_PER_CALL);
        assert_eq!(record.dropped_frames, 5);

        let big = "z".repeat(10_000);
        for _ in 0..STREAM_FRAMES + 10 {
            frame(
                false,
                json!({ "jsonrpc": "2.0", "method": "notifications/message",
                    "params": { "data": big } }),
            );
        }
        let stream = log.stream(&s);
        assert_eq!(stream.len(), STREAM_FRAMES);
        // Cut at the smaller of the two caps, visibly.
        assert!(stream[0].message.json.is_string());
        assert!(stream[0].message.truncated_bytes > 0);
    }

    #[test]
    fn a_dropped_call_is_recorded_as_cancelled_and_a_filter_follows() {
        let log = Arc::new(CallLog::new(settings(CaptureLevel::Summary)));
        let s = server();
        let first = log.begin::<Value>(&s, "a", tool("a_1"), None).unwrap();
        let cursor = first.id();
        drop(first);
        log.begin::<Value>(&s, "a", tool("a_2"), None)
            .unwrap()
            .failed(Outcome::Timeout, "no answer".into());
        let all = log.list(&CallFilter::default());
        assert_eq!(all[0].outcome, Outcome::Cancelled);
        let newer = log.list(&CallFilter {
            after: Some(cursor),
            ..CallFilter::default()
        });
        assert_eq!(newer.len(), 1);
        assert_eq!(newer[0].outcome, Outcome::Timeout);
        assert_eq!(newer[0].error.as_ref().unwrap().message, "no answer");
    }

    #[test]
    fn calls_written_to_disk_come_back_and_clearing_deletes_them() {
        let dir = std::env::temp_dir().join(format!(
            "mcp-hub-call-disk-{}",
            crate::ids::fresh_ulid().unwrap()
        ));
        let writes = server();
        let quiet = server();
        let on = ServerCallLog {
            persist_to_disk: true,
            ..ServerCallLog::default()
        };

        let log = Arc::new(CallLog::new(settings(CaptureLevel::Full)));
        log.set_disk(&writes, Some(&on));
        log.set_disk(&quiet, Some(&ServerCallLog::default()));
        log.open_files(&dir).unwrap();
        for n in 0..2 {
            log.begin(&writes, "w", tool("w_t"), Some(&json!({ "n": n })))
                .unwrap()
                .answered(Outcome::Ok, &json!({ "ok": n }));
        }
        log.begin(&quiet, "q", tool("q_t"), Some(&json!({})))
            .unwrap()
            .answered(Outcome::Ok, &json!({}));
        log.flush_files();
        assert!(log.disk(&writes).writing && log.disk(&writes).bytes > 0);
        assert_eq!(
            log.disk(&quiet).bytes,
            0,
            "only a server that writes is written"
        );

        // A new run reads them back, marked, with their payloads.
        let again = Arc::new(CallLog::new(settings(CaptureLevel::Full)));
        again.set_disk(&writes, Some(&on));
        again.open_files(&dir).unwrap();
        let back = again.list(&CallFilter::default());
        assert_eq!(back.len(), 2);
        assert!(back.iter().all(|r| r.restored && r.server_id == writes));
        assert_eq!(
            again.get(back[1].id).unwrap().request.unwrap().json,
            json!({ "n": 1 })
        );
        // New calls sort after them.
        again
            .begin(&writes, "w", tool("w_t"), Some(&json!({})))
            .unwrap()
            .answered(Outcome::Ok, &json!({}));
        let all = again.list(&CallFilter::default());
        assert!(!all[2].restored && all[2].id > all[1].id);

        assert_eq!(again.clear(Some(&writes)).unwrap(), 1);
        assert_eq!(again.disk(&writes).bytes, 0);
        assert!(again.list(&CallFilter::default()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
