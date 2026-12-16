//! The `/clients` page and the import into `/servers/new` (BACKEND.md §3,
//! ADR-0044, ADR-0063, ADR-0064): which clients are connected, Claude and
//! GitHub Copilot with the hub installed or not, and their servers to import.
//!
//! Reading and writing a client's file needs no running hub; importing adds
//! servers to it, so that does.

use std::path::PathBuf;

use hub_core::clients::{
    self, Action, Candidate, CandidateTransport, ClientError, ClientKind, ClientPaths, Clients,
    EntryState, ImportError,
};
use hub_core::server_admin::EditError;
use tauri::State;

use crate::commands::Answer;
use crate::dto::{
    ClientAction, ClientEntryState, ClientPlan, ClientSnippet, ClientView, CommandError,
    ConnectedClientView, ErrorCode, ImportCandidate, ImportPick, ImportResult, ImportSource,
    ImportValue, TransportKind,
};
use crate::edit::edit_error;
use crate::shell::Shell;

/// The clients on this computer, found once when the app starts.
pub struct ClientsState(Option<Clients>);

impl ClientsState {
    /// The bridge an install points to is the one next to this executable:
    /// in development, the cargo target folder (ADR-0044).
    pub fn for_current_user() -> Self {
        let bridge = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(PathBuf::from))
            .and_then(|dir| Clients::bridge_in(&dir));
        if bridge.is_none() {
            tracing::warn!(
                "mcp-hub-bridge is not next to the app: the hub cannot be installed in a client"
            );
        }
        Self(ClientPaths::for_current_user().map(|paths| Clients::new(paths, bridge)))
    }

    fn get(&self) -> Answer<&Clients> {
        self.0.as_ref().ok_or_else(|| {
            CommandError::new(
                ErrorCode::NotFound,
                "the home folder was not found, so no client can be looked for",
            )
        })
    }
}

fn kind(id: &str) -> Answer<ClientKind> {
    ClientKind::from_id(id).ok_or_else(|| {
        CommandError::new(ErrorCode::NotFound, format!("{id:?} is not a known client"))
    })
}

fn action(action: ClientAction) -> Action {
    match action {
        ClientAction::Install => Action::Install,
        ClientAction::Remove => Action::Remove,
    }
}

fn client_error(e: ClientError) -> CommandError {
    let code = match &e {
        ClientError::NoBridge | ClientError::NotInstalled(_) => ErrorCode::Refused,
        ClientError::Changed(_) | ClientError::Busy(..) => ErrorCode::Refused,
        ClientError::Unreadable { .. } | ClientError::Read { .. } => ErrorCode::Config,
        ClientError::Verify(_)
        | ClientError::Write { .. }
        | ClientError::Lost(_)
        | ClientError::Lock { .. } => ErrorCode::File,
    };
    CommandError::new(code, e.to_string())
}

fn import_error(e: ImportError) -> CommandError {
    CommandError::new(ErrorCode::Invalid, e.to_string())
}

fn view(clients: &Clients, detected: clients::Detected) -> ClientView {
    let (entry, entry_command, problem) = match detected.entry {
        EntryState::Absent => (ClientEntryState::Absent, None, None),
        EntryState::Current => (ClientEntryState::Current, None, None),
        EntryState::Different { command } => (ClientEntryState::Different, command, None),
        EntryState::Unreadable(why) => (ClientEntryState::Unreadable, None, Some(why)),
    };
    ClientView {
        id: detected.kind.id().to_owned(),
        name: detected.kind.name().to_owned(),
        installed: detected.installed,
        file: detected.file.display().to_string(),
        file_exists: detected.file_exists,
        entry,
        entry_command,
        problem,
        other_bridges: detected.other_bridges,
        servers: u32::try_from(detected.servers).unwrap_or(u32::MAX),
        bridge: clients.bridge().map(|b| b.display().to_string()),
    }
}

#[tauri::command]
pub async fn clients_detect(clients: State<'_, ClientsState>) -> Answer<Vec<ClientView>> {
    let clients = clients.get()?;
    Ok(clients
        .detect()
        .into_iter()
        .map(|d| view(clients, d))
        .collect())
}

#[tauri::command]
pub async fn clients_plan(
    clients: State<'_, ClientsState>,
    client_id: String,
    action: ClientAction,
) -> Answer<ClientPlan> {
    let plan = clients
        .get()?
        .plan(kind(&client_id)?, self::action(action))
        .map_err(client_error)?;
    Ok(ClientPlan {
        client_id,
        action: match plan.action {
            Action::Install => ClientAction::Install,
            Action::Remove => ClientAction::Remove,
        },
        file: plan.file.display().to_string(),
        creates_file: plan.creates_file,
        before: plan.before,
        after: plan.after,
        other_servers: plan.other_servers,
        fingerprint: plan.fingerprint,
        changes: plan.changes,
    })
}

/// Write the change `clients_plan` showed; `false` when there was nothing
/// to write.
#[tauri::command]
pub async fn clients_apply(
    clients: State<'_, ClientsState>,
    client_id: String,
    action: ClientAction,
    expected: String,
) -> Answer<bool> {
    clients
        .get()?
        .apply(kind(&client_id)?, self::action(action), &expected)
        .map_err(client_error)
}

#[tauri::command]
pub async fn clients_snippet(
    clients: State<'_, ClientsState>,
    client_id: String,
) -> Answer<ClientSnippet> {
    let snippet = clients.get()?.snippet(kind(&client_id)?);
    Ok(ClientSnippet {
        json: snippet.json,
        command: snippet.command,
        bridge_found: snippet.bridge_found,
    })
}

#[tauri::command]
pub async fn clients_connected(shell: State<'_, Shell>) -> Answer<Vec<ConnectedClientView>> {
    Ok(shell.connected())
}

/// The text an import reads: a client's file, or the pasted block.
fn source_text(clients: &ClientsState, source: ImportSource) -> Answer<String> {
    match (source.client_id, source.text) {
        (Some(id), None) => clients
            .get()?
            .import_source(kind(&id)?)
            .map_err(client_error),
        (None, Some(text)) => {
            clients::check_paste(&text).map_err(import_error)?;
            Ok(text)
        }
        _ => Err(CommandError::new(
            ErrorCode::Invalid,
            "an import reads either a client's file or a pasted block",
        )),
    }
}

fn candidate(c: Candidate) -> ImportCandidate {
    let mut view = ImportCandidate {
        key: c.key,
        alias: c.alias,
        transport: None,
        command: None,
        args: Vec::new(),
        cwd: None,
        url: None,
        values: c
            .values
            .into_iter()
            .map(|v| ImportValue {
                name: v.name,
                secret: v.secret,
            })
            .collect(),
        hidden_args: c.hidden_args,
        problem: c.problem,
    };
    match c.transport {
        Some(CandidateTransport::Stdio { command, args, cwd }) => {
            view.transport = Some(TransportKind::Stdio);
            view.command = Some(command);
            view.args = args;
            view.cwd = cwd;
        }
        Some(CandidateTransport::Http { url }) => {
            view.transport = Some(TransportKind::Http);
            view.url = Some(url);
        }
        None => {}
    }
    view
}

#[tauri::command]
pub async fn servers_import_scan(
    clients: State<'_, ClientsState>,
    source: ImportSource,
) -> Answer<Vec<ImportCandidate>> {
    let text = source_text(&clients, source)?;
    Ok(clients::scan_import(&text)
        .map_err(import_error)?
        .into_iter()
        .map(candidate)
        .collect())
}

/// Add each picked entry as a server, one after the other. The source is
/// read again, so the values never pass through the WebView.
#[tauri::command]
pub async fn servers_import(
    shell: State<'_, Shell>,
    clients: State<'_, ClientsState>,
    source: ImportSource,
    picks: Vec<ImportPick>,
) -> Answer<Vec<ImportResult>> {
    let text = source_text(&clients, source)?;
    let picks: Vec<(String, String)> = picks.into_iter().map(|p| (p.key, p.alias)).collect();
    let drafts = clients::import_drafts(&text, &picks).map_err(import_error)?;
    shell
        .with_host(async |host| {
            let mut results = Vec::with_capacity(drafts.len());
            for (key, draft) in drafts {
                let result = match draft {
                    Err(problem) => ImportResult {
                        key,
                        id: None,
                        problems: vec![problem],
                    },
                    Ok(draft) => match host.add_server(draft).await {
                        Ok(id) => ImportResult {
                            key,
                            id: Some(id.to_string()),
                            problems: Vec::new(),
                        },
                        Err(EditError::Invalid(issues)) => ImportResult {
                            key,
                            id: None,
                            problems: issues.iter().map(ToString::to_string).collect(),
                        },
                        Err(other) => ImportResult {
                            key,
                            id: None,
                            problems: vec![edit_error(other).message],
                        },
                    },
                };
                results.push(result);
            }
            Ok(results)
        })
        .await
}
