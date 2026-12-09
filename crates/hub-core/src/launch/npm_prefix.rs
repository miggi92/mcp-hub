//! Node's bundled `npx.cmd`/`npm.cmd` ask `npm-prefix.js` where npm's global
//! prefix is, so that a globally updated npm wins over the bundled one. The
//! hub asks the same question the same way, minus `cmd.exe` (ADR-0030).

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How the global prefix is found. A trait so resolution can be tested without
/// running node.
pub trait NpmPrefix {
    /// What `node <script>` prints as npm's global prefix, if anything usable.
    fn global_prefix(&self, node: &Path, script: &Path) -> Option<PathBuf>;
}

/// Run `node.exe npm-prefix.js` as the shim would have: with the child's own
/// environment and working directory, argv only, no shell.
#[derive(Debug, Clone)]
pub struct RunNpmPrefix {
    pub env: Vec<(OsString, OsString)>,
    pub cwd: Option<PathBuf>,
    pub timeout: Duration,
}

/// The batch file waits for ever; the hub does not. On timeout it falls back
/// to the bundled CLI, which the shim would also have run had the lookup
/// printed nothing.
pub const NPM_PREFIX_TIMEOUT: Duration = Duration::from_secs(10);

/// More than any path; the rest is not read.
const OUTPUT_MAX: u64 = 64 * 1024;

impl RunNpmPrefix {
    pub fn new(env: Vec<(OsString, OsString)>, cwd: Option<PathBuf>) -> Self {
        Self {
            env,
            cwd,
            timeout: NPM_PREFIX_TIMEOUT,
        }
    }
}

impl NpmPrefix for RunNpmPrefix {
    fn global_prefix(&self, node: &Path, script: &Path) -> Option<PathBuf> {
        let mut command = Command::new(node);
        command
            .arg(script)
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW, as for the server itself.
            command.creation_flags(0x0800_0000);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                tracing::warn!(node = %node.display(), error = %e, "could not ask npm for its global prefix");
                return None;
            }
        };
        let stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.take(OUTPUT_MAX).read_to_end(&mut out);
            out
        });

        let deadline = Instant::now() + self.timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    tracing::warn!(script = %script.display(), "npm's global prefix lookup did not finish; using the bundled npm");
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        // The exit status does not matter: like `FOR /F`, take whatever was
        // printed.
        let out = reader.join().ok()?;
        last_line(&String::from_utf8_lossy(&out))
    }
}

/// `FOR /F "delims="` over the output: every non-empty line not starting with
/// `;` is assigned in turn, so the last one wins. Only an absolute path is of
/// any use as a prefix.
pub(crate) fn last_line(output: &str) -> Option<PathBuf> {
    output
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .rfind(|line| !line.is_empty() && !line.starts_with(';'))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_usable_line_wins() {
        let (a, b) = if cfg!(windows) {
            (r"C:\a", r"C:\b")
        } else {
            ("/a", "/b")
        };
        assert_eq!(last_line(&format!("{a}\r\n")), Some(PathBuf::from(a)));
        assert_eq!(last_line(&format!("{a}\n{b}\n")), Some(PathBuf::from(b)));
        assert_eq!(
            last_line(&format!("{a}\n;comment\n\n")),
            Some(PathBuf::from(a))
        );
        assert_eq!(last_line(&format!("{a}\nrelative\n")), None);
        assert_eq!(last_line(""), None);
    }
}
