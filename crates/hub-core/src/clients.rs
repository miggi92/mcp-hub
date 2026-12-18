//! The MCP clients the hub knows: Claude Desktop, Claude Code at user scope,
//! GitHub Copilot in VS Code, and the GitHub Copilot app and CLI
//! (ARCHITECTURE.md §2 `clients`, ADR-0044, ADR-0063, ADR-0064).
//!
//! For each, the hub finds its config file, reads the state of its own
//! `mcp-hub` entry there, plans and applies a change to that one entry, and
//! produces the snippet to copy by hand. It also reads the servers a client's
//! file lists, or a pasted block, for an import.
//!
//! A client's file holds other servers' credentials in plain text. Nothing of
//! it leaves this module for the WebView but entry names, commands, arguments
//! with credential-looking ones hidden, URLs without user info or query, and
//! the names of `env` values and headers.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::config::StartPolicy;
use crate::config::store::write_atomically;
use crate::json_edit::{self, EditError, Object};
use crate::remote::shown_url;
use crate::saved_calls::names_credential;
use crate::secrets::Secret;
use crate::server_admin::{Draft, DraftTransport, DraftValue, NewValue, looks_like_credential};

/// The hub's member in a client's servers object.
pub const ENTRY: &str = "mcp-hub";
/// The bridge's file name without its extension.
pub const BRIDGE_STEM: &str = "mcp-hub-bridge";
/// Beside the client's file; each write replaces it.
pub const BACKUP_SUFFIX: &str = ".mcp-hub-backup";
/// Where Claude keeps its servers.
const SERVERS: &str = "mcpServers";
/// Where VS Code keeps its servers (ADR-0063).
const VSCODE_SERVERS: &str = "servers";
/// Shown in place of a value the WebView must not see.
pub const HIDDEN: &str = "[hidden]";
/// `~/.claude.json` is large; this is far above any real one.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// A pasted block.
pub const MAX_PASTE_BYTES: usize = 1024 * 1024;
const UTF8_BOM: &str = "\u{feff}";
/// Beside Copilot's file; Copilot holds it while it writes (ADR-0064).
const COPILOT_LOCK_SUFFIX: &str = ".copilot-mcp.lock";
/// How long applying waits for Copilot to finish a write of its own.
const LOCK_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientKind {
    ClaudeDesktop,
    ClaudeCode,
    VsCode,
    Copilot,
}

impl ClientKind {
    pub const ALL: [Self; 4] = [
        Self::ClaudeDesktop,
        Self::ClaudeCode,
        Self::VsCode,
        Self::Copilot,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::ClaudeDesktop => "claude-desktop",
            Self::ClaudeCode => "claude-code",
            Self::VsCode => "vscode",
            Self::Copilot => "copilot",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeDesktop => "Claude Desktop",
            Self::ClaudeCode => "Claude Code",
            Self::VsCode => "VS Code (GitHub Copilot)",
            Self::Copilot => "GitHub Copilot (app and CLI)",
        }
    }

    /// The top-level key of its file that holds the servers.
    fn servers_key(self) -> &'static str {
        match self {
            Self::ClaudeDesktop | Self::ClaudeCode | Self::Copilot => SERVERS,
            Self::VsCode => VSCODE_SERVERS,
        }
    }
}

/// Where the clients keep their files on this computer.
#[derive(Debug, Clone)]
pub struct ClientPaths {
    /// Where Claude Desktop's config file may be, the one it reads first
    /// first. The first that exists is used; with none, the last.
    pub desktop_files: Vec<PathBuf>,
    /// Any of these existing says Claude Desktop is installed.
    pub desktop_markers: Vec<PathBuf>,
    pub code_file: PathBuf,
    pub code_markers: Vec<PathBuf>,
    /// The default profile's `mcp.json` in VS Code's user folder.
    pub vscode_file: PathBuf,
    pub vscode_markers: Vec<PathBuf>,
    /// `~/.copilot/mcp-config.json`, shared by the Copilot app and CLI.
    pub copilot_file: PathBuf,
    pub copilot_markers: Vec<PathBuf>,
}

impl ClientPaths {
    /// The places for the user running the hub.
    pub fn for_current_user() -> Option<Self> {
        let home = dirs::home_dir()?;
        let (desktop_files, desktop_markers) = desktop_places(&home)?;
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from);
        let code_file = config_dir
            .as_ref()
            .map_or_else(|| home.join(".claude.json"), |d| d.join(".claude.json"));
        let mut code_markers = vec![code_file.clone(), home.join(".claude")];
        code_markers.extend(config_dir);
        // %APPDATA%, ~/Library/Application Support or ~/.config.
        let vscode_user = dirs::config_dir()?.join("Code").join("User");
        let copilot = home.join(".copilot");
        Some(Self {
            desktop_files,
            desktop_markers,
            code_file,
            code_markers,
            vscode_file: vscode_user.join("mcp.json"),
            vscode_markers: vec![vscode_user],
            copilot_file: copilot.join("mcp-config.json"),
            copilot_markers: vec![copilot],
        })
    }

    fn file(&self, kind: ClientKind) -> PathBuf {
        match kind {
            ClientKind::ClaudeDesktop => self
                .desktop_files
                .iter()
                .find(|f| f.is_file())
                .or(self.desktop_files.last())
                .cloned()
                .unwrap_or_default(),
            ClientKind::ClaudeCode => self.code_file.clone(),
            ClientKind::VsCode => self.vscode_file.clone(),
            ClientKind::Copilot => self.copilot_file.clone(),
        }
    }

    fn installed(&self, kind: ClientKind) -> bool {
        let markers = match kind {
            ClientKind::ClaudeDesktop => &self.desktop_markers,
            ClientKind::ClaudeCode => &self.code_markers,
            ClientKind::VsCode => &self.vscode_markers,
            ClientKind::Copilot => &self.copilot_markers,
        };
        markers.iter().any(|m| m.exists())
    }
}

#[cfg(windows)]
fn desktop_places(_home: &Path) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    const FILE: &str = "claude_desktop_config.json";
    let roaming = dirs::config_dir()?;
    let local = dirs::data_local_dir()?;
    // The packaged app's private copy of %APPDATA% (ADR-0037), read first.
    let mut packages: Vec<PathBuf> = std::fs::read_dir(local.join("Packages"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("Claude_"))
        .map(|e| e.path())
        .collect();
    packages.sort();
    let classic = roaming.join("Claude");
    let mut files: Vec<PathBuf> = packages
        .iter()
        .map(|p| p.join(r"LocalCache\Roaming\Claude").join(FILE))
        .collect();
    files.push(classic.join(FILE));
    let mut markers = packages;
    markers.push(classic);
    Some((files, markers))
}

#[cfg(target_os = "macos")]
fn desktop_places(home: &Path) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    let dir = home.join("Library/Application Support/Claude");
    Some((vec![dir.join("claude_desktop_config.json")], vec![dir]))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_places(_home: &Path) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    let dir = dirs::config_dir()?.join("Claude");
    Some((vec![dir.join("claude_desktop_config.json")], vec![dir]))
}

/// The state of the hub's entry in a client's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryState {
    Absent,
    /// It runs this hub's bridge.
    Current,
    /// It runs something else; installing replaces it.
    Different {
        command: Option<String>,
    },
    /// The file cannot be changed; why.
    Unreadable(String),
}

/// One client as the page shows it.
#[derive(Debug, Clone)]
pub struct Detected {
    pub kind: ClientKind,
    pub installed: bool,
    pub file: PathBuf,
    pub file_exists: bool,
    pub entry: EntryState,
    /// Other entries that run a `mcp-hub-bridge`: Claude would see the hub
    /// twice.
    pub other_bridges: Vec<String>,
    /// How many servers the file lists, the hub's own included.
    pub servers: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Remove,
}

/// A change to a client's file, before it is made.
#[derive(Debug, Clone)]
pub struct Plan {
    pub kind: ClientKind,
    pub action: Action,
    pub file: PathBuf,
    pub creates_file: bool,
    /// `"mcp-hub": …` as it is, with values the WebView must not see hidden.
    pub before: Option<String>,
    /// `"mcp-hub": …` as it will be written.
    pub after: Option<String>,
    /// The file's other servers, by name only.
    pub other_servers: Vec<String>,
    /// The file as read: applying refuses when it changed since.
    pub fingerprint: String,
    /// Whether there is anything to write.
    pub changes: bool,
}

/// The entry for copying by hand.
#[derive(Debug, Clone)]
pub struct Snippet {
    /// `{"mcpServers": {"mcp-hub": …}}`, or `servers` for VS Code.
    pub json: String,
    /// For Claude Code: the `claude mcp add` command.
    pub command: Option<String>,
    /// Without the bridge, the snippet carries a placeholder for its path.
    pub bridge_found: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(
        "mcp-hub-bridge was not found next to the app, so the hub cannot be installed in a client"
    )]
    NoBridge,
    #[error("{0} is not installed on this computer")]
    NotInstalled(&'static str),
    #[error("{} cannot be read: {source}", file.display())]
    Read { file: PathBuf, source: io::Error },
    #[error("{} is left alone: {why}", file.display())]
    Unreadable { file: PathBuf, why: String },
    #[error("{} changed since the preview; look at the change again", .0.display())]
    Changed(PathBuf),
    #[error("the change to {} did not come out as previewed, so nothing was written", .0.display())]
    Verify(PathBuf),
    #[error("{} could not be written: {source}", file.display())]
    Write { file: PathBuf, source: io::Error },
    #[error("{} does not hold the change after writing; another program may have written it at the same moment", .0.display())]
    Lost(PathBuf),
    #[error("{} is locked: {} is writing its config; try again in a moment", .0.display(), .1)]
    Busy(PathBuf, &'static str),
    #[error("{} could not be locked: {source}", file.display())]
    Lock { file: PathBuf, source: io::Error },
}

/// The client's own lock beside its file, held while the hub writes it.
/// Dropping the file releases it.
fn lock_beside(kind: ClientKind, file: &Path) -> Result<Option<std::fs::File>, ClientError> {
    if kind != ClientKind::Copilot {
        return Ok(None);
    }
    let mut lock = file.as_os_str().to_owned();
    lock.push(COPILOT_LOCK_SUFFIX);
    let lock = PathBuf::from(lock);
    // Removing from a client whose folder is gone has nothing to write.
    if !file.parent().is_some_and(Path::is_dir) {
        return Ok(None);
    }
    let lock_error = |source| ClientError::Lock {
        file: lock.clone(),
        source,
    };
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .map_err(lock_error)?;
    let started = Instant::now();
    loop {
        match handle.try_lock() {
            Ok(()) => return Ok(Some(handle)),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ClientError::Busy(lock, kind.name()));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(lock_error(e)),
        }
    }
}

/// A client's file as read.
struct Read {
    bytes: Vec<u8>,
    bom: bool,
    /// Without the BOM.
    text: String,
    value: Map<String, Value>,
}

fn fingerprint(bytes: Option<&[u8]>) -> String {
    match bytes {
        None => "absent".to_owned(),
        Some(bytes) => {
            let mut hasher = DefaultHasher::new();
            bytes.hash(&mut hasher);
            format!("{}-{:016x}", bytes.len(), hasher.finish())
        }
    }
}

/// Read and check a client's file, whose servers are under `key`: `None`
/// when it does not exist.
fn read(file: &Path, key: &str) -> Result<Option<Read>, ClientError> {
    let unreadable = |why: String| ClientError::Unreadable {
        file: file.to_owned(),
        why,
    };
    match std::fs::metadata(file) {
        Ok(meta) if meta.len() > MAX_FILE_BYTES => {
            return Err(unreadable(format!(
                "it is larger than {} MiB",
                MAX_FILE_BYTES / 1024 / 1024
            )));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ClientError::Read {
                file: file.to_owned(),
                source,
            });
        }
    }
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ClientError::Read {
                file: file.to_owned(),
                source,
            });
        }
    };
    let text = String::from_utf8(bytes.clone())
        .map_err(|_| unreadable("it is not UTF-8 text".to_owned()))?;
    let (bom, text) = match text.strip_prefix(UTF8_BOM) {
        Some(rest) => (true, rest.to_owned()),
        None => (false, text),
    };
    // serde_json's message names a line and column, never the text.
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| unreadable(format!("it is not valid JSON ({e})")))?;
    let Value::Object(value) = value else {
        return Err(unreadable("it is not a JSON object".to_owned()));
    };
    match value.get(key) {
        None | Some(Value::Object(_)) => {}
        Some(_) => return Err(unreadable(format!("its {key:?} is not an object"))),
    }
    Ok(Some(Read {
        bytes,
        bom,
        text,
        value,
    }))
}

fn servers_of<'a>(value: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    value.get(key).and_then(Value::as_object)
}

/// Whether `command` runs a `mcp-hub-bridge`, wherever it is.
fn is_bridge(command: &str) -> bool {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let name = name.to_ascii_lowercase();
    name == BRIDGE_STEM || name == format!("{BRIDGE_STEM}.exe")
}

fn same_path(a: &str, b: &Path) -> bool {
    let b = b.to_string_lossy();
    if cfg!(windows) {
        a.replace('/', "\\")
            .eq_ignore_ascii_case(&b.replace('/', "\\"))
    } else {
        a == b
    }
}

fn command_of(entry: &Value) -> Option<&str> {
    entry.get("command").and_then(Value::as_str)
}

/// The hub's entry for `kind`, as text: two-space JSON, keys in the order a
/// person writes them.
fn entry_text(kind: ClientKind, bridge: &str) -> String {
    let command = Value::String(bridge.to_owned()).to_string();
    match kind {
        ClientKind::ClaudeDesktop => {
            format!("{{\n  \"command\": {command},\n  \"args\": []\n}}")
        }
        ClientKind::ClaudeCode | ClientKind::VsCode => {
            format!("{{\n  \"type\": \"stdio\",\n  \"command\": {command},\n  \"args\": []\n}}")
        }
        ClientKind::Copilot => format!(
            "{{\n  \"type\": \"stdio\",\n  \"command\": {command},\n  \"args\": [],\n  \"tools\": [\"*\"]\n}}"
        ),
    }
}

fn member_text(key: &str, value: &str) -> String {
    format!("{}: {value}", Value::String(key.to_owned()))
}

/// `{"mcp-hub": <entry>}`, the value of the servers object.
fn servers_value(entry: &str) -> String {
    format!(
        "{{\n  {}\n}}",
        json_edit::pretty_at(&member_text(ENTRY, entry), "  ", "\n")
    )
}

/// A whole file that holds only the hub's entry, under `key`.
fn file_with(key: &str, entry: &str) -> String {
    format!(
        "{{\n  {}\n}}",
        json_edit::pretty_at(&member_text(key, &servers_value(entry)), "  ", "\n")
    )
}

/// Arguments as they may be shown: the value after a credential-looking flag
/// is hidden, and whether any was.
pub fn shown_args(args: &[String]) -> (Vec<String>, bool) {
    let mut hidden = false;
    let mut hide_next = false;
    let mut shown = Vec::with_capacity(args.len());
    for arg in args {
        if hide_next {
            hide_next = false;
            hidden = true;
            shown.push(HIDDEN.to_owned());
            continue;
        }
        if let Some(flag) = arg.strip_prefix('-') {
            let flag = flag.trim_start_matches('-');
            match flag.split_once('=') {
                Some((name, _)) if names_credential(name) => {
                    hidden = true;
                    let prefix = &arg[..arg.len() - flag.len() + name.len()];
                    shown.push(format!("{prefix}={HIDDEN}"));
                    continue;
                }
                Some(_) => {}
                None => hide_next = names_credential(flag),
            }
        }
        shown.push(arg.clone());
    }
    (shown, hidden)
}

/// An entry as the WebView may see it: the keys a person knows, values that
/// can hold a credential hidden, and every other key's value hidden too.
fn masked(entry: &Value) -> Value {
    let Value::Object(object) = entry else {
        return Value::String(HIDDEN.to_owned());
    };
    let mut shown = Map::new();
    for (key, value) in object {
        let value = match (key.as_str(), value) {
            ("type" | "command" | "cwd", Value::String(_)) => value.clone(),
            ("url", Value::String(url)) => Value::String(shown_url(url)),
            ("args", Value::Array(args)) => {
                let args: Option<Vec<String>> =
                    args.iter().map(|a| a.as_str().map(str::to_owned)).collect();
                match args {
                    Some(args) => Value::from(shown_args(&args).0),
                    None => Value::String(HIDDEN.to_owned()),
                }
            }
            ("tools", Value::Array(tools)) if tools.iter().all(Value::is_string) => value.clone(),
            ("env" | "headers", Value::Object(values)) => Value::Object(
                values
                    .keys()
                    .map(|k| (k.clone(), Value::String(HIDDEN.to_owned())))
                    .collect(),
            ),
            _ => Value::String(HIDDEN.to_owned()),
        };
        shown.insert(key.clone(), value);
    }
    Value::Object(shown)
}

fn edit_error(file: &Path, e: EditError) -> ClientError {
    ClientError::Unreadable {
        file: file.to_owned(),
        why: e.to_string(),
    }
}

/// The clients on this computer, and the bridge the hub's entry runs.
pub struct Clients {
    paths: ClientPaths,
    bridge: Option<PathBuf>,
}

impl Clients {
    pub fn new(paths: ClientPaths, bridge: Option<PathBuf>) -> Self {
        Self { paths, bridge }
    }

    /// `mcp-hub-bridge` in `dir`, if it is there.
    pub fn bridge_in(dir: &Path) -> Option<PathBuf> {
        let name = if cfg!(windows) {
            format!("{BRIDGE_STEM}.exe")
        } else {
            BRIDGE_STEM.to_owned()
        };
        let path = dir.join(name);
        path.is_file().then_some(path)
    }

    pub fn bridge(&self) -> Option<&Path> {
        self.bridge.as_deref()
    }

    pub fn file(&self, kind: ClientKind) -> PathBuf {
        self.paths.file(kind)
    }

    pub fn detect(&self) -> Vec<Detected> {
        ClientKind::ALL
            .into_iter()
            .map(|k| self.detect_one(k))
            .collect()
    }

    pub fn detect_one(&self, kind: ClientKind) -> Detected {
        let file = self.paths.file(kind);
        let mut detected = Detected {
            kind,
            installed: self.paths.installed(kind),
            file_exists: file.is_file(),
            file: file.clone(),
            entry: EntryState::Absent,
            other_bridges: Vec::new(),
            servers: 0,
        };
        let read = match read(&file, kind.servers_key()) {
            Ok(Some(read)) => read,
            Ok(None) => return detected,
            Err(e) => {
                detected.entry = EntryState::Unreadable(match e {
                    ClientError::Unreadable { why, .. } => why,
                    other => other.to_string(),
                });
                return detected;
            }
        };
        let Some(servers) = servers_of(&read.value, kind.servers_key()) else {
            return detected;
        };
        detected.servers = servers.len();
        detected.other_bridges = servers
            .iter()
            .filter(|(name, entry)| *name != ENTRY && command_of(entry).is_some_and(is_bridge))
            .map(|(name, _)| name.clone())
            .collect();
        if let Some(entry) = servers.get(ENTRY) {
            let command = command_of(entry);
            let current = match (command, &self.bridge) {
                (Some(command), Some(bridge)) => same_path(command, bridge),
                (Some(command), None) => is_bridge(command),
                (None, _) => false,
            };
            detected.entry = if current {
                EntryState::Current
            } else {
                EntryState::Different {
                    command: command.map(str::to_owned),
                }
            };
        }
        detected
    }

    fn bridge_text(&self) -> Result<String, ClientError> {
        self.bridge
            .as_ref()
            .map(|b| b.to_string_lossy().into_owned())
            .ok_or(ClientError::NoBridge)
    }

    /// The file's new text, or `None` when nothing changes. The result is
    /// parsed and compared with the change meant, so a fault in the edit
    /// cannot reach the disk.
    fn edited(
        &self,
        kind: ClientKind,
        action: Action,
        file: &Path,
        read: Option<&Read>,
    ) -> Result<Option<String>, ClientError> {
        let key = kind.servers_key();
        let mut expected = read.map(|r| r.value.clone()).unwrap_or_default();
        let new_text = match action {
            Action::Install => {
                let bridge = self.bridge_text()?;
                let entry = entry_text(kind, &bridge);
                let entry_value: Value =
                    serde_json::from_str(&entry).expect("the hub's own entry is JSON");
                let servers = expected
                    .entry(key)
                    .or_insert_with(|| Value::Object(Map::new()));
                let Value::Object(servers) = servers else {
                    unreachable!("read() refuses a non-object servers object");
                };
                if servers.get(ENTRY) == Some(&entry_value) {
                    return Ok(None);
                }
                servers.insert(ENTRY.to_owned(), entry_value);
                match read {
                    None => format!("{}\n", file_with(key, &entry)),
                    Some(read) => {
                        let root = json_edit::object_at(&read.text, 0, "the file")
                            .map_err(|e| edit_error(file, e))?;
                        match root.member(key).map_err(|e| edit_error(file, e))? {
                            Some(member) => {
                                let servers: Object =
                                    json_edit::object_at(&read.text, member.value_start, key)
                                        .map_err(|e| edit_error(file, e))?;
                                json_edit::set_member(&read.text, &servers, ENTRY, &entry)
                            }
                            None => json_edit::set_member(
                                &read.text,
                                &root,
                                key,
                                &servers_value(&entry),
                            ),
                        }
                        .map_err(|e| edit_error(file, e))?
                    }
                }
            }
            Action::Remove => {
                let Some(read) = read else {
                    return Ok(None);
                };
                let removed = expected
                    .get_mut(key)
                    .and_then(Value::as_object_mut)
                    .and_then(|servers| servers.remove(ENTRY));
                if removed.is_none() {
                    return Ok(None);
                }
                let root = json_edit::object_at(&read.text, 0, "the file")
                    .map_err(|e| edit_error(file, e))?;
                let member = root
                    .member(key)
                    .map_err(|e| edit_error(file, e))?
                    .expect("the parsed file has its servers object");
                let servers = json_edit::object_at(&read.text, member.value_start, key)
                    .map_err(|e| edit_error(file, e))?;
                json_edit::remove_member(&read.text, &servers, ENTRY)
                    .map_err(|e| edit_error(file, e))?
            }
        };
        let came_out: Value =
            serde_json::from_str(&new_text).map_err(|_| ClientError::Verify(file.to_owned()))?;
        if came_out != Value::Object(expected) {
            return Err(ClientError::Verify(file.to_owned()));
        }
        let bom = if read.is_some_and(|r| r.bom) {
            UTF8_BOM
        } else {
            ""
        };
        Ok(Some(format!("{bom}{new_text}")))
    }

    /// What `action` would change in `kind`'s file.
    pub fn plan(&self, kind: ClientKind, action: Action) -> Result<Plan, ClientError> {
        if action == Action::Install && !self.paths.installed(kind) {
            return Err(ClientError::NotInstalled(kind.name()));
        }
        let file = self.paths.file(kind);
        let read = read(&file, kind.servers_key())?;
        let new_text = self.edited(kind, action, &file, read.as_ref())?;
        let servers = read
            .as_ref()
            .and_then(|r| servers_of(&r.value, kind.servers_key()));
        let before = servers
            .and_then(|s| s.get(ENTRY))
            .map(|entry| member_text(ENTRY, &pretty(&masked(entry))));
        let after = match action {
            Action::Install => Some(member_text(ENTRY, &entry_text(kind, &self.bridge_text()?))),
            Action::Remove => None,
        };
        Ok(Plan {
            kind,
            action,
            creates_file: read.is_none() && new_text.is_some(),
            before,
            after,
            other_servers: servers
                .map(|s| s.keys().filter(|k| *k != ENTRY).cloned().collect())
                .unwrap_or_default(),
            fingerprint: fingerprint(read.as_ref().map(|r| r.bytes.as_slice())),
            changes: new_text.is_some(),
            file,
        })
    }

    /// Make the change [`Self::plan`] showed, if the file is still as it was
    /// then: back it up, write it atomically, read it back. `false` when
    /// there was nothing to change.
    pub fn apply(
        &self,
        kind: ClientKind,
        action: Action,
        expected: &str,
    ) -> Result<bool, ClientError> {
        if action == Action::Install && !self.paths.installed(kind) {
            return Err(ClientError::NotInstalled(kind.name()));
        }
        let file = self.paths.file(kind);
        // The parent folder exists: `installed` checked it for Copilot.
        let _lock = lock_beside(kind, &file)?;
        let read = read(&file, kind.servers_key())?;
        if fingerprint(read.as_ref().map(|r| r.bytes.as_slice())) != expected {
            return Err(ClientError::Changed(file));
        }
        let Some(new_text) = self.edited(kind, action, &file, read.as_ref())? else {
            return Ok(false);
        };
        let write_error = |source| ClientError::Write {
            file: file.clone(),
            source,
        };
        if let Some(read) = &read {
            let mut backup = file.clone().into_os_string();
            backup.push(BACKUP_SUFFIX);
            write_atomically(Path::new(&backup), &read.bytes).map_err(write_error)?;
        }
        write_atomically(&file, new_text.as_bytes()).map_err(write_error)?;
        let written = std::fs::read(&file).map_err(write_error)?;
        if written != new_text.as_bytes() {
            return Err(ClientError::Lost(file));
        }
        tracing::info!(client = kind.id(), file = %file.display(), ?action, "changed a client's config");
        Ok(true)
    }

    /// The entry to copy into `kind`'s file by hand.
    pub fn snippet(&self, kind: ClientKind) -> Snippet {
        let bridge = self.bridge.as_ref().map_or_else(
            || "<path to mcp-hub-bridge>".to_owned(),
            |b| b.to_string_lossy().into_owned(),
        );
        let json = file_with(kind.servers_key(), &entry_text(kind, &bridge));
        let command = (kind == ClientKind::ClaudeCode)
            .then(|| format!("claude mcp add --scope user {ENTRY} -- \"{bridge}\""));
        Snippet {
            json,
            command,
            bridge_found: self.bridge.is_some(),
        }
    }

    /// The text of `kind`'s file, for an import.
    pub fn import_source(&self, kind: ClientKind) -> Result<String, ClientError> {
        let file = self.paths.file(kind);
        match read(&file, kind.servers_key())? {
            Some(read) => Ok(read.text),
            None => Err(ClientError::Unreadable {
                file,
                why: "it does not exist".to_owned(),
            }),
        }
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

// ---------------------------------------------------------------- import --

/// One entry of a client's file or a pasted block, as the WebView may see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Its name in the source.
    pub key: String,
    /// The alias it would get.
    pub alias: String,
    pub transport: Option<CandidateTransport>,
    /// Its `env` values or headers, by name.
    pub values: Vec<CandidateValue>,
    /// An argument was hidden; it is imported as it is.
    pub hidden_args: bool,
    /// Why it cannot be imported.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        cwd: Option<String>,
    },
    Http {
        url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateValue {
    pub name: String,
    /// Goes to the secret store.
    pub secret: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ImportError {
    #[error("the block is larger than {} KiB", MAX_PASTE_BYTES / 1024)]
    TooLarge,
    #[error("the block is not valid JSON ({0})")]
    NotJson(String),
    #[error("the block lists no servers")]
    NoServers,
}

/// An entry as read, with everything needed to add it.
struct Parsed {
    transport: DraftTransport,
    values: Vec<(String, String)>,
}

/// The entries of a source, by name, in the order of their names.
fn entries(text: &str) -> Result<Vec<(String, Value)>, ImportError> {
    let text = text.trim().trim_start_matches(UTF8_BOM);
    // A fragment such as `"mcpServers": {…}` or `"name": {…}` is common in
    // documentation; it is read inside braces.
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(first) => serde_json::from_str(&format!("{{{text}}}"))
            .map_err(|_| ImportError::NotJson(first.to_string()))?,
    };
    let Value::Object(mut root) = value else {
        return Err(ImportError::NoServers);
    };
    let is_entry = |v: &Value| v.get("command").is_some() || v.get("url").is_some();
    // VS Code's `servers` (ADR-0063), unless it is itself a server so named.
    let vscode = !root.contains_key(SERVERS)
        && root
            .get(VSCODE_SERVERS)
            .is_some_and(|v| v.is_object() && !is_entry(v));
    let key = if vscode { VSCODE_SERVERS } else { SERVERS };
    let entries = match root.remove(key) {
        Some(Value::Object(servers)) => servers,
        Some(_) => return Err(ImportError::NoServers),
        None if is_entry(&Value::Object(root.clone())) => {
            Map::from_iter([("server".to_owned(), Value::Object(root))])
        }
        None if !root.is_empty() && root.values().all(Value::is_object) => root,
        None => return Err(ImportError::NoServers),
    };
    if entries.is_empty() {
        return Err(ImportError::NoServers);
    }
    Ok(entries.into_iter().collect())
}

fn strings(value: Option<&Value>, what: &str) -> Result<Vec<String>, String> {
    match value {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| {
                i.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("an entry of its {what} is not a string"))
            })
            .collect(),
        Some(_) => Err(format!("its {what} is not a list")),
    }
}

fn string_map(value: Option<&Value>, what: &str) -> Result<Vec<(String, String)>, String> {
    match value {
        None => Ok(Vec::new()),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(k, v)| {
                v.as_str()
                    .map(|v| (k.clone(), v.to_owned()))
                    .ok_or_else(|| format!("its {what} value {k:?} is not a string"))
            })
            .collect(),
        Some(_) => Err(format!("its {what} is not an object")),
    }
}

fn parse_entry(entry: &Value) -> Result<Parsed, String> {
    let Value::Object(object) = entry else {
        return Err("the entry is not a JSON object".to_owned());
    };
    let kind = object.get("type").and_then(Value::as_str);
    if kind == Some("sse") {
        return Err("SSE servers cannot be imported yet; the form does not take them".to_owned());
    }
    if let Some(command) = object.get("command") {
        let command = command
            .as_str()
            .ok_or("its command is not a string")?
            .to_owned();
        if is_bridge(&command) {
            return Err("this entry runs mcp-hub itself".to_owned());
        }
        let cwd = match object.get("cwd") {
            None => None,
            Some(Value::String(cwd)) => Some(PathBuf::from(cwd)),
            Some(_) => return Err("its cwd is not a string".to_owned()),
        };
        return Ok(Parsed {
            transport: DraftTransport::Stdio {
                command,
                args: strings(object.get("args"), "args")?,
                cwd,
            },
            values: string_map(object.get("env"), "env")?,
        });
    }
    if let Some(url) = object.get("url") {
        let url = url.as_str().ok_or("its url is not a string")?.to_owned();
        return Ok(Parsed {
            transport: DraftTransport::Http { url, auth: None },
            values: string_map(object.get("headers"), "headers")?,
        });
    }
    Err("the entry has neither a command nor a url".to_owned())
}

/// An alias the rules accept, made from an entry's name.
fn alias_for(key: &str) -> String {
    let mut alias = String::new();
    for c in key.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            alias.push(c);
        } else if !alias.is_empty() && !alias.ends_with('-') {
            alias.push('-');
        }
    }
    let mut alias: String = alias.trim_end_matches('-').chars().take(31).collect();
    alias.truncate(alias.trim_end_matches('-').len());
    if crate::naming::validate_alias(&alias).is_err() {
        alias = "server".to_owned();
    }
    alias
}

/// A pasted block must fit in [`MAX_PASTE_BYTES`].
pub fn check_paste(text: &str) -> Result<(), ImportError> {
    if text.len() > MAX_PASTE_BYTES {
        Err(ImportError::TooLarge)
    } else {
        Ok(())
    }
}

/// What a source holds, for the preview.
pub fn scan_import(text: &str) -> Result<Vec<Candidate>, ImportError> {
    let mut taken: Vec<String> = Vec::new();
    Ok(entries(text)?
        .into_iter()
        .map(|(key, entry)| {
            let mut alias = alias_for(&key);
            let base = alias.clone();
            let mut n = 2;
            while taken.contains(&alias) {
                let suffix = format!("-{n}");
                alias = format!("{}{suffix}", &base[..base.len().min(31 - suffix.len())]);
                n += 1;
            }
            taken.push(alias.clone());
            match parse_entry(&entry) {
                Ok(parsed) => {
                    let (transport, hidden_args) = match &parsed.transport {
                        DraftTransport::Stdio { command, args, cwd } => {
                            let (args, hidden) = shown_args(args);
                            (
                                CandidateTransport::Stdio {
                                    command: command.clone(),
                                    args,
                                    cwd: cwd.as_ref().map(|c| c.to_string_lossy().into_owned()),
                                },
                                hidden,
                            )
                        }
                        DraftTransport::Http { url, .. } => (
                            CandidateTransport::Http {
                                url: shown_url(url),
                            },
                            false,
                        ),
                    };
                    let values = parsed
                        .values
                        .iter()
                        .map(|(name, _)| CandidateValue {
                            name: name.clone(),
                            secret: looks_like_credential(&parsed.transport, name),
                        })
                        .collect();
                    Candidate {
                        key,
                        alias,
                        transport: Some(transport),
                        values,
                        hidden_args,
                        problem: None,
                    }
                }
                Err(problem) => Candidate {
                    key,
                    alias,
                    transport: None,
                    values: Vec::new(),
                    hidden_args: false,
                    problem: Some(problem),
                },
            }
        })
        .collect())
}

/// A picked entry's key, and its draft or why it has none.
pub type Picked = (String, Result<Draft, String>);

/// The draft for each picked entry, `(key, alias)`, in the order picked: a
/// value under a credential's name becomes a secret, every other one a
/// literal.
pub fn import_drafts(text: &str, picks: &[(String, String)]) -> Result<Vec<Picked>, ImportError> {
    let entries = entries(text)?;
    Ok(picks
        .iter()
        .map(|(key, alias)| {
            let draft = entries
                .iter()
                .find(|(k, _)| k == key)
                .ok_or_else(|| "the source no longer has this entry".to_owned())
                .and_then(|(_, entry)| parse_entry(entry))
                .map(|parsed| {
                    let values = parsed
                        .values
                        .into_iter()
                        .map(|(name, value)| {
                            let value = if looks_like_credential(&parsed.transport, &name) {
                                NewValue::Secret(Secret::new(value))
                            } else {
                                NewValue::Literal(value)
                            };
                            DraftValue { name, value }
                        })
                        .collect();
                    Draft {
                        alias: alias.clone(),
                        display_name: (key != alias).then(|| key.clone()),
                        description: None,
                        enabled: true,
                        start_policy: StartPolicy::default(),
                        transport: parsed.transport,
                        values,
                        hint: None,
                        bearer: None,
                    }
                });
            (key.clone(), draft)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::fresh_ulid;

    struct Place {
        dir: PathBuf,
        clients: Clients,
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn place(bridge: bool) -> Place {
        let dir = std::env::temp_dir().join(format!("mcp-hub-clients-{}", fresh_ulid().unwrap()));
        std::fs::create_dir_all(dir.join("desktop")).unwrap();
        let paths = ClientPaths {
            desktop_files: vec![dir.join("desktop/claude_desktop_config.json")],
            desktop_markers: vec![dir.join("desktop")],
            code_file: dir.join(".claude.json"),
            code_markers: vec![dir.join(".claude.json"), dir.join(".claude")],
            vscode_file: dir.join("Code/User/mcp.json"),
            vscode_markers: vec![dir.join("Code/User")],
            copilot_file: dir.join(".copilot/mcp-config.json"),
            copilot_markers: vec![dir.join(".copilot")],
        };
        let bridge = bridge.then(|| dir.join("bin").join("mcp-hub-bridge.exe"));
        Place {
            clients: Clients::new(paths, bridge),
            dir,
        }
    }

    /// A value no scanner would mistake for a placeholder.
    fn credential() -> String {
        format!("v-{}", fresh_ulid().unwrap())
    }

    #[test]
    fn nothing_installed_is_said_so() {
        let place = place(true);
        let code = place.clients.detect_one(ClientKind::ClaudeCode);
        assert!(!code.installed);
        assert!(!code.file_exists);
        assert_eq!(code.entry, EntryState::Absent);
        assert!(matches!(
            place.clients.plan(ClientKind::ClaudeCode, Action::Install),
            Err(ClientError::NotInstalled("Claude Code"))
        ));
        // Claude Desktop's folder exists, its file does not yet.
        let desktop = place.clients.detect_one(ClientKind::ClaudeDesktop);
        assert!(desktop.installed);
        assert!(!desktop.file_exists);
    }

    #[test]
    fn install_then_remove_gives_back_the_same_bytes() {
        let place = place(true);
        let token = credential();
        let original = format!(
            "{{\n  \"numStartups\": 12,\n  \"ratio\": 1.50,\n  \"mcpServers\": {{\n    \"sap\": {{\n      \"command\": \"npx\",\n      \"env\": {{ \"SAP_PASSWORD\": \"{token}\" }}\n    }}\n  }},\n  \"zzz\": [true]\n}}\n"
        );
        let file = place.dir.join(".claude.json");
        std::fs::write(&file, &original).unwrap();

        let plan = place
            .clients
            .plan(ClientKind::ClaudeCode, Action::Install)
            .unwrap();
        assert!(plan.changes);
        assert!(!plan.creates_file);
        assert_eq!(plan.before, None);
        assert!(
            plan.after
                .as_deref()
                .unwrap()
                .contains("\"type\": \"stdio\"")
        );
        assert_eq!(plan.other_servers, ["sap"]);
        assert!(
            place
                .clients
                .apply(ClientKind::ClaudeCode, Action::Install, &plan.fingerprint)
                .unwrap()
        );

        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.contains("\"ratio\": 1.50"), "{written}");
        assert!(written.contains(&token));
        let backup =
            std::fs::read_to_string(place.dir.join(".claude.json.mcp-hub-backup")).unwrap();
        assert_eq!(backup, original);
        assert_eq!(
            place.clients.detect_one(ClientKind::ClaudeCode).entry,
            EntryState::Current
        );

        // Installing again changes nothing.
        let again = place
            .clients
            .plan(ClientKind::ClaudeCode, Action::Install)
            .unwrap();
        assert!(!again.changes);

        let remove = place
            .clients
            .plan(ClientKind::ClaudeCode, Action::Remove)
            .unwrap();
        assert!(remove.before.is_some());
        assert!(
            place
                .clients
                .apply(ClientKind::ClaudeCode, Action::Remove, &remove.fingerprint)
                .unwrap()
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    }

    #[test]
    fn a_file_that_changed_since_the_preview_is_not_written() {
        let place = place(true);
        let file = place.dir.join("desktop/claude_desktop_config.json");
        std::fs::write(&file, "{}").unwrap();
        let plan = place
            .clients
            .plan(ClientKind::ClaudeDesktop, Action::Install)
            .unwrap();
        std::fs::write(&file, "{ }").unwrap();
        assert!(matches!(
            place.clients.apply(
                ClientKind::ClaudeDesktop,
                Action::Install,
                &plan.fingerprint
            ),
            Err(ClientError::Changed(_))
        ));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ }");
    }

    #[test]
    fn a_missing_desktop_file_is_created() {
        let place = place(true);
        let plan = place
            .clients
            .plan(ClientKind::ClaudeDesktop, Action::Install)
            .unwrap();
        assert!(plan.creates_file);
        assert!(
            place
                .clients
                .apply(
                    ClientKind::ClaudeDesktop,
                    Action::Install,
                    &plan.fingerprint
                )
                .unwrap()
        );
        let file = place.dir.join("desktop/claude_desktop_config.json");
        let value: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let command = value[SERVERS][ENTRY]["command"].as_str().unwrap();
        assert!(command.ends_with("mcp-hub-bridge.exe"));
        assert!(value[SERVERS][ENTRY].get("type").is_none());
    }

    #[test]
    fn a_broken_file_is_left_alone_and_no_bridge_installs_nothing() {
        let place = place(true);
        let file = place.dir.join("desktop/claude_desktop_config.json");
        std::fs::write(&file, "{ \"mcpServers\": ").unwrap();
        assert!(matches!(
            place.clients.detect_one(ClientKind::ClaudeDesktop).entry,
            EntryState::Unreadable(_)
        ));
        assert!(matches!(
            place
                .clients
                .plan(ClientKind::ClaudeDesktop, Action::Install),
            Err(ClientError::Unreadable { .. })
        ));

        let without = self::place(false);
        assert!(matches!(
            without
                .clients
                .plan(ClientKind::ClaudeDesktop, Action::Install),
            Err(ClientError::NoBridge)
        ));
        assert!(
            without
                .clients
                .snippet(ClientKind::ClaudeCode)
                .command
                .unwrap()
                .contains("<path to mcp-hub-bridge>")
        );
    }

    #[test]
    fn a_foreign_entry_shows_no_values() {
        let place = place(true);
        let token = credential();
        let file = place.dir.join("desktop/claude_desktop_config.json");
        std::fs::write(
            &file,
            format!(
                r#"{{"mcpServers": {{"mcp-hub": {{"command": "old", "args": ["--token", "{token}"], "env": {{"KEY": "{token}"}}, "auth": "{token}"}}, "dev": {{"command": "C:\\x\\mcp-hub-bridge.exe"}}}}}}"#
            ),
        )
        .unwrap();
        let detected = place.clients.detect_one(ClientKind::ClaudeDesktop);
        assert_eq!(
            detected.entry,
            EntryState::Different {
                command: Some("old".into())
            }
        );
        assert_eq!(detected.other_bridges, ["dev"]);
        let plan = place
            .clients
            .plan(ClientKind::ClaudeDesktop, Action::Install)
            .unwrap();
        let before = plan.before.unwrap();
        assert!(!before.contains(&token), "{before}");
        assert!(before.contains("KEY"));
    }

    #[test]
    fn vscode_keeps_its_servers_under_servers() {
        let place = place(true);
        let vscode = place.clients.detect_one(ClientKind::VsCode);
        assert!(!vscode.installed);
        assert!(matches!(
            place.clients.plan(ClientKind::VsCode, Action::Install),
            Err(ClientError::NotInstalled("VS Code (GitHub Copilot)"))
        ));

        let dir = place.dir.join("Code/User");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mcp.json");
        // A missing file is created with `servers`, not `mcpServers`.
        let plan = place
            .clients
            .plan(ClientKind::VsCode, Action::Install)
            .unwrap();
        assert!(plan.creates_file);
        assert!(
            place
                .clients
                .apply(ClientKind::VsCode, Action::Install, &plan.fingerprint)
                .unwrap()
        );
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(value[VSCODE_SERVERS][ENTRY]["type"], "stdio");
        assert!(value.get(SERVERS).is_none());
        assert_eq!(
            place.clients.detect_one(ClientKind::VsCode).entry,
            EntryState::Current
        );
        std::fs::remove_file(&file).unwrap();

        // An existing file keeps its other keys and servers byte for byte.
        let original = "{\n\t\"servers\": {\n\t\t\"github\": {\n\t\t\t\"type\": \"http\",\n\t\t\t\"url\": \"https://api.githubcopilot.com/mcp/\"\n\t\t}\n\t},\n\t\"inputs\": []\n}";
        std::fs::write(&file, original).unwrap();
        let detected = place.clients.detect_one(ClientKind::VsCode);
        assert_eq!(detected.entry, EntryState::Absent);
        assert_eq!(detected.servers, 1);
        let plan = place
            .clients
            .plan(ClientKind::VsCode, Action::Install)
            .unwrap();
        assert_eq!(plan.other_servers, ["github"]);
        place
            .clients
            .apply(ClientKind::VsCode, Action::Install, &plan.fingerprint)
            .unwrap();
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.contains("\"inputs\": []"), "{written}");
        let remove = place
            .clients
            .plan(ClientKind::VsCode, Action::Remove)
            .unwrap();
        place
            .clients
            .apply(ClientKind::VsCode, Action::Remove, &remove.fingerprint)
            .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);

        // Its servers are read for an import, and the snippet uses `servers`.
        let text = place.clients.import_source(ClientKind::VsCode).unwrap();
        let candidates = scan_import(&text).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].key, "github");
        let snippet = place.clients.snippet(ClientKind::VsCode);
        assert!(snippet.json.contains("\"servers\""));
        assert!(!snippet.json.contains("mcpServers"));
        assert_eq!(snippet.command, None);

        // A commented file, as VS Code allows, is left alone.
        std::fs::write(&file, "{\n  // mine\n  \"servers\": {}\n}").unwrap();
        assert!(matches!(
            place.clients.detect_one(ClientKind::VsCode).entry,
            EntryState::Unreadable(_)
        ));
    }

    #[test]
    fn copilot_gets_every_tool_and_its_lock_is_respected() {
        let place = place(true);
        assert!(!place.clients.detect_one(ClientKind::Copilot).installed);
        let dir = place.dir.join(".copilot");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mcp-config.json");
        let original = "{\n  \"mcpServers\": {\n    \"playwright\": {\n      \"tools\": [\"*\"],\n      \"type\": \"stdio\",\n      \"command\": \"npx\",\n      \"args\": [\"@playwright/mcp@latest\"]\n    }\n  }\n}";
        std::fs::write(&file, original).unwrap();

        let plan = place
            .clients
            .plan(ClientKind::Copilot, Action::Install)
            .unwrap();
        assert_eq!(plan.other_servers, ["playwright"]);
        assert!(
            plan.after
                .as_deref()
                .unwrap()
                .contains("\"tools\": [\"*\"]")
        );

        // While Copilot holds its lock, nothing is written.
        let lock = std::fs::File::create(dir.join("mcp-config.json.copilot-mcp.lock")).unwrap();
        lock.lock().unwrap();
        assert!(matches!(
            place
                .clients
                .apply(ClientKind::Copilot, Action::Install, &plan.fingerprint),
            Err(ClientError::Busy(..))
        ));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        lock.unlock().unwrap();

        assert!(
            place
                .clients
                .apply(ClientKind::Copilot, Action::Install, &plan.fingerprint)
                .unwrap()
        );
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(value[SERVERS][ENTRY]["tools"], serde_json::json!(["*"]));
        assert_eq!(
            place.clients.detect_one(ClientKind::Copilot).entry,
            EntryState::Current
        );
        // The hub's own entry shows its tools in a later diff.
        let remove = place
            .clients
            .plan(ClientKind::Copilot, Action::Remove)
            .unwrap();
        assert!(remove.before.as_deref().unwrap().contains("\"*\""));
        place
            .clients
            .apply(ClientKind::Copilot, Action::Remove, &remove.fingerprint)
            .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        assert_eq!(place.clients.snippet(ClientKind::Copilot).command, None);

        // The app writes new stdio servers as "local"; they import like any other.
        let candidates = scan_import(
            r#"{"mcpServers": {"io.github.UI5/mcp-server": {"tools": ["*"], "type": "local", "command": "npx", "args": ["-y", "@ui5/mcp-server"], "env": {"UI5_LOG_LVL": "info"}}}}"#,
        )
        .unwrap();
        assert_eq!(candidates[0].problem, None);
        assert_eq!(candidates[0].alias, "io-github-ui5-mcp-server");
    }

    #[test]
    fn args_after_credential_flags_are_hidden() {
        let args: Vec<String> = [
            "--port",
            "80",
            "--api-key",
            "x",
            "--token=y",
            "-p",
            "z",
            "--keyword",
            "w",
        ]
        .map(String::from)
        .to_vec();
        let (shown, hidden) = shown_args(&args);
        assert!(hidden);
        assert_eq!(
            shown,
            [
                "--port",
                "80",
                "--api-key",
                HIDDEN,
                "--token=[hidden]",
                "-p",
                "z",
                "--keyword",
                "w"
            ]
        );
    }

    #[test]
    fn an_import_lists_entries_without_values() {
        let token = credential();
        let pasted = format!(
            r#""mcpServers": {{
                "SAP Notes": {{"command": "npx", "args": ["-y", "sap", "--password", "{token}"], "env": {{"SAP_PASSWORD": "{token}", "SAP_HOST": "h"}}}},
                "remote": {{"type": "http", "url": "https://u:{token}@example.com/mcp?k={token}", "headers": {{"Authorization": "Bearer {token}"}}}},
                "old": {{"type": "sse", "url": "https://example.com/sse"}},
                "me": {{"command": "/opt/mcp-hub-bridge"}},
                "sap-notes": {{"command": "x", "env": {{"N": 1}}}}
            }}"#
        );
        let candidates = scan_import(&pasted).unwrap();
        let debug = format!("{candidates:?}");
        assert!(!debug.contains(&token), "{debug}");
        let by_key = |k: &str| candidates.iter().find(|c| c.key == k).unwrap();

        let notes = by_key("SAP Notes");
        assert_eq!(notes.problem, None);
        assert!(notes.hidden_args);
        assert_eq!(
            notes.values,
            [
                CandidateValue {
                    name: "SAP_HOST".into(),
                    secret: false
                },
                CandidateValue {
                    name: "SAP_PASSWORD".into(),
                    secret: true
                },
            ]
        );
        assert_eq!(
            by_key("remote").transport,
            Some(CandidateTransport::Http {
                url: "https://example.com/mcp".into()
            })
        );
        assert!(by_key("old").problem.as_deref().unwrap().contains("SSE"));
        assert!(
            by_key("me")
                .problem
                .as_deref()
                .unwrap()
                .contains("mcp-hub itself")
        );
        assert!(
            by_key("sap-notes")
                .problem
                .as_deref()
                .unwrap()
                .contains("not a string")
        );
        // Two entries that make the same alias get different ones.
        assert_ne!(notes.alias, by_key("sap-notes").alias);
        assert_eq!(notes.alias, "sap-notes");

        let drafts = import_drafts(
            &pasted,
            &[
                ("SAP Notes".into(), "notes".into()),
                ("old".into(), "old".into()),
            ],
        )
        .unwrap();
        let draft = drafts[0].1.as_ref().unwrap();
        assert_eq!(draft.alias, "notes");
        assert_eq!(draft.display_name.as_deref(), Some("SAP Notes"));
        let password = draft
            .values
            .iter()
            .find(|v| v.name == "SAP_PASSWORD")
            .unwrap();
        assert!(matches!(&password.value, NewValue::Secret(s) if s.expose() == token));
        let host = draft.values.iter().find(|v| v.name == "SAP_HOST").unwrap();
        assert!(matches!(&host.value, NewValue::Literal(h) if h == "h"));
        assert!(drafts[1].1.is_err());
    }

    #[test]
    fn other_shapes_of_a_block_are_read() {
        assert_eq!(scan_import(r#"{"command": "x"}"#).unwrap()[0].key, "server");
        assert_eq!(
            scan_import(r#"{"a": {"url": "https://e.com"}}"#).unwrap()[0].key,
            "a"
        );
        assert_eq!(
            scan_import(r#"{"servers": {"b": {"command": "x"}}, "inputs": []}"#).unwrap()[0].key,
            "b"
        );
        // A server that is itself named `servers`.
        assert_eq!(
            scan_import(r#"{"servers": {"command": "x"}}"#).unwrap()[0].key,
            "servers"
        );
        assert_eq!(scan_import("[]"), Err(ImportError::NoServers));
        assert!(matches!(scan_import("nope"), Err(ImportError::NotJson(_))));
        assert_eq!(alias_for("My Server!"), "my-server");
        assert_eq!(alias_for("hub"), "server");
        assert_eq!(alias_for("___"), "server");
    }
}
