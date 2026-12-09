//! Resources and prompts through the hub (ADR-0007, ADR-0033): listed under
//! `mcphub://` URIs and `{alias}_` names, routed back, every URI a server hands
//! out pointed at the hub, failures named, and `list_changed` for both kinds.

mod common;

use std::time::Duration;

use common::*;
use hub_core::config::ServerConfig;
use rmcp::model::{
    ContentBlock, ErrorCode, GetPromptRequestParams, ProtocolVersion, ReadResourceRequestParams,
    ResourceContents, ServerNotification, SubscriptionFilter,
};
use rmcp::serde_json::json;
use rmcp::service::RunningService;
use rmcp::{ClientHandler, RoleClient, ServiceError};

const CALL: Duration = Duration::from_secs(10);

fn uri_of(contents: &ResourceContents) -> &str {
    match contents {
        ResourceContents::TextResourceContents { uri, .. }
        | ResourceContents::BlobResourceContents { uri, .. } => uri,
        _ => unreachable!("the mock sends text and blobs only"),
    }
}

fn text_contents(contents: &ResourceContents) -> &str {
    match contents {
        ResourceContents::TextResourceContents { text, .. } => text,
        _ => panic!("expected text contents, got {contents:?}"),
    }
}

async fn read<H: ClientHandler>(
    client: &RunningService<RoleClient, H>,
    uri: &str,
) -> Result<rmcp::model::ReadResourceResult, ServiceError> {
    client
        .peer()
        .read_resource(ReadResourceRequestParams::new(uri))
        .await
}

fn error_of<T: std::fmt::Debug>(outcome: Result<T, ServiceError>) -> rmcp::ErrorData {
    match outcome {
        Err(ServiceError::McpError(e)) => e,
        other => panic!("expected a JSON-RPC error, got {other:?}"),
    }
}

fn configs(hub: &TestHub) -> Vec<ServerConfig> {
    hub.registry
        .snapshot()
        .into_iter()
        .map(|v| v.config)
        .collect()
}

#[tokio::test]
async fn resources_and_templates_are_listed_under_the_hub_scheme() {
    let hub = TestHub::single(CALL).await;
    let client = hub.client().await;

    let resources = client.peer().list_all_resources().await.unwrap();
    let uris: Vec<&str> = resources.iter().map(|r| r.uri.as_str()).collect();
    assert_eq!(
        uris,
        ["mcphub://mock/mock://greeting"],
        "the URI with a line break in it is not republished"
    );
    assert_eq!(resources[0].name, "greeting", "names are not prefixed");

    let templates = client.peer().list_all_resource_templates().await.unwrap();
    let templates: Vec<&str> = templates.iter().map(|t| t.uri_template.as_str()).collect();
    assert_eq!(templates, ["mcphub://mock/mock://echo/{text}"]);

    hub.stop().await;
}

#[tokio::test]
async fn a_read_is_routed_by_the_alias_in_its_uri() {
    let hub = TestHub::single(CALL).await;
    let client = hub.client().await;

    let listed = read(&client, "mcphub://mock/mock://greeting")
        .await
        .unwrap();
    assert_eq!(listed.contents.len(), 1);
    assert_eq!(uri_of(&listed.contents[0]), "mcphub://mock/mock://greeting");
    assert_eq!(text_contents(&listed.contents[0]), "hello from the mock");

    // A template expands to a URI no listing contains.
    let expanded = read(&client, "mcphub://mock/mock://echo/grüezi")
        .await
        .unwrap();
    assert_eq!(
        uri_of(&expanded.contents[0]),
        "mcphub://mock/mock://echo/grüezi"
    );
    assert_eq!(text_contents(&expanded.contents[0]), "grüezi");

    hub.stop().await;
}

#[tokio::test]
async fn a_read_that_cannot_be_routed_is_resource_not_found() {
    let hub = TestHub::single(CALL).await;
    let client = hub.client().await;

    for uri in [
        "mock://greeting",
        "mcphub://nope/mock://greeting",
        "mcphub://mock",
    ] {
        let error = error_of(read(&client, uri).await);
        assert_eq!(
            error.code,
            ErrorCode::RESOURCE_NOT_FOUND,
            "{uri}: {error:?}"
        );
    }

    hub.stop().await;
}

#[tokio::test]
async fn a_downstream_read_error_keeps_its_code_and_names_the_server() {
    let hub = TestHub::single(CALL).await;
    let client = hub.client().await;

    let error = error_of(read(&client, "mcphub://mock/mock://missing").await);
    assert_eq!(error.code, ErrorCode::RESOURCE_NOT_FOUND);
    assert!(error.message.starts_with("[mock] "), "{}", error.message);
    assert!(
        error.message.contains("mock has no resource"),
        "{}",
        error.message
    );

    hub.stop().await;
}

#[tokio::test]
async fn a_read_from_a_server_that_is_not_serving_says_why() {
    let mut off = mock("off");
    off.enabled = false;
    let hub = TestHub::start(vec![mock("one"), off], CALL).await;
    let client = hub.client().await;

    let error = error_of(read(&client, "mcphub://off/mock://greeting").await);
    assert!(error.message.starts_with("[off] "), "{}", error.message);
    assert!(error.message.contains("disabled"), "{}", error.message);

    hub.stop().await;
}

#[tokio::test]
async fn prompts_are_namespaced_and_their_resources_point_at_the_hub() {
    let hub = TestHub::single(CALL).await;
    let client = hub.client().await;

    let prompts = client.peer().list_all_prompts().await.unwrap();
    let names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["mock_greet"], "`bad prompt` is not republished");

    let result = client
        .peer()
        .get_prompt(
            GetPromptRequestParams::new("mock_greet").with_arguments(args(json!({
                "name": "Ada"
            }))),
        )
        .await
        .unwrap();
    assert_eq!(result.messages.len(), 3);
    match &result.messages[0].content {
        ContentBlock::Text(text) => assert_eq!(text.text, "Greet Ada."),
        other => panic!("expected text, got {other:?}"),
    }
    match &result.messages[1].content {
        ContentBlock::ResourceLink(link) => {
            assert_eq!(link.uri, "mcphub://mock/mock://greeting");
        }
        other => panic!("expected a resource link, got {other:?}"),
    }
    match &result.messages[2].content {
        ContentBlock::Resource(embedded) => {
            assert_eq!(uri_of(&embedded.resource), "mcphub://mock/mock://greeting");
        }
        other => panic!("expected an embedded resource, got {other:?}"),
    }

    let unknown = error_of(
        client
            .peer()
            .get_prompt(GetPromptRequestParams::new("mock_nope"))
            .await,
    );
    assert_eq!(unknown.code, ErrorCode::INVALID_PARAMS);

    hub.stop().await;
}

#[tokio::test]
async fn links_in_tool_results_point_at_the_hub_and_can_be_followed() {
    let hub = TestHub::single(CALL).await;
    let client = hub.client().await;

    let result = call(&client, "mock_link", json!({})).await.unwrap();
    assert!(!is_error(&result));
    let link = match &result.content[0] {
        ContentBlock::ResourceLink(link) => link.uri.clone(),
        other => panic!("expected a resource link, got {other:?}"),
    };
    assert_eq!(link, "mcphub://mock/mock://greeting");
    match &result.content[1] {
        ContentBlock::Resource(embedded) => {
            assert_eq!(uri_of(&embedded.resource), link);
        }
        other => panic!("expected an embedded resource, got {other:?}"),
    }

    let followed = read(&client, &link).await.unwrap();
    assert_eq!(text_contents(&followed.contents[0]), "hello from the mock");

    hub.stop().await;
}

#[tokio::test]
async fn new_resources_and_prompts_reach_a_connected_client() {
    let hub = TestHub::start(vec![mock("one")], CALL).await;
    let (client, heard) = hub.listening_client(None).await;

    call(&client, "one_grow", json!({ "times": 50 }))
        .await
        .unwrap();
    heard.resources.wait_for(1).await;
    heard.prompts.wait_for(1).await;

    let resources = client.peer().list_all_resources().await.unwrap();
    assert!(
        resources
            .iter()
            .any(|r| r.uri == "mcphub://one/mock://extra"),
        "{resources:?}"
    );
    let extra = read(&client, "mcphub://one/mock://extra").await.unwrap();
    assert_eq!(text_contents(&extra.contents[0]), "extra");

    let prompts = client.peer().list_all_prompts().await.unwrap();
    assert!(prompts.iter().any(|p| p.name == "one_extra"), "{prompts:?}");

    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(heard.resources.count(), 1, "a flood reaches clients once");
    assert_eq!(heard.prompts.count(), 1, "a flood reaches clients once");

    hub.stop().await;
}

#[tokio::test]
async fn a_server_going_away_takes_its_resources_and_prompts_with_it() {
    let hub = TestHub::start(vec![mock("one"), mock("two")], CALL).await;
    let (client, heard) = hub.listening_client(None).await;

    let mut servers = configs(&hub);
    for server in &mut servers {
        if server.alias == "two" {
            server.enabled = false;
        }
    }
    hub.supervisor.apply(servers).await;
    heard.resources.wait_for(1).await;
    heard.prompts.wait_for(1).await;

    let resources = client.peer().list_all_resources().await.unwrap();
    let uris: Vec<&str> = resources.iter().map(|r| r.uri.as_str()).collect();
    assert_eq!(uris, ["mcphub://one/mock://greeting"]);
    let prompts = client.peer().list_all_prompts().await.unwrap();
    let names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["one_greet"]);

    hub.stop().await;
}

#[tokio::test]
async fn clients_on_the_newest_protocol_get_the_kinds_they_listen_for() {
    let hub = TestHub::start(vec![mock("one"), mock("two")], CALL).await;
    let (client, _) = hub
        .listening_client(Some(ProtocolVersion::V_2026_07_28))
        .await;
    let mut subscription = client
        .peer()
        .listen(
            SubscriptionFilter::builder()
                .resources_list_changed()
                .prompts_list_changed()
                .build(),
        )
        .await
        .expect("the hub accepts the subscription");
    let acknowledged = subscription.acknowledged();
    assert_eq!(acknowledged.resources_list_changed, Some(true));
    assert_eq!(acknowledged.prompts_list_changed, Some(true));
    assert_ne!(acknowledged.tools_list_changed, Some(true), "not asked for");

    let mut servers = configs(&hub);
    for server in &mut servers {
        if server.alias == "two" {
            server.enabled = false;
        }
    }
    hub.supervisor.apply(servers).await;

    let mut got = Vec::new();
    while got.len() < 2 {
        let notification = tokio::time::timeout(PROMPT, subscription.next())
            .await
            .expect("a notification arrives")
            .expect("the subscription stays open")
            .expect("the subscription is not over");
        got.push(notification);
    }
    assert!(
        got.iter()
            .any(|n| matches!(n, ServerNotification::ResourceListChangedNotification(_))),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|n| matches!(n, ServerNotification::PromptListChangedNotification(_))),
        "{got:?}"
    );
    assert!(
        !got.iter()
            .any(|n| matches!(n, ServerNotification::ToolListChangedNotification(_))),
        "tools were not asked for: {got:?}"
    );

    hub.stop().await;
}
