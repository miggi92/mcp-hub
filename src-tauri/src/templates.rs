//! Local templates for the WebView (CATALOG.md §6, ADR-0050): the list,
//! importing from a file or pasted text, exporting to a file, deleting, and
//! saving a configured server as a template.

use hub_core::catalog::save_as::{Choice, Forced, Place, SaveAs};
use hub_core::catalog::{LOCAL, version_of};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::catalog::{kind, origins, view};
use crate::commands::Answer;
use crate::dto::{
    CandidateView, CommandError, ErrorCode, ForcedView, PlaceView, SaveAsRequest, SkippedView,
    TemplateList, TemplateProposalView,
};
use crate::edit::edit_error;
use crate::shell::Shell;
use hub_core::server_admin::EditError;

/// The most an imported file may weigh; the hub refuses more anyway.
const IMPORT_LIMIT: u64 = 256 * 1024;

/// A template's problems, one per line, each with its place.
fn template_error(e: EditError) -> CommandError {
    match e {
        EditError::Invalid(issues) => {
            CommandError::new(ErrorCode::Invalid, "the template cannot be kept like this")
                .with_detail(
                    issues
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
        }
        other => edit_error(other),
    }
}

/// Every local template, and the files that could not be read.
#[tauri::command]
pub async fn templates_list(shell: State<'_, Shell>) -> Answer<TemplateList> {
    let origins = origins(&shell).await;
    shell
        .with_host(async |host| {
            let (entries, skipped) = host.local_templates().map_err(edit_error)?;
            Ok(TemplateList {
                entries: entries.iter().map(|e| view(e, &origins)).collect(),
                skipped: skipped
                    .into_iter()
                    .map(|s| SkippedView {
                        id: s.id,
                        reason: s.reason,
                    })
                    .collect(),
            })
        })
        .await
}

/// Import a template pasted as JSON: its id.
#[tauri::command]
pub async fn templates_import(shell: State<'_, Shell>, text: String) -> Answer<String> {
    shell
        .with_host(async |host| {
            host.import_template(&text)
                .map(|t| t.id)
                .map_err(template_error)
        })
        .await
}

fn file_error(message: &str, detail: String) -> CommandError {
    CommandError::new(ErrorCode::File, message).with_detail(detail)
}

/// Import a template from a file the person picks: its id, `null` when the
/// dialog was cancelled.
#[tauri::command]
pub async fn templates_import_file(
    app: AppHandle,
    shell: State<'_, Shell>,
) -> Answer<Option<String>> {
    let (chosen, picked) = oneshot::channel();
    app.dialog()
        .file()
        .set_title("Import a template")
        .add_filter("JSON", &["json"])
        .pick_file(move |path| {
            let _ = chosen.send(path);
        });
    let Some(path) = picked.await.ok().flatten() else {
        return Ok(None);
    };
    let path = path
        .into_path()
        .map_err(|e| file_error("the template was not read", e.to_string()))?;
    let size = tokio::fs::metadata(&path)
        .await
        .map_err(|e| {
            file_error(
                "the template was not read",
                format!("{}: {e}", path.display()),
            )
        })?
        .len();
    if size > IMPORT_LIMIT {
        return Err(file_error(
            "the template was not read",
            format!(
                "{} is larger than {} KiB",
                path.display(),
                IMPORT_LIMIT / 1024
            ),
        ));
    }
    let text = tokio::fs::read_to_string(&path).await.map_err(|e| {
        file_error(
            "the template was not read",
            format!("{}: {e}", path.display()),
        )
    })?;
    shell
        .with_host(async |host| {
            host.import_template(&text)
                .map(|t| Some(t.id))
                .map_err(template_error)
        })
        .await
}

/// Write a local template to a file the person picks: ready for a pull
/// request against the catalog. It holds no secret value. The path, `null`
/// when the dialog was cancelled.
#[tauri::command]
pub async fn templates_export(
    app: AppHandle,
    shell: State<'_, Shell>,
    id: String,
) -> Answer<Option<String>> {
    let text = shell
        .with_host(async |host| host.template_text(&id).map_err(template_error))
        .await?;
    let (chosen, picked) = oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export the template")
        .add_filter("JSON", &["json"])
        .set_file_name(format!("{id}.json"))
        .save_file(move |path| {
            let _ = chosen.send(path);
        });
    let Some(path) = picked.await.ok().flatten() else {
        return Ok(None);
    };
    let path = path
        .into_path()
        .map_err(|e| file_error("the template was not exported", e.to_string()))?;
    tokio::fs::write(&path, text).await.map_err(|e| {
        file_error(
            "the template was not exported",
            format!("{}: {e}", path.display()),
        )
    })?;
    tracing::info!(template = %id, path = %path.display(), "a local template was exported");
    Ok(Some(path.display().to_string()))
}

/// Delete a local template. Servers built from it stay.
#[tauri::command]
pub async fn templates_delete(shell: State<'_, Shell>, id: String) -> Answer<()> {
    shell
        .with_host(async |host| host.delete_template(&id).map_err(template_error))
        .await
}

fn place_view(place: &Place) -> PlaceView {
    match place {
        Place::Arg(i) => PlaceView::Arg {
            index: u32::try_from(*i).unwrap_or(u32::MAX),
        },
        Place::Cwd => PlaceView::Cwd,
        Place::Url => PlaceView::Url,
        Place::Value(name) => PlaceView::Value { name: name.clone() },
    }
}

fn place(view: PlaceView) -> Place {
    match view {
        PlaceView::Arg { index } => Place::Arg(index as usize),
        PlaceView::Cwd => Place::Cwd,
        PlaceView::Url => Place::Url,
        PlaceView::Value { name } => Place::Value(name),
    }
}

/// The next minor version after `version`: `1.2.3` → `1.3.0`.
fn next_minor(version: &str) -> String {
    version_of(version).map_or_else(
        || "1.0.0".to_owned(),
        |(major, minor, _)| format!("{major}.{}.0", minor + 1),
    )
}

/// What saving the server as a template starts from. A local template of
/// the proposed id already there: the next version of it.
#[tauri::command]
pub async fn templates_proposal(
    shell: State<'_, Shell>,
    server_id: String,
) -> Answer<TemplateProposalView> {
    let id = crate::commands::server_id(&server_id)?;
    shell
        .with_host(async |host| {
            let proposal = host.template_proposal(&id).map_err(edit_error)?;
            let remote = host.registry().get(&id).is_some_and(|v| {
                !matches!(v.config.transport, hub_core::config::Transport::Stdio(_))
            });
            let version = host
                .catalog()
                .find(LOCAL, &proposal.id)
                .map_or_else(|| "1.0.0".to_owned(), |e| next_minor(&e.template.version));
            Ok(TemplateProposalView {
                id: proposal.id,
                version,
                name: proposal.name,
                description: proposal.description,
                candidates: proposal
                    .candidates
                    .iter()
                    .map(|c| CandidateView {
                        place: place_view(&c.place),
                        path: c.place.path(remote),
                        value: c.value.clone(),
                        forced: c.forced.map(|f| match f {
                            Forced::Secret => ForcedView::Secret,
                            Forced::Credential => ForcedView::Credential,
                            Forced::Placeholder => ForcedView::Placeholder,
                        }),
                        suggested: c.suggested,
                        key: c.key.clone(),
                        label: c.label.clone(),
                        kind: kind(c.kind),
                    })
                    .collect(),
            })
        })
        .await
}

/// Save the server as a local template: its id. The server does not change.
#[tauri::command]
pub async fn templates_save_as(
    shell: State<'_, Shell>,
    server_id: String,
    request: SaveAsRequest,
) -> Answer<String> {
    let id = crate::commands::server_id(&server_id)?;
    let choice = SaveAs {
        id: request.id,
        version: request.version,
        name: request.name,
        description: request.description,
        parameters: request
            .parameters
            .into_iter()
            .map(|c| Choice {
                place: place(c.place),
                key: c.key,
                label: c.label,
            })
            .collect(),
    };
    shell
        .with_host(async |host| {
            host.save_as_template(&id, &choice)
                .map(|t| t.id)
                .map_err(template_error)
        })
        .await
}
