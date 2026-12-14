//! A server's calls on disk (ADR-0046): `call-log/<serverId>.<date>.jsonl`,
//! one finished call per line, as the call log keeps it. Written by one
//! thread off the proxy path, bounded by days and by bytes, read back when
//! the hub starts.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::Duration;

use chrono::{NaiveDate, Utc};

use crate::calls::CallRecord;
use crate::ids::ServerId;

/// Records waiting to be written; past this, a record is dropped rather
/// than slowing the call that made it.
const QUEUE: usize = 1024;
const SUFFIX: &str = ".jsonl";
/// How long a caller waits for files to be deleted.
const WAIT: Duration = Duration::from_secs(10);

/// What one server's files are held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub retention_days: u32,
    pub max_bytes: u64,
}

enum Job {
    Write(Box<CallRecord>),
    Policy(ServerId, Option<Policy>),
    /// Delete one server's files, or all; answers how many.
    Delete(Option<ServerId>, mpsc::Sender<io::Result<usize>>),
    Flush(mpsc::Sender<()>),
}

/// The writer's handle. Dropping it ends the thread once the queue is empty.
pub struct CallFiles {
    dir: PathBuf,
    jobs: SyncSender<Job>,
    dropped: AtomicU64,
}

impl std::fmt::Debug for CallFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallFiles").field("dir", &self.dir).finish()
    }
}

impl CallFiles {
    /// Create `dir` owner-only, apply retention to every file in it — the
    /// files of servers not in `policies` go — and start the writer.
    pub fn open(dir: &Path, policies: HashMap<ServerId, Policy>) -> io::Result<Self> {
        create_owner_only(dir)?;
        let today = Utc::now().date_naive();
        let deleted = prune(dir, &policies, today);
        if deleted > 0 {
            tracing::info!(deleted, "old call-log files deleted");
        }
        let (jobs, queue) = mpsc::sync_channel(QUEUE);
        let writer = Writer {
            dir: dir.to_owned(),
            policies,
            day: today,
        };
        std::thread::Builder::new()
            .name("call-log-writer".into())
            .spawn(move || writer.run(queue))?;
        Ok(Self {
            dir: dir.to_owned(),
            jobs,
            dropped: AtomicU64::new(0),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Queue a finished call. Never waits: a full queue drops it.
    pub fn write(&self, record: CallRecord) {
        match self.jobs.try_send(Job::Write(Box::new(record))) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                let dropped = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                if dropped.is_power_of_two() {
                    tracing::warn!(
                        dropped,
                        "the call-log writer falls behind; calls were not written to disk"
                    );
                }
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// What a server's files are held to from now on; `None` when it no
    /// longer writes. Its files stay until retention or a delete.
    pub fn set_policy(&self, server: &ServerId, policy: Option<Policy>) {
        let _ = self.jobs.send(Job::Policy(server.clone(), policy));
    }

    /// Delete one server's files, or every file, after what is queued is
    /// written. How many went.
    pub fn delete(&self, server: Option<&ServerId>) -> io::Result<usize> {
        let (reply, answer) = mpsc::channel();
        self.jobs
            .send(Job::Delete(server.cloned(), reply))
            .map_err(|_| io::Error::other("the call-log writer has stopped"))?;
        answer
            .recv_timeout(WAIT)
            .map_err(|_| io::Error::other("the call-log writer did not answer"))?
    }

    /// Wait until everything queued is on disk.
    pub fn flush(&self) {
        let (reply, answer) = mpsc::channel();
        if self.jobs.send(Job::Flush(reply)).is_ok() {
            let _ = answer.recv_timeout(WAIT);
        }
    }

    /// Bytes of one server's files.
    pub fn bytes(&self, server: &ServerId) -> u64 {
        server_files(&self.dir, server).iter().map(|f| f.len).sum()
    }

    /// The newest calls of one server, oldest first, as many as fit in
    /// `max_entries` and roughly `max_bytes`. A line that does not read is
    /// skipped.
    pub fn restore(
        &self,
        server: &ServerId,
        max_entries: usize,
        max_bytes: u64,
    ) -> Vec<CallRecord> {
        let mut found = Vec::new();
        let mut bytes = 0u64;
        let mut unreadable = 0usize;
        'files: for file in server_files(&self.dir, server).iter().rev() {
            let Ok(handle) = std::fs::File::open(&file.path) else {
                continue;
            };
            let lines: Vec<String> = BufReader::new(handle)
                .lines()
                .map_while(Result::ok)
                .collect();
            for line in lines.iter().rev() {
                if line.trim().is_empty() {
                    continue;
                }
                if found.len() >= max_entries || bytes + line.len() as u64 > max_bytes {
                    break 'files;
                }
                match serde_json::from_str::<CallRecord>(line) {
                    Ok(mut record) if &record.server_id == server => {
                        record.pinned = false;
                        record.restored = true;
                        bytes += line.len() as u64;
                        found.push(record);
                    }
                    _ => unreadable += 1,
                }
            }
        }
        if unreadable > 0 {
            tracing::warn!(%server, unreadable, "call-log lines that could not be read were skipped");
        }
        found.reverse();
        found
    }
}

struct Writer {
    dir: PathBuf,
    policies: HashMap<ServerId, Policy>,
    /// The day retention last ran for.
    day: NaiveDate,
}

impl Writer {
    fn run(mut self, queue: Receiver<Job>) {
        for job in queue {
            match job {
                Job::Write(record) => self.write(&record),
                Job::Policy(server, Some(policy)) => {
                    self.policies.insert(server, policy);
                }
                Job::Policy(server, None) => {
                    self.policies.remove(&server);
                }
                Job::Delete(server, reply) => {
                    let _ = reply.send(delete(&self.dir, server.as_ref()));
                }
                Job::Flush(reply) => {
                    let _ = reply.send(());
                }
            }
        }
    }

    fn write(&mut self, record: &CallRecord) {
        let Some(policy) = self.policies.get(&record.server_id).copied() else {
            return;
        };
        let today = Utc::now().date_naive();
        if today != self.day {
            self.day = today;
            prune_retention(&self.dir, &self.policies, today);
        }
        let mut line = match serde_json::to_string(record) {
            Ok(line) => line,
            Err(e) => {
                tracing::warn!(error = %e, "a call could not be written to disk");
                return;
            }
        };
        line.push('\n');
        if line.len() as u64 > policy.max_bytes {
            tracing::warn!(
                server = %record.server_id,
                bytes = line.len(),
                "a call larger than the server's call-log cap was not written to disk"
            );
            return;
        }
        let path = self
            .dir
            .join(file_name(&record.server_id, record.started_at.date_naive()));
        let written = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut file| file.write_all(line.as_bytes()));
        if let Err(e) = written {
            tracing::warn!(file = %path.display(), error = %e, "a call could not be written to disk");
            return;
        }
        cap(&self.dir, &record.server_id, policy.max_bytes);
    }
}

fn file_name(server: &ServerId, day: NaiveDate) -> String {
    format!("{server}.{}{SUFFIX}", day.format("%Y-%m-%d"))
}

struct File {
    path: PathBuf,
    server: String,
    day: NaiveDate,
    len: u64,
}

/// `<serverId>.<YYYY-MM-DD>.jsonl`, or `None` for anything else.
fn parse_name(name: &str) -> Option<(String, NaiveDate)> {
    let stem = name.strip_suffix(SUFFIX)?;
    let (server, day) = stem.rsplit_once('.')?;
    let day = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    (!server.is_empty()).then(|| (server.to_owned(), day))
}

/// Every call-log file in `dir`, oldest day first.
fn all_files(dir: &Path) -> Vec<File> {
    let mut files: Vec<File> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let (server, day) = parse_name(&name.to_string_lossy())?;
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| File {
                path: entry.path(),
                server,
                day,
                len: meta.len(),
            })
        })
        .collect();
    files.sort_by(|a, b| (a.day, &a.server).cmp(&(b.day, &b.server)));
    files
}

fn server_files(dir: &Path, server: &ServerId) -> Vec<File> {
    let server = server.to_string();
    all_files(dir)
        .into_iter()
        .filter(|f| f.server == server)
        .collect()
}

fn remove(file: &File) -> bool {
    match std::fs::remove_file(&file.path) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(file = %file.path.display(), error = %e, "a call-log file could not be deleted");
            false
        }
    }
}

/// At start: retention for configured servers, and the files of servers
/// that are not configured any more.
fn prune(dir: &Path, policies: &HashMap<ServerId, Policy>, today: NaiveDate) -> usize {
    let known: HashMap<String, Policy> = policies
        .iter()
        .map(|(id, p)| (id.to_string(), *p))
        .collect();
    let mut deleted = 0;
    for file in all_files(dir) {
        let gone = match known.get(&file.server) {
            Some(policy) => too_old(&file, policy, today),
            None => true,
        };
        if gone && remove(&file) {
            deleted += 1;
        }
    }
    deleted
}

/// When the day changes: retention only. A file of a server the writer
/// knows nothing about waits for the next start.
fn prune_retention(dir: &Path, policies: &HashMap<ServerId, Policy>, today: NaiveDate) {
    for (server, policy) in policies {
        for file in server_files(dir, server) {
            if too_old(&file, policy, today) {
                remove(&file);
            }
        }
    }
}

fn too_old(file: &File, policy: &Policy, today: NaiveDate) -> bool {
    (today - file.day).num_days() > i64::from(policy.retention_days)
}

/// Hold one server's files under `max`: the oldest days first, then today's
/// file cut to its newest lines, under three quarters of `max`.
fn cap(dir: &Path, server: &ServerId, max: u64) {
    let mut files = server_files(dir, server);
    let mut total: u64 = files.iter().map(|f| f.len).sum();
    while total > max && files.len() > 1 {
        let oldest = files.remove(0);
        if remove(&oldest) {
            total -= oldest.len;
        }
    }
    let Some(last) = files.last() else {
        return;
    };
    if total <= max {
        return;
    }
    if let Err(e) = keep_newest(&last.path, max / 4 * 3) {
        tracing::warn!(file = %last.path.display(), error = %e, "a call-log file could not be cut");
    }
}

fn keep_newest(path: &Path, budget: u64) -> io::Result<()> {
    let text = std::fs::read_to_string(path)?;
    let mut kept: Vec<&str> = Vec::new();
    let mut size = 0u64;
    for line in text.lines().rev() {
        let len = line.len() as u64 + 1;
        if size + len > budget {
            break;
        }
        size += len;
        kept.push(line);
    }
    kept.reverse();
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    crate::config::store::write_atomically(path, out.as_bytes())
}

/// Delete one server's files, or every call-log file.
fn delete(dir: &Path, server: Option<&ServerId>) -> io::Result<usize> {
    let files = match server {
        Some(server) => server_files(dir, server),
        None => all_files(dir),
    };
    let mut deleted = 0;
    for file in &files {
        std::fs::remove_file(&file.path)?;
        deleted += 1;
    }
    Ok(deleted)
}

#[cfg(unix)]
fn create_owner_only(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// On Windows the profile directory's inherited ACL already limits it to its
/// owner (DATA-MODEL.md §1).
#[cfg(not(unix))]
fn create_owner_only(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::fresh_ulid;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir() -> Dir {
        Dir(std::env::temp_dir().join(format!("mcp-hub-call-files-{}", fresh_ulid().unwrap())))
    }

    #[test]
    fn names_are_read_back() {
        let id = ServerId::generate().unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let name = file_name(&id, day);
        assert_eq!(parse_name(&name), Some((id.to_string(), day)));
        assert_eq!(parse_name("mcp-hub.2026-12-14.log"), None);
        assert_eq!(parse_name("x.notadate.jsonl"), None);
    }

    #[test]
    fn retention_and_unknown_servers_are_pruned_at_start() {
        let d = dir();
        std::fs::create_dir_all(&d.0).unwrap();
        let kept = ServerId::generate().unwrap();
        let gone = ServerId::generate().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        for days in [0, 7, 8] {
            let day = today - chrono::Days::new(days);
            std::fs::write(d.0.join(file_name(&kept, day)), "{}\n").unwrap();
        }
        std::fs::write(d.0.join(file_name(&gone, today)), "{}\n").unwrap();
        std::fs::write(d.0.join("notes.txt"), "x").unwrap();

        let policies = HashMap::from([(
            kept.clone(),
            Policy {
                retention_days: 7,
                max_bytes: 1024,
            },
        )]);
        assert_eq!(prune(&d.0, &policies, today), 2);
        let left: Vec<NaiveDate> = server_files(&d.0, &kept).iter().map(|f| f.day).collect();
        assert_eq!(left, [today - chrono::Days::new(7), today]);
        assert!(server_files(&d.0, &gone).is_empty());
        assert!(d.0.join("notes.txt").exists());
    }

    #[test]
    fn the_cap_drops_old_days_then_cuts_today() {
        let d = dir();
        std::fs::create_dir_all(&d.0).unwrap();
        let id = ServerId::generate().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        std::fs::write(
            d.0.join(file_name(&id, today - chrono::Days::new(1))),
            "a".repeat(50),
        )
        .unwrap();
        let lines: String = (0..10).map(|i| format!("line-{i:02}-xxxxx\n")).collect();
        std::fs::write(d.0.join(file_name(&id, today)), &lines).unwrap();

        cap(&d.0, &id, 150);
        assert_eq!(server_files(&d.0, &id).len(), 1, "yesterday went first");

        cap(&d.0, &id, 100);
        let text = std::fs::read_to_string(d.0.join(file_name(&id, today))).unwrap();
        assert!(text.len() <= 75, "{text}");
        assert!(
            text.ends_with("line-09-xxxxx\n"),
            "the newest lines stay: {text}"
        );
        assert!(text.starts_with("line-"), "whole lines only: {text}");
    }
}
