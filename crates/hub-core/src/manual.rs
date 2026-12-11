//! Calls made by hand from the app (ADR-0015, ADR-0043): addressed by server
//! id and the server's own name for a tool or prompt, or its own URI for a
//! resource, then sent along the path a client's call takes, under the
//! exposed name and recorded with `origin: manual`. Tool arguments are
//! checked against the tool's `inputSchema` first; a call that does not fit
//! is not sent.

use std::future::Future;
use std::time::Instant;

use rmcp::model::{
    CallToolResult, ClientRequest, GetPromptResult, JsonObject, PingRequest, ReadResourceResult,
};
use serde_json::Value;

use crate::calls::{CallKind, NewCall, Origin};
use crate::ids::ServerId;
use crate::naming::exposed_uri;
use crate::proxy::{Failure, HubProxy, Route, Routed};
use crate::schema_check::{SchemaIssue, check};

/// Why a manual call was not sent.
#[derive(Debug)]
pub enum NotSent {
    /// No server with that id.
    NoServer,
    /// The server takes no calls now; the text says why.
    NotServing(String),
    /// The server offers no tool or prompt by that name.
    NoTarget,
    /// The arguments do not fit the tool's `inputSchema`.
    Invalid(Vec<SchemaIssue>),
}

/// How a manual call ended.
pub type Manual<T> = Result<Result<T, Failure>, NotSent>;

/// What a manual ping found.
#[derive(Debug, Clone, Copy)]
pub struct Pong {
    pub round_trip_ms: u64,
}

impl HubProxy {
    fn alias_of(&self, server: &ServerId) -> Result<String, NotSent> {
        self.registry()
            .get(server)
            .map(|view| view.config.alias)
            .ok_or(NotSent::NoServer)
    }

    fn target(&self, server: &ServerId) -> Result<Box<crate::proxy::Target>, NotSent> {
        match self.route(&self.alias_of(server)?) {
            Route::Serving(target) => Ok(target),
            Route::NotServing(why) => Err(NotSent::NotServing(why)),
            Route::Unknown => Err(NotSent::NoServer),
        }
    }

    /// Call `tool`, the server's own name for it, with `arguments`.
    pub async fn manual_tool(
        &self,
        server: &ServerId,
        tool: &str,
        arguments: JsonObject,
        stop: impl Future<Output = ()>,
    ) -> Manual<CallToolResult> {
        let target = self.target(server)?;
        let (exposed, schema) = target
            .session
            .tools()
            .iter()
            .find(|t| target.session.original_tool(&t.name) == Some(tool))
            .map(|t| (t.name.to_string(), Value::Object((*t.input_schema).clone())))
            .ok_or(NotSent::NoTarget)?;
        let issues = check(&schema, &Value::Object(arguments.clone()));
        if !issues.is_empty() {
            return Err(NotSent::Invalid(issues));
        }
        settle(
            self.route_tool(Origin::Manual, &exposed, Some(arguments), stop)
                .await,
        )
    }

    /// Read `uri`, the server's own URI for the resource.
    pub async fn manual_read(
        &self,
        server: &ServerId,
        uri: &str,
        stop: impl Future<Output = ()>,
    ) -> Manual<ReadResourceResult> {
        let alias = self.alias_of(server)?;
        settle(
            self.route_read(Origin::Manual, &exposed_uri(&alias, uri), stop)
                .await,
        )
    }

    /// Get `prompt`, the server's own name for it, with `arguments`.
    pub async fn manual_prompt(
        &self,
        server: &ServerId,
        prompt: &str,
        arguments: JsonObject,
        stop: impl Future<Output = ()>,
    ) -> Manual<GetPromptResult> {
        let target = self.target(server)?;
        let exposed = target
            .session
            .prompts()
            .iter()
            .find(|p| target.session.original_prompt(&p.name) == Some(prompt))
            .map(|p| p.name.clone())
            .ok_or(NotSent::NoTarget)?;
        settle(
            self.route_prompt(Origin::Manual, &exposed, Some(arguments), stop)
                .await,
        )
    }

    /// Ping the server once, bounded by its call timeout.
    pub async fn manual_ping(
        &self,
        server: &ServerId,
        stop: impl Future<Output = ()>,
    ) -> Manual<Pong> {
        let target = self.target(server)?;
        let call = self.registry().calls().begin(
            &target.id,
            &target.view.config.alias,
            NewCall {
                origin: Origin::Manual,
                kind: CallKind::Ping,
                method: "ping",
                target: None,
                original_target: None,
            },
            None::<&()>,
        );
        let started = Instant::now();
        let peer = target.session.peer().clone();
        let request = ClientRequest::PingRequest(PingRequest::default());
        let answered = self
            .forward(&target, stop, peer.send_request(request))
            .await;
        crate::proxy::record(call, &answered, |_| false);
        Ok(answered.map(|_| Pong {
            round_trip_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        }))
    }
}

fn settle<T>(routed: Routed<T>) -> Manual<T> {
    match routed {
        Routed::Answered(answer) => Ok(Ok(answer)),
        Routed::Failed(failure) => Ok(Err(failure)),
        Routed::NotServing(why) => Err(NotSent::NotServing(why)),
        Routed::Unknown => Err(NotSent::NoTarget),
    }
}
