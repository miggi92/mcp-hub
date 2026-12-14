//! The catalog for the WebView (ADR-0047): the entries bundled with the app,
//! a preview of what installing one writes, and installing it.

use hub_core::catalog::{Catalog, Entry, ParamType, RenderedTransport, RenderedValue};
use hub_core::config::ProbeKind;
use serde_json::{Map, Value};
use tauri::State;

use crate::commands::Answer;
use crate::dto::{
    CatalogEntryDetail, CatalogEntryView, CatalogList, CommandError, ErrorCode, FieldIssue,
    InstallPreview, ParameterKind, ParameterView, RenderedValueView, RenderedView, RuntimeView,
};
use crate::edit::{edit_error, start_policy_dto};
use crate::shell::Shell;

fn find(source_id: &str, entry_id: &str) -> Result<&'static Entry, CommandError> {
    Catalog::bundled()
        .find(source_id, entry_id)
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "there is no such catalog entry"))
}

/// Where each server came from: (source, template). Empty while the hub is
/// not running; the catalog still shows.
async fn origins(shell: &Shell) -> Vec<(String, String)> {
    shell
        .with_host(async |host| {
            Ok(host
                .registry()
                .snapshot()
                .into_iter()
                .filter_map(|view| view.config.origin.map(|o| (o.source_id, o.template_id)))
                .collect())
        })
        .await
        .unwrap_or_default()
}

fn view(entry: &Entry, origins: &[(String, String)]) -> CatalogEntryView {
    CatalogEntryView {
        source_id: entry.source_id.clone(),
        id: entry.listed.id.clone(),
        version: entry.template.version.clone(),
        name: entry.template.name.clone(),
        summary: entry.listed.summary.clone(),
        categories: entry.listed.categories.clone(),
        trusted: entry.trusted,
        installed: origins
            .iter()
            .filter(|(source, template)| {
                *source == entry.source_id && *template == entry.template.id
            })
            .count() as u32,
    }
}

fn kind(kind: ParamType) -> ParameterKind {
    match kind {
        ParamType::String => ParameterKind::String,
        ParamType::Number => ParameterKind::Number,
        ParamType::Boolean => ParameterKind::Boolean,
        ParamType::Url => ParameterKind::Url,
        ParamType::Path => ParameterKind::Path,
        ParamType::Enum => ParameterKind::Enum,
        ParamType::Alias => ParameterKind::Alias,
    }
}

/// The entries that can be installed, matching every word of `query`.
#[tauri::command]
pub async fn catalog_entries(
    shell: State<'_, Shell>,
    query: Option<String>,
) -> Answer<CatalogList> {
    let catalog = Catalog::bundled();
    let origins = origins(&shell).await;
    Ok(CatalogList {
        entries: catalog
            .search(query.as_deref().unwrap_or(""))
            .into_iter()
            .map(|e| view(e, &origins))
            .collect(),
        skipped: catalog.skipped.len() as u32,
    })
}

/// One entry with its parameters.
#[tauri::command]
pub async fn catalog_entry(
    shell: State<'_, Shell>,
    source_id: String,
    entry_id: String,
) -> Answer<CatalogEntryDetail> {
    let entry = find(&source_id, &entry_id)?;
    let origins = origins(&shell).await;
    let t = &entry.template;
    Ok(CatalogEntryDetail {
        entry: view(entry, &origins),
        description: t.description.clone(),
        homepage: t.homepage.clone(),
        license: t.license.clone(),
        maintainer: t.maintainer.clone(),
        requires: t
            .requires
            .runtimes
            .iter()
            .map(|r| RuntimeView {
                name: r.name.clone(),
                min_version: r.min_version.clone(),
            })
            .collect(),
        parameters: t
            .parameters
            .iter()
            .map(|p| ParameterView {
                key: p.key.clone(),
                label: p.label.clone(),
                kind: kind(p.kind),
                required: p.required,
                default: p.default.clone(),
                pattern: p.pattern.clone(),
                help: p.help.clone(),
                placeholder: p.placeholder.clone(),
                secret: p.secret,
                options: p.options.clone(),
            })
            .collect(),
        alias_key: t.alias_parameter().map(|p| p.key.clone()),
        multiple: t.instancing.multiple,
        hint: t.reachability.as_ref().and_then(|r| r.hint.clone()),
        lockout_after_attempts: t.auth.as_ref().and_then(|a| a.lockout_after_attempts),
    })
}

fn probe_text(probe: &hub_core::config::Probe) -> Option<String> {
    let kind = match probe.kind {
        ProbeKind::Tcp => "tcp",
        ProbeKind::Tls => "tls",
        ProbeKind::Http => "http",
        ProbeKind::None => return None,
    };
    Some(match (&probe.url, &probe.host, probe.port) {
        (Some(url), _, _) => format!("{kind} {url}"),
        (None, Some(host), Some(port)) => format!("{kind} {host}:{port}"),
        (None, Some(host), None) => format!("{kind} {host}"),
        _ => kind.to_owned(),
    })
}

/// What installing would write, or every problem with the values. Nothing
/// is written, and a secret's value is never sent back.
#[tauri::command]
pub async fn catalog_preview(
    shell: State<'_, Shell>,
    source_id: String,
    entry_id: String,
    values: Map<String, Value>,
) -> Answer<InstallPreview> {
    let entry = find(&source_id, &entry_id)?;
    shell
        .with_host(async |host| {
            let preview = host.preview_entry(entry, &values).map_err(edit_error)?;
            let rendered = preview.rendered.map(|r| {
                let (command, args, cwd, url) = match &r.transport {
                    RenderedTransport::Stdio { command, args, cwd } => {
                        (Some(command.clone()), args.clone(), cwd.clone(), None)
                    }
                    RenderedTransport::Http { url } => (None, Vec::new(), None, Some(url.clone())),
                };
                RenderedView {
                    alias: r.alias.clone(),
                    command,
                    args,
                    cwd,
                    url,
                    values: r
                        .values
                        .iter()
                        .map(|(name, value)| match value {
                            RenderedValue::Literal(text) => RenderedValueView {
                                name: name.clone(),
                                value: Some(text.clone()),
                                secret: false,
                            },
                            RenderedValue::Secret { .. } => RenderedValueView {
                                name: name.clone(),
                                value: None,
                                secret: true,
                            },
                        })
                        .collect(),
                    probe: r
                        .reachability
                        .as_ref()
                        .and_then(|reach| reach.probe.as_ref())
                        .and_then(probe_text),
                    hint: r.reachability.as_ref().and_then(|reach| reach.hint.clone()),
                    failure_patterns: r
                        .auth
                        .as_ref()
                        .map_or(0, |a| a.failure_patterns.len() as u32),
                    lockout_after_attempts: r.auth.as_ref().and_then(|a| a.lockout_after_attempts),
                    start_policy: start_policy_dto(r.start_policy),
                    call_timeout_ms: r
                        .call_timeout_ms
                        .map(|ms| u32::try_from(ms).unwrap_or(u32::MAX)),
                    source_id: entry.source_id.clone(),
                    trusted: entry.trusted,
                    template_id: entry.template.id.clone(),
                    template_version: entry.template.version.clone(),
                }
            });
            Ok(InstallPreview {
                issues: preview
                    .issues
                    .into_iter()
                    .map(|i| FieldIssue {
                        path: i.path,
                        message: i.message,
                    })
                    .collect(),
                free_alias: preview.free_alias,
                rendered,
            })
        })
        .await
}

/// Install the entry: the server's id. Its page shows the handshake.
#[tauri::command]
pub async fn catalog_instantiate(
    shell: State<'_, Shell>,
    source_id: String,
    entry_id: String,
    values: Map<String, Value>,
) -> Answer<String> {
    let entry = find(&source_id, &entry_id)?;
    shell
        .with_host(async |host| {
            host.instantiate(entry, &values)
                .await
                .map(|id| id.to_string())
                .map_err(edit_error)
        })
        .await
}
