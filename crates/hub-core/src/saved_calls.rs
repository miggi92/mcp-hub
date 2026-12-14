//! Saved calls: named arguments for one tool, resource or prompt of a server,
//! to run again after a change (DATA-MODEL.md §10, ADR-0015). One file per
//! server, `saved-calls/<serverId>.json`, next to `config.json`.
//!
//! Arguments are plain data in a plain file, so a call whose arguments hold
//! a value the server's run must not show, or a non-empty value under a name
//! that says it is a credential, is not saved (ADR-0043).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::store::write_atomically;
use crate::ids::{ServerId, fresh_ulid};
use crate::redact::Redactor;

/// The directory under the configuration's.
pub const DIR_NAME: &str = "saved-calls";

/// What a saved call runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SavedKind {
    ToolCall,
    ResourceRead,
    PromptGet,
}

/// How its last run ended, in the words of the call log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LastOutcome {
    Ok,
    ToolError,
    ProtocolError,
    Timeout,
    Cancelled,
    TransportError,
    /// Not sent: the arguments did not fit the tool's schema.
    Invalid,
    /// Not sent: the server took no calls.
    NotServing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedCall {
    /// `call_` and a ULID.
    pub id: String,
    pub server_id: ServerId,
    pub name: String,
    pub kind: SavedKind,
    /// The server's own name for the tool or prompt, or the resource's URI on
    /// the server: it survives a rename of the alias.
    pub target: String,
    /// Tool or prompt arguments; empty for a resource.
    #[serde(default)]
    pub arguments: Map<String, Value>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub last_run_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_outcome: Option<LastOutcome>,
}

#[derive(Debug, thiserror::Error)]
pub enum SavedCallError {
    #[error("there is no saved call {0}")]
    NotFound(String),
    #[error("a saved call needs a name")]
    NoName,
    #[error(
        "the argument {0} holds a credential; saved calls are kept in a plain file, so it is not saved"
    )]
    Credential(String),
    #[error("{path}: {source}")]
    File { path: PathBuf, source: io::Error },
    #[error("{path} cannot be read: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("no id: {0}")]
    Id(#[from] getrandom::Error),
}

/// The saved calls of every server, one file each. Writes are serialised so
/// two at once cannot lose one.
#[derive(Debug)]
pub struct SavedCalls {
    dir: PathBuf,
    writing: Mutex<()>,
}

impl SavedCalls {
    /// Saved calls under `config_dir`.
    pub fn in_dir(config_dir: &Path) -> Self {
        Self {
            dir: config_dir.join(DIR_NAME),
            writing: Mutex::new(()),
        }
    }

    fn file(&self, server: &ServerId) -> PathBuf {
        self.dir.join(format!("{server}.json"))
    }

    /// A server's saved calls, oldest first; none when it has no file.
    pub fn list(&self, server: &ServerId) -> Result<Vec<SavedCall>, SavedCallError> {
        let path = self.file(server);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => return Err(SavedCallError::File { path, source }),
        };
        serde_json::from_str(&text).map_err(|source| SavedCallError::Parse { path, source })
    }

    fn write(&self, server: &ServerId, calls: &[SavedCall]) -> Result<(), SavedCallError> {
        let path = self.file(server);
        if calls.is_empty() {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    Err(SavedCallError::File { path, source: e })
                }
                _ => Ok(()),
            };
        }
        fs::create_dir_all(&self.dir).map_err(|source| SavedCallError::File {
            path: self.dir.clone(),
            source,
        })?;
        let mut text = serde_json::to_vec_pretty(calls).unwrap_or_default();
        text.push(b'\n');
        write_atomically(&path, &text).map_err(|source| SavedCallError::File { path, source })
    }

    /// Save a call. `redactor` is what the server's current run must not
    /// show: an argument holding one of its values is refused, and so is a
    /// non-empty value under a credential's name.
    pub fn save(
        &self,
        server: &ServerId,
        name: &str,
        kind: SavedKind,
        target: &str,
        arguments: Map<String, Value>,
        redactor: &Redactor,
    ) -> Result<SavedCall, SavedCallError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(SavedCallError::NoName);
        }
        if let Some(path) = credential_in(&arguments, redactor) {
            return Err(SavedCallError::Credential(path));
        }
        let call = SavedCall {
            id: format!("call_{}", fresh_ulid()?),
            server_id: server.clone(),
            name: name.to_owned(),
            kind,
            target: target.to_owned(),
            arguments,
            created_at: Utc::now(),
            last_run_at: None,
            last_outcome: None,
        };
        let _writing = self.lock();
        let mut calls = self.list(server)?;
        calls.push(call.clone());
        self.write(server, &calls)?;
        Ok(call)
    }

    /// One saved call of a server.
    pub fn get(&self, server: &ServerId, id: &str) -> Result<SavedCall, SavedCallError> {
        self.list(server)?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| SavedCallError::NotFound(id.to_owned()))
    }

    /// Note how a run ended.
    pub fn ran(
        &self,
        server: &ServerId,
        id: &str,
        outcome: LastOutcome,
    ) -> Result<SavedCall, SavedCallError> {
        let _writing = self.lock();
        let mut calls = self.list(server)?;
        let call = calls
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| SavedCallError::NotFound(id.to_owned()))?;
        call.last_run_at = Some(Utc::now());
        call.last_outcome = Some(outcome);
        let call = call.clone();
        self.write(server, &calls)?;
        Ok(call)
    }

    pub fn remove(&self, server: &ServerId, id: &str) -> Result<(), SavedCallError> {
        let _writing = self.lock();
        let mut calls = self.list(server)?;
        let before = calls.len();
        calls.retain(|c| c.id != id);
        if calls.len() == before {
            return Err(SavedCallError::NotFound(id.to_owned()));
        }
        self.write(server, &calls)
    }

    /// Forget every saved call of a server that was removed.
    pub fn forget(&self, server: &ServerId) -> Result<(), SavedCallError> {
        let _writing = self.lock();
        self.write(server, &[])
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.writing.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Where in `arguments` a credential sits, if anywhere: a value `redactor`
/// masks, or a non-empty string under a credential's name.
fn credential_in(arguments: &Map<String, Value>, redactor: &Redactor) -> Option<String> {
    fn walk(path: &str, value: &Value, redactor: &Redactor, depth: usize) -> Option<String> {
        if depth > 32 {
            return None;
        }
        match value {
            Value::String(s) => (redactor.redact(s).1 > 0).then(|| path.to_owned()),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .find_map(|(i, v)| walk(&format!("{path}[{i}]"), v, redactor, depth + 1)),
            Value::Object(fields) => fields.iter().find_map(|(name, v)| {
                let here = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                let named = names_credential(name) && v.as_str().is_some_and(|s| !s.is_empty());
                if named {
                    Some(here)
                } else {
                    walk(&here, v, redactor, depth + 1)
                }
            }),
            _ => None,
        }
    }
    walk("", &Value::Object(arguments.clone()), redactor, 0)
}

/// Whether an argument's name says it holds a credential, word by word:
/// `password`, `apiKey`, `access_token`, but not `keyword` or `maxTokens`.
pub(crate) fn names_credential(name: &str) -> bool {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut lower_before = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            words.extend((!word.is_empty()).then(|| std::mem::take(&mut word)));
            lower_before = false;
            continue;
        }
        if c.is_uppercase() && lower_before {
            words.push(std::mem::take(&mut word));
        }
        lower_before = c.is_lowercase() || c.is_ascii_digit();
        word.extend(c.to_lowercase());
    }
    words.extend((!word.is_empty()).then_some(word));
    let single = [
        "password",
        "passwd",
        "pwd",
        "passphrase",
        "secret",
        "token",
        "credential",
        "credentials",
        "authorization",
        "cookie",
        "apikey",
    ];
    words.iter().any(|w| single.contains(&w.as_str()))
        || words.windows(2).any(|pair| {
            matches!(
                (pair[0].as_str(), pair[1].as_str()),
                ("api" | "access" | "private" | "secret" | "client", "key")
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dir() -> Dir {
        let dir = std::env::temp_dir().join(format!("mcp-hub-saved-{}", fresh_ulid().unwrap()));
        fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn calls_are_saved_run_and_removed_per_server() {
        let dir = dir();
        let calls = SavedCalls::in_dir(&dir.0);
        let (a, b) = (ServerId::generate().unwrap(), ServerId::generate().unwrap());
        let none = Redactor::default();
        assert!(calls.list(&a).unwrap().is_empty());

        let read = calls
            .save(
                &a,
                " Read T000 ",
                SavedKind::ToolCall,
                "GetTable",
                args(json!({ "table": "T000", "rows": 10 })),
                &none,
            )
            .unwrap();
        assert_eq!(read.name, "Read T000");
        assert!(read.id.starts_with("call_"));
        calls
            .save(&b, "other", SavedKind::PromptGet, "p", Map::new(), &none)
            .unwrap();
        assert_eq!(calls.list(&a).unwrap(), std::slice::from_ref(&read));

        let ran = calls.ran(&a, &read.id, LastOutcome::ToolError).unwrap();
        assert_eq!(ran.last_outcome, Some(LastOutcome::ToolError));
        assert!(ran.last_run_at.is_some());
        assert_eq!(calls.get(&a, &read.id).unwrap(), ran);

        calls.remove(&a, &read.id).unwrap();
        assert!(calls.list(&a).unwrap().is_empty());
        assert!(!dir.0.join(DIR_NAME).join(format!("{a}.json")).exists());
        assert!(matches!(
            calls.remove(&a, &read.id),
            Err(SavedCallError::NotFound(_))
        ));
        calls.forget(&b).unwrap();
        assert!(calls.list(&b).unwrap().is_empty());
        assert!(matches!(
            calls.save(&a, "  ", SavedKind::ToolCall, "t", Map::new(), &none),
            Err(SavedCallError::NoName)
        ));
    }

    #[test]
    fn credential_names_go_by_word() {
        for name in [
            "password",
            "userPassword",
            "api_key",
            "apiKey",
            "X-Api-Key",
            "access_token",
            "clientSecret",
            "SAP_PASSWORD",
        ] {
            assert!(names_credential(name), "{name}");
        }
        for name in [
            "keyword",
            "key",
            "maxTokens",
            "author",
            "tokenizer",
            "monkey",
        ] {
            assert!(!names_credential(name), "{name}");
        }
    }

    #[test]
    fn a_credential_is_never_written() {
        let dir = dir();
        let calls = SavedCalls::in_dir(&dir.0);
        let server = ServerId::generate().unwrap();
        // Made up at run time, so no scanner takes it for a real one.
        let secret = format!("canary-{}", fresh_ulid().unwrap());
        let redactor = Redactor::new([secret.as_str()]);

        for (arguments, path) in [
            (
                json!({ "filter": { "user": "S0001", "note": secret } }),
                "filter.note",
            ),
            (json!({ "items": ["a", secret] }), "items[1]"),
            (
                json!({ "login": { "password": "typed by hand" } }),
                "login.password",
            ),
        ] {
            match calls.save(
                &server,
                "x",
                SavedKind::ToolCall,
                "t",
                args(arguments),
                &redactor,
            ) {
                Err(SavedCallError::Credential(found)) => assert_eq!(found, path),
                other => panic!("{other:?}"),
            }
        }
        assert!(calls.list(&server).unwrap().is_empty());
        // An empty value under such a name is no credential.
        calls
            .save(
                &server,
                "x",
                SavedKind::ToolCall,
                "t",
                args(json!({ "password": "" })),
                &redactor,
            )
            .unwrap();
        let text = fs::read_to_string(dir.0.join(DIR_NAME).join(format!("{server}.json"))).unwrap();
        assert!(!text.contains(&secret));
    }
}
