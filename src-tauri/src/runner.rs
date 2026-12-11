//! The tool runner and saved calls for the WebView (BACKEND.md §3, §8.3,
//! ADR-0015, ADR-0043): one call made by hand at a time per run id, along the
//! path a client's call takes, cancellable from the app; saved calls kept per
//! server and run again one by one.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use hub_core::calls::masked;
use hub_core::ids::ServerId;
use hub_core::manual::{Manual, NotSent};
use hub_core::proxy::{Failure, HubProxy};
use hub_core::redact::Redactor;
use hub_core::saved_calls::{self, LastOutcome, SavedCall, SavedCallError};
use serde::Serialize;
use serde_json::{Map, Value};
use tauri::State;
use tokio::sync::oneshot;

use crate::commands::{Answer, server_id};
use crate::dto::{
    CommandError, ErrorCode, PayloadView, RunOutcome, RunResult, SavedCallView, SavedKind,
    SchemaIssueView,
};
use crate::shell::Shell;

/// An answer larger than this is shown cut: the WebView is not a place for
/// megabytes of JSON.
const SHOWN_BYTES: u64 = 1024 * 1024;

/// The runs in flight, by the id the WebView gave each, so it can cancel one.
#[derive(Default)]
pub struct Runs(Mutex<HashMap<String, oneshot::Sender<()>>>);

/// Removes its run from [`Runs`] when the run ends, however it ends.
struct Running<'a> {
    runs: &'a Runs,
    id: String,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.runs.lock().remove(&self.id);
    }
}

impl Runs {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<()>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A run under `id`, and what resolves when the WebView cancels it.
    fn begin(&self, id: &str) -> Answer<(Running<'_>, impl Future<Output = ()> + use<>)> {
        let (cancel, cancelled) = oneshot::channel();
        let mut runs = self.lock();
        if id.is_empty() || runs.contains_key(id) {
            return Err(CommandError::new(
                ErrorCode::Refused,
                "a run with that id is already going",
            ));
        }
        runs.insert(id.to_owned(), cancel);
        let stop = async move {
            // A sender dropped without a cancel is the run's end, not a cancel.
            if cancelled.await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        Ok((
            Running {
                runs: self,
                id: id.to_owned(),
            },
            stop,
        ))
    }
}

/// What a manual run needs from the host, taken out so a long call does not
/// hold the host: a restart of the hub would wait for it.
async fn prepared(shell: &Shell, id: &ServerId) -> Answer<(HubProxy, Arc<Redactor>)> {
    shell
        .with_host(async |host| {
            if host.registry().get(id).is_none() {
                return Err(no_server());
            }
            Ok((host.proxy(), host.registry().calls().redactor(id)))
        })
        .await
}

fn no_server() -> CommandError {
    CommandError::new(ErrorCode::NotFound, "there is no such server")
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The WebView's view of how a manual call ended. Everything the server said
/// is masked with the run's redactor first.
fn settle<T: Serialize>(
    manual: Manual<T>,
    started: Instant,
    redactor: &Redactor,
    tool_error: impl FnOnce(&T) -> bool,
) -> Answer<RunResult> {
    let duration_ms = elapsed_ms(started);
    let blank = |outcome| RunResult {
        outcome,
        duration_ms,
        result: None,
        message: None,
        issues: Vec::new(),
    };
    Ok(match manual {
        Err(NotSent::NoServer) => return Err(no_server()),
        Err(NotSent::NoTarget) => {
            return Err(CommandError::new(
                ErrorCode::NotFound,
                "the server offers nothing by that name now",
            ));
        }
        Err(NotSent::NotServing(why)) => RunResult {
            message: Some(redactor.apply(&why)),
            ..blank(RunOutcome::NotServing)
        },
        Err(NotSent::Invalid(issues)) => RunResult {
            issues: issues
                .into_iter()
                .map(|i| SchemaIssueView {
                    path: i.path,
                    message: i.message,
                })
                .collect(),
            ..blank(RunOutcome::Invalid)
        },
        Ok(Ok(answer)) => {
            let outcome = if tool_error(&answer) {
                RunOutcome::ToolError
            } else {
                RunOutcome::Ok
            };
            let shown = masked(&answer, redactor, SHOWN_BYTES);
            RunResult {
                result: Some(PayloadView {
                    json: shown.json,
                    truncated_bytes: shown.truncated_bytes,
                    redactions: shown.redactions,
                }),
                ..blank(outcome)
            }
        }
        Ok(Err(failure)) => RunResult {
            message: Some(redactor.apply(&failure.message())),
            ..blank(match failure {
                Failure::Cancelled => RunOutcome::Cancelled,
                Failure::Server(_) => RunOutcome::ProtocolError,
                Failure::Timeout(_) => RunOutcome::Timeout,
                Failure::Other(_) => RunOutcome::TransportError,
            })
        },
    })
}

fn tool(
    proxy: &HubProxy,
    id: &ServerId,
    name: &str,
    arguments: Map<String, Value>,
    stop: impl Future<Output = ()>,
    redactor: &Redactor,
) -> impl Future<Output = Answer<RunResult>> {
    let started = Instant::now();
    async move {
        let manual = proxy.manual_tool(id, name, arguments, stop).await;
        settle(manual, started, redactor, |r| r.is_error == Some(true))
    }
}

/// Call a tool of a running server by its own name.
#[tauri::command]
pub async fn servers_call_tool(
    shell: State<'_, Shell>,
    runs: State<'_, Runs>,
    id: String,
    name: String,
    arguments: Option<Map<String, Value>>,
    run_id: String,
) -> Answer<RunResult> {
    let id = server_id(&id)?;
    let (proxy, redactor) = prepared(&shell, &id).await?;
    let (_running, stop) = runs.begin(&run_id)?;
    tool(
        &proxy,
        &id,
        &name,
        arguments.unwrap_or_default(),
        stop,
        &redactor,
    )
    .await
}

/// Read a resource of a running server by its own URI.
#[tauri::command]
pub async fn servers_read_resource(
    shell: State<'_, Shell>,
    runs: State<'_, Runs>,
    id: String,
    uri: String,
    run_id: String,
) -> Answer<RunResult> {
    let id = server_id(&id)?;
    let (proxy, redactor) = prepared(&shell, &id).await?;
    let (_running, stop) = runs.begin(&run_id)?;
    let started = Instant::now();
    let manual = proxy.manual_read(&id, &uri, stop).await;
    settle(manual, started, &redactor, |_| false)
}

/// Get a prompt of a running server by its own name.
#[tauri::command]
pub async fn servers_get_prompt(
    shell: State<'_, Shell>,
    runs: State<'_, Runs>,
    id: String,
    name: String,
    arguments: Option<Map<String, Value>>,
    run_id: String,
) -> Answer<RunResult> {
    let id = server_id(&id)?;
    let (proxy, redactor) = prepared(&shell, &id).await?;
    let (_running, stop) = runs.begin(&run_id)?;
    let started = Instant::now();
    let manual = proxy
        .manual_prompt(&id, &name, arguments.unwrap_or_default(), stop)
        .await;
    settle(manual, started, &redactor, |_| false)
}

/// Ping a running server once.
#[tauri::command]
pub async fn servers_ping(
    shell: State<'_, Shell>,
    runs: State<'_, Runs>,
    id: String,
    run_id: String,
) -> Answer<RunResult> {
    let id = server_id(&id)?;
    let (proxy, redactor) = prepared(&shell, &id).await?;
    let (_running, stop) = runs.begin(&run_id)?;
    let started = Instant::now();
    let manual = proxy
        .manual_ping(&id, stop)
        .await
        .map(|answered| answered.map(|_| ()));
    let mut result = settle(manual, started, &redactor, |()| false)?;
    // Nothing to show of a ping's empty answer but how long it took.
    result.result = None;
    Ok(result)
}

/// Cancel a run in flight; the server is told. A run already over is no
/// error: the two can cross.
#[tauri::command]
pub fn servers_cancel_run(runs: State<'_, Runs>, run_id: String) {
    if let Some(cancel) = runs.lock().remove(&run_id) {
        let _ = cancel.send(());
    }
}

fn kind_dto(kind: saved_calls::SavedKind) -> SavedKind {
    match kind {
        saved_calls::SavedKind::ToolCall => SavedKind::ToolCall,
        saved_calls::SavedKind::ResourceRead => SavedKind::ResourceRead,
        saved_calls::SavedKind::PromptGet => SavedKind::PromptGet,
    }
}

fn outcome_dto(outcome: LastOutcome) -> RunOutcome {
    match outcome {
        LastOutcome::Ok => RunOutcome::Ok,
        LastOutcome::ToolError => RunOutcome::ToolError,
        LastOutcome::ProtocolError => RunOutcome::ProtocolError,
        LastOutcome::Timeout => RunOutcome::Timeout,
        LastOutcome::Cancelled => RunOutcome::Cancelled,
        LastOutcome::TransportError => RunOutcome::TransportError,
        LastOutcome::Invalid => RunOutcome::Invalid,
        LastOutcome::NotServing => RunOutcome::NotServing,
    }
}

fn last_outcome(outcome: RunOutcome) -> LastOutcome {
    match outcome {
        RunOutcome::Ok => LastOutcome::Ok,
        RunOutcome::ToolError => LastOutcome::ToolError,
        RunOutcome::ProtocolError => LastOutcome::ProtocolError,
        RunOutcome::Timeout => LastOutcome::Timeout,
        RunOutcome::Cancelled => LastOutcome::Cancelled,
        RunOutcome::TransportError => LastOutcome::TransportError,
        RunOutcome::Invalid => LastOutcome::Invalid,
        RunOutcome::NotServing => LastOutcome::NotServing,
    }
}

pub(crate) fn saved_view(call: SavedCall) -> SavedCallView {
    SavedCallView {
        id: call.id,
        server_id: call.server_id.to_string(),
        name: call.name,
        kind: kind_dto(call.kind),
        target: call.target,
        arguments: call.arguments,
        created_at: call.created_at.to_rfc3339(),
        last_run_at: call.last_run_at.map(|at| at.to_rfc3339()),
        last_outcome: call.last_outcome.map(outcome_dto),
    }
}

fn saved_error(error: SavedCallError) -> CommandError {
    match error {
        SavedCallError::NotFound(_) => CommandError::new(ErrorCode::NotFound, error.to_string()),
        SavedCallError::NoName | SavedCallError::Credential(_) => {
            CommandError::new(ErrorCode::Invalid, error.to_string())
        }
        SavedCallError::File { .. } | SavedCallError::Parse { .. } | SavedCallError::Id(_) => {
            CommandError::new(
                ErrorCode::File,
                "the saved calls could not be read or written",
            )
            .with_detail(error.to_string())
        }
    }
}

#[tauri::command]
pub async fn saved_calls_list(shell: State<'_, Shell>, id: String) -> Answer<Vec<SavedCallView>> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            let calls = host.saved_calls().list(&id).map_err(saved_error)?;
            Ok(calls.into_iter().map(saved_view).collect())
        })
        .await
}

/// Save a call. Refused when an argument holds a credential: the run's
/// secret values, or a value under a credential's name (ADR-0043).
#[tauri::command]
pub async fn saved_calls_save(
    shell: State<'_, Shell>,
    id: String,
    name: String,
    kind: SavedKind,
    target: String,
    arguments: Option<Map<String, Value>>,
) -> Answer<SavedCallView> {
    let id = server_id(&id)?;
    let kind = match kind {
        SavedKind::ToolCall => saved_calls::SavedKind::ToolCall,
        SavedKind::ResourceRead => saved_calls::SavedKind::ResourceRead,
        SavedKind::PromptGet => saved_calls::SavedKind::PromptGet,
    };
    shell
        .with_host(async |host| {
            if host.registry().get(&id).is_none() {
                return Err(no_server());
            }
            let redactor = host.registry().calls().redactor(&id);
            host.saved_calls()
                .save(
                    &id,
                    &name,
                    kind,
                    &target,
                    arguments.unwrap_or_default(),
                    &redactor,
                )
                .map(saved_view)
                .map_err(saved_error)
        })
        .await
}

/// Run a saved call and note how it ended.
#[tauri::command]
pub async fn saved_calls_run(
    shell: State<'_, Shell>,
    runs: State<'_, Runs>,
    id: String,
    saved_call_id: String,
    run_id: String,
) -> Answer<RunResult> {
    let id = server_id(&id)?;
    let saved = shell
        .with_host(async |host| {
            host.saved_calls()
                .get(&id, &saved_call_id)
                .map_err(saved_error)
        })
        .await?;
    let (proxy, redactor) = prepared(&shell, &id).await?;
    let (_running, stop) = runs.begin(&run_id)?;
    let started = Instant::now();
    let result = match saved.kind {
        saved_calls::SavedKind::ToolCall => {
            tool(&proxy, &id, &saved.target, saved.arguments, stop, &redactor).await
        }
        saved_calls::SavedKind::ResourceRead => {
            let manual = proxy.manual_read(&id, &saved.target, stop).await;
            settle(manual, started, &redactor, |_| false)
        }
        saved_calls::SavedKind::PromptGet => {
            let manual = proxy
                .manual_prompt(&id, &saved.target, saved.arguments, stop)
                .await;
            settle(manual, started, &redactor, |_| false)
        }
    }?;
    shell
        .with_host(async |host| {
            host.saved_calls()
                .ran(&id, &saved_call_id, last_outcome(result.outcome))
                .map_err(saved_error)
        })
        .await?;
    Ok(result)
}

#[tauri::command]
pub async fn saved_calls_remove(
    shell: State<'_, Shell>,
    id: String,
    saved_call_id: String,
) -> Answer<()> {
    let id = server_id(&id)?;
    shell
        .with_host(async |host| {
            host.saved_calls()
                .remove(&id, &saved_call_id)
                .map_err(saved_error)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_run_is_cancelled_only_by_a_cancel() {
        let runs = Runs::default();
        {
            let (_running, stop) = runs.begin("a").unwrap();
            assert!(runs.begin("a").is_err(), "one run per id");
            assert!(runs.lock().remove("a").unwrap().send(()).is_ok());
            tokio::time::timeout(std::time::Duration::from_secs(1), stop)
                .await
                .expect("the cancel arrives");
        }
        let stop = {
            let (_running, stop) = runs.begin("b").unwrap();
            stop
        };
        assert!(runs.lock().is_empty(), "the run's end forgets it");
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), stop)
                .await
                .is_err(),
            "the end of a run is no cancel"
        );
    }
}
