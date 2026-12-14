//! The file log's files (BACKEND.md §8.1, ADR-0045): where they are, keeping
//! them within their age and size, and reading the recent part of them for
//! the diagnostics bundle. Writing them is the shell's `tracing` setup.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// File names are `mcp-hub.<date>.log`.
pub const PREFIX: &str = "mcp-hub";
pub const SUFFIX: &str = "log";
/// All of them together stay under this.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// `logs` under the local app directory.
pub fn log_dir() -> io::Result<PathBuf> {
    Ok(hub_ipc::app_local_dir()?.join("logs"))
}

/// The log files in `dir`, newest first by name, which holds the date.
fn log_files(dir: &Path) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with(&format!("{PREFIX}.")) && name.ends_with(&format!(".{SUFFIX}"))
        })
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file()
                .then(|| (e.path(), meta.len(), meta.modified().ok()))
        })
        .collect();
    files.sort_by(|a, b| b.0.file_name().cmp(&a.0.file_name()));
    files
}

/// Delete files last written more than `retention_days` ago, then the oldest
/// until the rest are under `max_total` bytes. The newest file always stays.
/// Returns how many were deleted.
pub fn prune(dir: &Path, retention_days: u32, max_total: u64, now: SystemTime) -> usize {
    let cutoff = now
        .checked_sub(Duration::from_secs(u64::from(retention_days) * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut deleted = 0;
    let mut total = 0u64;
    for (index, (path, len, modified)) in log_files(dir).into_iter().enumerate() {
        let too_old = modified.is_some_and(|m| m < cutoff);
        let too_much = total.saturating_add(len) > max_total;
        if index > 0 && (too_old || too_much) {
            match std::fs::remove_file(&path) {
                Ok(()) => deleted += 1,
                Err(e) => {
                    tracing::warn!(file = %path.display(), error = %e, "an old log file could not be deleted")
                }
            }
        } else {
            total = total.saturating_add(len);
        }
    }
    deleted
}

/// The last `max_bytes` of the log, oldest line first, across as many files
/// as that reaches, starting at a whole line. Also the files it came from.
pub fn recent(dir: &Path, max_bytes: u64) -> (String, Vec<String>) {
    let mut parts: Vec<String> = Vec::new();
    let mut names = Vec::new();
    let mut left = max_bytes;
    for (path, len, _) in log_files(dir) {
        if left == 0 {
            break;
        }
        let take = len.min(left);
        let Ok(text) = tail(&path, take) else {
            continue;
        };
        let text = if take < len {
            // Cut at a line start, so no half line opens the section.
            text.split_once('\n')
                .map_or("", |(_, rest)| rest)
                .to_owned()
        } else {
            text
        };
        left -= take;
        if text.is_empty() {
            continue;
        }
        names.push(
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        parts.push(text);
    }
    parts.reverse();
    names.reverse();
    (parts.concat(), names)
}

fn tail(path: &Path, bytes: u64) -> io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(bytes)))?;
    let mut buffer = Vec::with_capacity(usize::try_from(bytes).unwrap_or(0));
    file.take(bytes).read_to_end(&mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer).into_owned())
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
        let dir = std::env::temp_dir().join(format!("mcp-hub-logs-{}", fresh_ulid().unwrap()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    #[test]
    fn the_newest_lines_are_read_across_files() {
        let d = dir();
        std::fs::write(d.0.join("mcp-hub.2026-12-13.log"), "a1\na2\n").unwrap();
        std::fs::write(d.0.join("mcp-hub.2026-12-14.log"), "b1\nb2\n").unwrap();
        std::fs::write(d.0.join("other.txt"), "x\n").unwrap();

        let (all, files) = recent(&d.0, 1024);
        assert_eq!(all, "a1\na2\nb1\nb2\n");
        assert_eq!(files, ["mcp-hub.2026-12-13.log", "mcp-hub.2026-12-14.log"]);

        // Eight bytes: today's file whole, and a cut that starts at a line.
        let (some, files) = recent(&d.0, 8);
        assert_eq!(some, "b1\nb2\n");
        assert_eq!(files, ["mcp-hub.2026-12-14.log"]);
        let (cut, _) = recent(&d.0, 10);
        assert_eq!(cut, "a2\nb1\nb2\n");
    }

    #[test]
    fn old_and_too_many_files_go_but_the_newest_stays() {
        let d = dir();
        for day in 10..=14 {
            std::fs::write(d.0.join(format!("mcp-hub.2026-12-{day}.log")), "0123456789").unwrap();
        }
        // Everything is new: only the size cap applies, 25 bytes keeps two.
        assert_eq!(prune(&d.0, 14, 25, SystemTime::now()), 3);
        assert_eq!(log_files(&d.0).len(), 2);
        // A year later every file is too old, but the newest stays.
        let later = SystemTime::now() + Duration::from_secs(365 * 86_400);
        assert_eq!(prune(&d.0, 14, MAX_TOTAL_BYTES, later), 1);
        let left = log_files(&d.0);
        assert_eq!(left.len(), 1);
        assert!(left[0].0.ends_with("mcp-hub.2026-12-14.log"));
    }
}
