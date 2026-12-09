//! From a configured command to the program that actually starts (BACKEND.md
//! §5, ADR-0030).
//!
//! The hub resolves the program itself instead of leaving it to the OS. A bare
//! name is looked up in the child's `PATH` (with `PATHEXT` on Windows), never
//! in the current directory. On Windows only an `.exe` is started: an npm
//! `.cmd` shim is read and its target run directly, and every other batch or
//! script file is refused before a process exists. `cmd.exe` never runs.

mod npm_prefix;
#[cfg_attr(not(windows), allow(dead_code))]
mod shim;

pub use npm_prefix::{NPM_PREFIX_TIMEOUT, NpmPrefix, RunNpmPrefix};

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// What to start for a configured command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// Absolute path of the program that is started, logged and shown.
    pub program: PathBuf,
    /// Arguments placed before the configured ones: the script a shim runs.
    pub leading_args: Vec<OsString>,
    /// Environment changes the shim would have made, applied last.
    pub env: Vec<(OsString, OsString)>,
    /// The shim this was read from, shown and logged next to the program.
    pub shim: Option<PathBuf>,
}

impl Launch {
    fn plain(program: PathBuf) -> Self {
        Self {
            program,
            leading_args: Vec::new(),
            env: Vec::new(),
            shim: None,
        }
    }
}

/// Every message names the file and says what to enter instead (ADR-0030).
#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("the command is empty")]
    Empty,
    #[error(
        "{command:?} is a relative path; enter an absolute path, or a bare program name to look up on PATH"
    )]
    Relative { command: String },
    #[error(
        "{command:?} was not found on PATH; is it installed? If it lives elsewhere, enter its absolute path"
    )]
    NotFound { command: String },
    #[error("{} does not exist", path.display())]
    Missing { path: PathBuf },
    #[error(
        "{} is not an .exe; on Windows only .exe files and npm's .cmd shims are started. Enter the program it runs instead: an .exe, or node.exe with the script path",
        path.display()
    )]
    NotExe { path: PathBuf },
    #[error(
        "{} is a batch file but not one of npm's generated shims; batch files are never run, because Windows would hand them to cmd.exe. Enter the program it calls instead: the .exe, or node.exe with the script path",
        path.display()
    )]
    Batch { path: PathBuf },
    #[error("could not read {}: {source}", path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(
        "{} starts {target:?}, which is neither a node script nor an .exe; enter the program to run directly",
        shim.display()
    )]
    ShimTarget { shim: PathBuf, target: String },
    #[error(
        "{} starts {}, which does not exist; reinstall the package, or enter the program directly",
        shim.display(),
        target.display()
    )]
    ShimTargetMissing { shim: PathBuf, target: PathBuf },
    #[error(
        "{} needs node.exe, which is neither next to it nor on PATH",
        shim.display()
    )]
    NodeNotFound { shim: PathBuf },
    #[error(
        "{} needs node.exe, but node on PATH is {}; enter node.exe's absolute path and the script instead",
        shim.display(),
        node.display()
    )]
    NodeNotExe { shim: PathBuf, node: PathBuf },
}

/// Resolve `command` against the child's environment `env` — the environment
/// the server will get, so a `PATH` from the server's own config counts.
pub fn resolve(
    command: &str,
    env: &[(OsString, OsString)],
    npm_prefix: &dyn NpmPrefix,
) -> Result<Launch, LaunchError> {
    let path = find_program(command, env)?;
    classify(path, env, npm_prefix)
}

/// The file a command names: an absolute path as given, or a bare name found
/// in `PATH`. Relative paths and relative `PATH` entries would depend on the
/// current directory, so they are refused and skipped.
pub fn find_program(command: &str, env: &[(OsString, OsString)]) -> Result<PathBuf, LaunchError> {
    if command.is_empty() {
        return Err(LaunchError::Empty);
    }
    let extensions = extensions(env);
    let given = Path::new(command);
    if has_separator(command) {
        if !given.is_absolute() {
            return Err(LaunchError::Relative {
                command: command.to_owned(),
            });
        }
        // A path written out with an extension is taken as is when it exists,
        // so a script given by path is refused by name rather than not found.
        return std::iter::once(given.to_owned())
            .filter(|p| cfg!(windows) && p.extension().is_some())
            .chain(candidates(given, &extensions))
            .find(|c| runnable(c))
            .ok_or_else(|| LaunchError::Missing {
                path: given.to_owned(),
            });
    }
    let search = env_var(env, "PATH").unwrap_or_default();
    std::env::split_paths(search)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| candidates(&dir.join(command), &extensions))
        .find(|c| runnable(c))
        .ok_or_else(|| LaunchError::NotFound {
            command: command.to_owned(),
        })
}

fn has_separator(command: &str) -> bool {
    command.contains('/') || (cfg!(windows) && command.contains('\\'))
}

/// The value the child will see for `key`: the last entry wins, and on
/// Windows names compare without case, as the OS does.
fn env_var<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsStr> {
    env.iter()
        .rev()
        .find(|(k, _)| {
            if cfg!(windows) {
                k.to_str().is_some_and(|k| k.eq_ignore_ascii_case(key))
            } else {
                k == key
            }
        })
        .map(|(_, v)| v.as_os_str())
}

/// `PATHEXT` as a list, with Windows' default when it is unset or empty.
#[cfg(windows)]
fn extensions(env: &[(OsString, OsString)]) -> Vec<String> {
    let list: Vec<String> = env_var(env, "PATHEXT")
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|e| e.len() > 1 && e.starts_with('.'))
        .map(str::to_owned)
        .collect();
    if list.is_empty() {
        [".COM", ".EXE", ".BAT", ".CMD"].map(str::to_owned).to_vec()
    } else {
        list
    }
}

#[cfg(not(windows))]
fn extensions(_env: &[(OsString, OsString)]) -> Vec<String> {
    Vec::new()
}

/// The files to try for one path. On Windows a name that already carries one
/// of the `PATHEXT` extensions is tried as is; any other name only with each
/// extension appended, so the extensionless `npx` shell script npm also
/// installs next to `npx.cmd` is never picked. Extensions are appended in lower
/// case, the way files are named on disk, so logs show `npx.cmd`, not
/// `npx.CMD`.
fn candidates(path: &Path, extensions: &[String]) -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![path.to_owned()];
    }
    let has_known = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| extensions.iter().any(|e| e[1..].eq_ignore_ascii_case(ext)));
    if has_known {
        return vec![path.to_owned()];
    }
    extensions
        .iter()
        .map(|ext| {
            let mut name = path.as_os_str().to_owned();
            name.push(ext.to_ascii_lowercase());
            PathBuf::from(name)
        })
        .collect()
}

#[cfg(unix)]
fn runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runnable(path: &Path) -> bool {
    path.is_file()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn has_extension(path: &Path, wanted: &str) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case(wanted))
}

#[cfg(windows)]
fn classify(
    path: PathBuf,
    env: &[(OsString, OsString)],
    npm_prefix: &dyn NpmPrefix,
) -> Result<Launch, LaunchError> {
    if has_extension(&path, "exe") {
        Ok(Launch::plain(path))
    } else if has_extension(&path, "cmd") || has_extension(&path, "bat") {
        from_batch(path, env, npm_prefix)
    } else {
        Err(LaunchError::NotExe { path })
    }
}

/// Elsewhere the kernel runs scripts through their shebang, without a shell.
#[cfg(not(windows))]
fn classify(
    path: PathBuf,
    _env: &[(OsString, OsString)],
    _npm_prefix: &dyn NpmPrefix,
) -> Result<Launch, LaunchError> {
    Ok(Launch::plain(path))
}

/// Read a batch file; run what it would have run if it is a known shim.
#[cfg_attr(not(windows), allow(dead_code))]
fn from_batch(
    path: PathBuf,
    env: &[(OsString, OsString)],
    npm_prefix: &dyn NpmPrefix,
) -> Result<Launch, LaunchError> {
    use shim::{PathextRule, Shim};

    let bytes = std::fs::read(&path).map_err(|source| LaunchError::Read {
        path: path.clone(),
        source,
    })?;
    let parsed = std::str::from_utf8(&bytes).ok().and_then(shim::parse);
    let Some(parsed) = parsed else {
        return Err(LaunchError::Batch { path });
    };
    let dir = path.parent().unwrap_or(Path::new("")).to_owned();

    match parsed {
        Shim::Direct { target } => {
            let program = join_target(&dir, &target);
            if !has_extension(&program, "exe") {
                return Err(LaunchError::ShimTarget { shim: path, target });
            }
            if !program.is_file() {
                return Err(LaunchError::ShimTargetMissing {
                    shim: path,
                    target: program,
                });
            }
            Ok(Launch {
                program,
                leading_args: Vec::new(),
                env: Vec::new(),
                shim: Some(path),
            })
        }
        Shim::NodeScript { target, pathext } => {
            let script = join_target(&dir, &target);
            if !script.is_file() {
                return Err(LaunchError::ShimTargetMissing {
                    shim: path,
                    target: script,
                });
            }
            // Both templates trim PATHEXT before node is looked up on PATH.
            let trimmed = env_var(env, "PATHEXT")
                .and_then(OsStr::to_str)
                .map(shim::strip_js);
            let mut lookup = env.to_vec();
            if let Some(value) = &trimmed {
                lookup.push(("PATHEXT".into(), value.into()));
            }
            let (node, from_path) = node_for(&dir, &lookup, &path)?;
            let trim = pathext == PathextRule::Always || from_path;
            Ok(Launch {
                program: node,
                leading_args: vec![script.into_os_string()],
                env: match trimmed {
                    Some(value) if trim => vec![("PATHEXT".into(), value.into())],
                    _ => Vec::new(),
                },
                shim: Some(path),
            })
        }
        Shim::NodeBundled { cli } => {
            let (node, _) = node_for(&dir, env, &path)?;
            let bin = dir.join("node_modules").join("npm").join("bin");
            let mut script = bin.join(cli.script());
            let prefix_js = bin.join("npm-prefix.js");
            if prefix_js.is_file()
                && let Some(prefix) = npm_prefix.global_prefix(&node, &prefix_js)
            {
                let global = prefix
                    .join("node_modules")
                    .join("npm")
                    .join("bin")
                    .join(cli.script());
                if global.is_file() {
                    script = global;
                }
            }
            if !script.is_file() {
                return Err(LaunchError::ShimTargetMissing {
                    shim: path,
                    target: script,
                });
            }
            Ok(Launch {
                program: node,
                leading_args: vec![script.into_os_string()],
                env: Vec::new(),
                shim: Some(path),
            })
        }
    }
}

/// `node.exe` from the shim's directory, else from `PATH` — the choice the
/// shim makes. The flag says whether it came from `PATH`.
#[cfg_attr(not(windows), allow(dead_code))]
fn node_for(
    dir: &Path,
    env: &[(OsString, OsString)],
    shim: &Path,
) -> Result<(PathBuf, bool), LaunchError> {
    let local = dir.join("node.exe");
    if local.is_file() {
        return Ok((local, false));
    }
    let node = find_program("node", env).map_err(|_| LaunchError::NodeNotFound {
        shim: shim.to_owned(),
    })?;
    if !has_extension(&node, "exe") {
        return Err(LaunchError::NodeNotExe {
            shim: shim.to_owned(),
            node,
        });
    }
    Ok((node, true))
}

/// `%dp0%\<target>` with the target's backslash-separated components.
#[cfg_attr(not(windows), allow(dead_code))]
fn join_target(dir: &Path, target: &str) -> PathBuf {
    let mut path = dir.to_owned();
    for component in target.split('\\') {
        path.push(component);
    }
    path
}

#[cfg(test)]
mod tests;
