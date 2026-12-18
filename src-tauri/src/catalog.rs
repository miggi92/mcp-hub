//! The catalog for the WebView (ADR-0047, ADR-0049): the entries of every
//! source, a preview of what installing one writes, installing it, the
//! sources themselves, and taking a newer version of a server's template.

use std::sync::Arc;

use hub_core::catalog::update::{Shown, newer_for};
use hub_core::catalog::{
    Catalog, CatalogFrom, Entry, ParamType, Rendered, RenderedTransport, RenderedValue,
    SourceStatus,
};
use hub_core::config::ProbeKind;
use hub_core::ids::ServerId;
use serde_json::{Map, Value};
use tauri::State;

use crate::commands::Answer;
use crate::dto::{
    AccountUse, CatalogEntryDetail, CatalogEntryView, CatalogFromView, CatalogList,
    CatalogSourceView, ChangeView, CommandError, EntryAccount, ErrorCode, FieldIssue,
    InstallPreview, ParameterKind, ParameterView, RenderedValueView, RenderedView, RuntimeView,
    ShownView, TemplateUpdateView, UpdatePreviewView, UpdateStart,
};
use crate::edit::{edit_error, start_policy_dto};
use crate::shell::Shell;

/// The catalog of every source while the hub runs; the bundled one while it
/// does not, so the catalog still shows.
async fn catalog(shell: &Shell) -> Arc<Catalog> {
    shell
        .with_host(async |host| Ok(host.catalog()))
        .await
        .unwrap_or_else(|_| Arc::new(Catalog::bundled().clone()))
}

fn find(catalog: &Catalog, source_id: &str, entry_id: &str) -> Result<Entry, CommandError> {
    catalog
        .find(source_id, entry_id)
        .cloned()
        .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "there is no such catalog entry"))
}

/// Where each server came from: (source, template). Empty while the hub is
/// not running; the catalog still shows.
pub(crate) async fn origins(shell: &Shell) -> Vec<(String, String)> {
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

pub(crate) fn view(entry: &Entry, origins: &[(String, String)]) -> CatalogEntryView {
    CatalogEntryView {
        source_id: entry.source_id.clone(),
        id: entry.listed.id.clone(),
        version: entry.template.version.clone(),
        name: entry.template.name.clone(),
        summary: entry.listed.summary.clone(),
        categories: entry.listed.categories.clone(),
        group: hub_core::catalog::group_of(&entry.listed.categories).to_owned(),
        trusted: entry.trusted,
        installed: origins
            .iter()
            .filter(|(source, template)| {
                *source == entry.source_id && *template == entry.template.id
            })
            .count() as u32,
    }
}

pub(crate) fn kind(kind: ParamType) -> ParameterKind {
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
    let catalog = catalog(&shell).await;
    let origins = origins(&shell).await;
    let entries: Vec<CatalogEntryView> = catalog
        .search(query.as_deref().unwrap_or(""))
        .into_iter()
        .map(|e| view(e, &origins))
        .collect();
    let groups = hub_core::catalog::GROUPS
        .iter()
        .filter(|g| entries.iter().any(|e| e.group == **g))
        .map(|g| (*g).to_owned())
        .collect();
    Ok(CatalogList {
        entries,
        groups,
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
    let entry = find(&*catalog(&shell).await, &source_id, &entry_id)?;
    let origins = origins(&shell).await;
    let t = &entry.template;
    Ok(CatalogEntryDetail {
        entry: view(&entry, &origins),
        description: t.description.clone(),
        homepage: t.homepage.clone(),
        docs_slug: t.docs_slug.clone(),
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
        account: t.account.as_ref().map(|a| EntryAccount {
            kind: a.kind.clone(),
            user: a.user.clone(),
            password: a.password.clone(),
        }),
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

fn rendered_view(r: &Rendered, entry: &Entry) -> RenderedView {
    let (command, args, cwd, url) = match &r.transport {
        RenderedTransport::Stdio { command, args, cwd } => {
            (Some(command.clone()), args.clone(), cwd.clone(), None)
        }
        RenderedTransport::Http { url, .. } => (None, Vec::new(), None, Some(url.clone())),
    };
    let bearer = match &r.transport {
        RenderedTransport::Http {
            bearer: Some(key), ..
        } => Some(
            entry
                .template
                .parameter(key)
                .map_or_else(|| key.clone(), |p| p.label.clone()),
        ),
        _ => None,
    };
    RenderedView {
        alias: r.alias.clone(),
        command,
        args,
        cwd,
        url,
        bearer,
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
}

fn issues(issues: Vec<hub_core::config::Issue>) -> Vec<FieldIssue> {
    issues
        .into_iter()
        .map(|i| FieldIssue {
            path: i.path,
            message: i.message,
        })
        .collect()
}

/// What installing would write, or every problem with the values. Nothing
/// is written, and a secret's value is never sent back.
#[tauri::command]
pub async fn catalog_preview(
    shell: State<'_, Shell>,
    source_id: String,
    entry_id: String,
    values: Map<String, Value>,
    account: Option<AccountUse>,
) -> Answer<InstallPreview> {
    let entry = find(&*catalog(&shell).await, &source_id, &entry_id)?;
    let account = account.map(crate::accounts::account_use).transpose()?;
    shell
        .with_host(async |host| {
            let preview = host
                .preview_entry(&entry, &values, account.as_ref())
                .map_err(edit_error)?;
            let rendered = preview.rendered.as_ref().map(|r| rendered_view(r, &entry));
            Ok(InstallPreview {
                issues: issues(preview.issues),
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
    account: Option<AccountUse>,
) -> Answer<String> {
    let entry = find(&*catalog(&shell).await, &source_id, &entry_id)?;
    let account = account.map(crate::accounts::account_use).transpose()?;
    shell
        .with_host(async |host| {
            host.instantiate(&entry, &values, account.as_ref())
                .await
                .map(|id| id.to_string())
                .map_err(edit_error)
        })
        .await
}

fn source_view(status: SourceStatus) -> CatalogSourceView {
    CatalogSourceView {
        id: status.id,
        url: status.url,
        official: status.official,
        trusted: status.trusted,
        enabled: status.enabled,
        from: match status.from {
            CatalogFrom::Bundled => CatalogFromView::Bundled,
            CatalogFrom::Cache => CatalogFromView::Cache,
            CatalogFrom::Nothing => CatalogFromView::Nothing,
        },
        fetched_at: status.fetched_at.map(|t| t.to_rfc3339()),
        updated_at: status.updated_at.map(|t| t.to_rfc3339()),
        entries: u32::try_from(status.entries).unwrap_or(u32::MAX),
        skipped: u32::try_from(status.skipped).unwrap_or(u32::MAX),
        problem: status.problem,
    }
}

/// Every catalog source, the official one first.
#[tauri::command]
pub async fn catalog_sources_list(shell: State<'_, Shell>) -> Answer<Vec<CatalogSourceView>> {
    shell
        .with_host(async |host| {
            Ok(host
                .catalog_sources()
                .into_iter()
                .map(source_view)
                .collect())
        })
        .await
}

/// Add a source by its index URL, untrusted, and fetch it: its id.
#[tauri::command]
pub async fn catalog_sources_add(shell: State<'_, Shell>, url: String) -> Answer<String> {
    shell
        .with_host(async |host| {
            let id = host.add_catalog_source(&url).await.map_err(edit_error)?;
            host.refresh_catalog().await;
            Ok(id)
        })
        .await
}

/// Remove a source and its cached copy. Servers installed from it stay.
#[tauri::command]
pub async fn catalog_sources_remove(shell: State<'_, Shell>, id: String) -> Answer<()> {
    shell
        .with_host(async |host| host.remove_catalog_source(&id).await.map_err(edit_error))
        .await
}

/// Fetch every source now: the sources as they stand after.
#[tauri::command]
pub async fn catalog_refresh(shell: State<'_, Shell>) -> Answer<Vec<CatalogSourceView>> {
    shell
        .with_host(async |host| {
            host.refresh_catalog().await;
            Ok(host
                .catalog_sources()
                .into_iter()
                .map(source_view)
                .collect())
        })
        .await
}

/// Every server whose template the catalog now has newer, not set aside.
#[tauri::command]
pub async fn catalog_updates(shell: State<'_, Shell>) -> Answer<Vec<TemplateUpdateView>> {
    shell
        .with_host(async |host| {
            let catalog = host.catalog();
            Ok(host
                .registry()
                .snapshot()
                .into_iter()
                .filter_map(|view| {
                    let origin = view.config.origin.as_ref()?;
                    let entry = newer_for(&catalog, origin)?;
                    Some(TemplateUpdateView {
                        server_id: view.config.id.to_string(),
                        alias: view.config.alias.clone(),
                        source_id: origin.source_id.clone(),
                        entry_id: origin.template_id.clone(),
                        from: origin.template_version.clone(),
                        to: entry.template.version.clone(),
                    })
                })
                .collect())
        })
        .await
}

/// The server's update and what its form starts from.
async fn update_of(
    shell: &Shell,
    server_id: &ServerId,
) -> Result<(Entry, UpdateStart), CommandError> {
    shell
        .with_host(async |host| {
            let view = host
                .registry()
                .get(server_id)
                .ok_or_else(|| CommandError::new(ErrorCode::NotFound, "there is no such server"))?;
            let none =
                || CommandError::new(ErrorCode::NotFound, "this server has no newer template");
            let origin = view.config.origin.as_ref().ok_or_else(none)?;
            let catalog = host.catalog();
            let entry = catalog
                .find(&origin.source_id, &origin.template_id)
                .filter(|e| {
                    hub_core::catalog::version_of(&e.template.version)
                        > hub_core::catalog::version_of(&origin.template_version)
                })
                .cloned()
                .ok_or_else(none)?;
            // The values it was installed with, as far as the new version
            // still has them; secrets were never kept there.
            let values = origin
                .parameters
                .iter()
                .filter(|(key, _)| entry.template.parameter(key).is_some_and(|p| !p.secret))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let kept = hub_core::catalog::update::kept_secrets(&entry.template, &view.config)
                .into_iter()
                .collect();
            let start = UpdateStart {
                update: TemplateUpdateView {
                    server_id: server_id.to_string(),
                    alias: view.config.alias.clone(),
                    source_id: origin.source_id.clone(),
                    entry_id: origin.template_id.clone(),
                    from: origin.template_version.clone(),
                    to: entry.template.version.clone(),
                },
                values,
                kept,
            };
            Ok((entry, start))
        })
        .await
}

/// The update of one server, to fill its form.
#[tauri::command]
pub async fn catalog_update_start(
    shell: State<'_, Shell>,
    server_id: String,
) -> Answer<UpdateStart> {
    let id = crate::commands::server_id(&server_id)?;
    update_of(&shell, &id).await.map(|(_, start)| start)
}

fn shown(shown: Option<Shown>) -> Option<ShownView> {
    shown.map(|s| match s {
        Shown::Text(text) => ShownView {
            value: Some(text),
            secret: false,
        },
        Shown::Secret => ShownView {
            value: None,
            secret: true,
        },
    })
}

/// What taking the update with `values` would write and change. Nothing is
/// written; a secret's value is never sent back.
#[tauri::command]
pub async fn catalog_update_preview(
    shell: State<'_, Shell>,
    server_id: String,
    values: Map<String, Value>,
) -> Answer<UpdatePreviewView> {
    let id = crate::commands::server_id(&server_id)?;
    let (entry, _) = update_of(&shell, &id).await?;
    shell
        .with_host(async |host| {
            let preview = host
                .preview_update(&id, &entry, &values)
                .map_err(edit_error)?;
            Ok(UpdatePreviewView {
                rendered: preview.rendered.as_ref().map(|r| rendered_view(r, &entry)),
                issues: issues(preview.issues),
                free_alias: preview.free_alias,
                changes: preview
                    .changes
                    .into_iter()
                    .map(|c| ChangeView {
                        field: c.field,
                        before: shown(c.before),
                        after: shown(c.after),
                    })
                    .collect(),
            })
        })
        .await
}

/// Take the update. The server restarts as any edit restarts it.
#[tauri::command]
pub async fn catalog_update_apply(
    shell: State<'_, Shell>,
    server_id: String,
    values: Map<String, Value>,
) -> Answer<()> {
    let id = crate::commands::server_id(&server_id)?;
    let (entry, _) = update_of(&shell, &id).await?;
    shell
        .with_host(async |host| {
            host.update_from_entry(&id, &entry, &values)
                .await
                .map_err(edit_error)
        })
        .await
}

/// Set this version aside; a later one is offered again.
#[tauri::command]
pub async fn catalog_update_ignore(
    shell: State<'_, Shell>,
    server_id: String,
    version: String,
) -> Answer<()> {
    let id = crate::commands::server_id(&server_id)?;
    shell
        .with_host(async |host| {
            host.ignore_template_update(&id, &version)
                .await
                .map_err(edit_error)
        })
        .await
}
