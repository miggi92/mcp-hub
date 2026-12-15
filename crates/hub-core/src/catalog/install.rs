//! A rendered template as a server (ADR-0047): the add form's draft for what
//! the form covers, and the rest set on the server before it is checked.

use super::{Entry, Rendered, RenderedTransport, RenderedValue};
use crate::config::{Issue, Origin, ServerConfig};
use crate::secrets::Secret;
use crate::server_admin::{Draft, DraftTransport, DraftValue, NewValue};

/// The draft the add form would send, each secret by value.
pub(crate) fn draft(rendered: &Rendered) -> Draft {
    let values = rendered
        .values
        .iter()
        .map(|(name, value)| DraftValue {
            name: name.clone(),
            value: match value {
                RenderedValue::Literal(text) => NewValue::Literal(text.clone()),
                // A kept secret has no value here: the stored one stays.
                RenderedValue::Secret { parameter } => match rendered.secrets.get(parameter) {
                    Some(secret) => NewValue::Secret(Secret::new(secret.expose().to_owned())),
                    None => NewValue::Keep,
                },
            },
        })
        .collect();
    Draft {
        alias: rendered.alias.clone(),
        display_name: None,
        description: None,
        enabled: true,
        start_policy: rendered.start_policy,
        transport: match &rendered.transport {
            RenderedTransport::Stdio { command, args, cwd } => DraftTransport::Stdio {
                command: command.clone(),
                args: args.clone(),
                cwd: cwd.as_ref().map(Into::into),
            },
            RenderedTransport::Http { url } => DraftTransport::Http {
                url: url.clone(),
                auth: None,
            },
        },
        values,
        hint: None,
    }
}

/// What the form does not cover: the probe and hint, the login policy, the
/// timeouts, and where the server came from.
pub(crate) fn finish(server: &mut ServerConfig, rendered: &Rendered, entry: &Entry) {
    server.reachability = rendered.reachability.clone();
    server.auth = rendered.auth.clone();
    if let Some(ms) = rendered.call_timeout_ms {
        server.limits.call_timeout_ms = Some(ms);
    }
    if let Some(ms) = rendered.start_timeout_ms {
        server.limits.start_timeout_ms = ms;
    }
    server.origin = Some(Origin {
        template_id: entry.template.id.clone(),
        template_version: entry.template.version.clone(),
        source_id: entry.source_id.clone(),
        parameters: rendered.parameters.clone(),
        ignored_version: None,
        extra: Default::default(),
    });
}

/// The alias problem, if `alias` is taken: under the alias parameter, with
/// the next free one.
pub(crate) fn alias_taken(entry: &Entry, alias: &str, next: &str) -> Issue {
    Issue {
        path: entry
            .template
            .alias_parameter()
            .map_or_else(|| "alias".to_owned(), |p| p.key.clone()),
        message: format!("{alias} is taken; {next} is free"),
    }
}
