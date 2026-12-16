//! Changes while the hub runs (ARCHITECTURE.md §3.3, ADR-0032): a new
//! configuration applied to the running set, `config.json` followed on disk,
//! `list_changed` in both directions, and the hub's own `hub_*` tools.

mod common;

use std::path::PathBuf;
use std::time::Duration;

use common::*;
use hub_core::config::{
    ConfigFile, ConfigPaths, ConfigValue, ConfigWatcher, LiteralValue, ServerConfig, StartPolicy,
    save,
};
use hub_core::registry::{RegistryEvent, Status};
use hub_ipc::Token;
use rmcp::model::{ProtocolVersion, ServerNotification, SubscriptionFilter};
use rmcp::serde_json::{Value, json};

const CALL: Duration = Duration::from_secs(10);

fn configs(hub: &TestHub) -> Vec<ServerConfig> {
    hub.registry
        .snapshot()
        .into_iter()
        .map(|v| v.config)
        .collect()
}

fn with(
    mut servers: Vec<ServerConfig>,
    alias: &str,
    change: impl FnOnce(&mut ServerConfig),
) -> Vec<ServerConfig> {
    let server = servers
        .iter_mut()
        .find(|s| s.alias == alias)
        .expect("alias configured");
    change(server);
    servers
}

fn json_of(result: &rmcp::model::CallToolResult) -> Value {
    rmcp::serde_json::from_str(&text_of(result)).expect("hub tools answer with JSON")
}

#[tokio::test]
async fn disabling_and_enabling_a_server_reaches_the_tool_list_of_a_connected_client() {
    let hub = TestHub::start(vec![mock("one"), mock("two")], CALL).await;
    let (client, changes) = hub.counting_client(None).await;
    assert!(tool_names(&client).await.contains(&"two_echo".to_owned()));

    hub.supervisor
        .apply(with(configs(&hub), "two", |s| s.enabled = false))
        .await;
    assert_eq!(hub.status("two"), Status::Disabled);
    changes.wait_for(1).await;
    let names = tool_names(&client).await;
    assert!(!names.iter().any(|n| n.starts_with("two_")), "{names:?}");
    assert!(names.contains(&"one_echo".to_owned()), "the other stays");

    hub.supervisor
        .apply(with(configs(&hub), "two", |s| s.enabled = true))
        .await;
    hub.wait_for("two", Status::Ready).await;
    changes.wait_for(2).await;
    let names = tool_names(&client).await;
    assert!(names.contains(&"two_echo".to_owned()), "{names:?}");
    let echoed = call(&client, "two_echo", json!({ "text": "back" }))
        .await
        .unwrap();
    assert_eq!(text_of(&echoed), "back");

    hub.stop().await;
}

#[tokio::test]
async fn servers_can_be_added_and_removed() {
    let hub = TestHub::start(vec![mock("one")], CALL).await;
    let client = hub.client().await;

    let mut servers = configs(&hub);
    servers.push(mock("two"));
    hub.supervisor.apply(servers).await;
    hub.wait_for("two", Status::Ready).await;

    let servers = configs(&hub)
        .into_iter()
        .filter(|s| s.alias != "one")
        .collect();
    hub.supervisor.apply(servers).await;
    assert!(hub.registry.find_alias("one").is_none(), "removed");
    let names = tool_names(&client).await;
    assert!(names.contains(&"two_echo".to_owned()), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with("one_")), "{names:?}");

    hub.stop().await;
}

#[tokio::test]
async fn a_change_to_what_runs_restarts_the_server_and_a_new_description_does_not() {
    let hub = TestHub::start(vec![mock("one")], CALL).await;
    let mut events = hub.registry.subscribe();

    hub.supervisor
        .apply(with(configs(&hub), "one", |s| {
            s.description = Some("only words".into());
        }))
        .await;
    assert_eq!(hub.status("one"), Status::Ready);
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event, RegistryEvent::State { .. }),
            "a description is no reason to restart: {event:?}"
        );
    }

    hub.supervisor
        .apply(with(configs(&hub), "one", |s| {
            s.limits.drain_grace_ms = 1_000;
        }))
        .await;
    hub.wait_for("one", Status::Ready).await;
    let mut stopped = false;
    while let Ok(event) = events.try_recv() {
        stopped |= matches!(
            event,
            RegistryEvent::State {
                status: Status::Stopping,
                ..
            }
        );
    }
    assert!(stopped, "a changed limit restarts the server");

    hub.stop().await;
}

#[tokio::test]
async fn a_failed_server_starts_again_once_its_configuration_is_fixed() {
    let mut broken = mock_with_args("one", &["--fail-start"]);
    broken.restart.max_consecutive_failures = 1;
    let hub = TestHub::start(vec![broken], CALL).await;
    assert_eq!(hub.status("one"), Status::Failed);

    hub.supervisor
        .apply(with(configs(&hub), "one", |s| {
            if let hub_core::config::Transport::Stdio(stdio) = &mut s.transport {
                stdio.args.clear();
            }
        }))
        .await;
    hub.wait_for("one", Status::Ready).await;

    hub.stop().await;
}

#[tokio::test]
async fn a_lazy_server_added_after_a_client_connected_starts_at_once() {
    let hub = TestHub::start(vec![mock("one")], CALL).await;
    let _client = hub.client().await;

    let mut later = mock("later");
    later.start_policy = StartPolicy::Lazy;
    let mut manual = mock("manual");
    manual.start_policy = StartPolicy::Manual;
    let mut servers = configs(&hub);
    servers.extend([later, manual]);
    hub.supervisor.apply(servers).await;

    hub.wait_for("later", Status::Ready).await;
    assert_eq!(hub.status("manual"), Status::Stopped);

    hub.stop().await;
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let token = Token::generate().unwrap();
        let dir = std::env::temp_dir().join(format!("mcp-hub-it-{}", &token.expose()[..12]));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn edits_to_config_json_are_applied_while_the_hub_runs() {
    let dir = TempDir::new();
    let paths = ConfigPaths::in_dir(&dir.0);
    let mut file = ConfigFile {
        servers: vec![mock("one")],
        ..ConfigFile::default()
    };
    save(&paths, &file).unwrap();

    let watcher = ConfigWatcher::new(paths.clone(), Duration::from_millis(50));
    let hub = TestHub::start(file.servers.clone(), CALL).await;
    let follower = tokio::spawn({
        let supervisor = hub.supervisor.clone();
        let settings = file.settings.clone();
        async move { supervisor.follow_config(watcher, settings).await }
    });

    file.servers[0].enabled = false;
    save(&paths, &file).unwrap();
    wait_until(&hub.registry, "one", |s| s == Status::Disabled).await;

    // Half a file, as an editor might leave it for a moment: the running
    // configuration stays, and the hub says why.
    std::fs::write(&paths.file, b"{ \"schemaVersion\": 1, \"servers\": [").unwrap();
    let deadline = tokio::time::Instant::now() + PROMPT;
    while hub.registry.config_issue().is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the broken file went unnoticed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(hub.status("one"), Status::Disabled);

    file.servers[0].enabled = true;
    save(&paths, &file).unwrap();
    hub.wait_for("one", Status::Ready).await;
    assert!(
        hub.registry.config_issue().is_none(),
        "a good file clears the issue"
    );

    follower.abort();
    hub.stop().await;
}

#[tokio::test]
async fn a_server_that_announces_new_tools_is_listed_again() {
    let hub = TestHub::start(vec![mock("one")], CALL).await;
    let (client, changes) = hub.counting_client(None).await;
    assert!(!tool_names(&client).await.contains(&"one_extra".to_owned()));

    call(&client, "one_grow", json!({})).await.unwrap();
    changes.wait_for(1).await;
    assert!(tool_names(&client).await.contains(&"one_extra".to_owned()));
    let extra = call(&client, "one_extra", json!({})).await.unwrap();
    assert_eq!(text_of(&extra), "extra");

    hub.stop().await;
}

#[tokio::test]
async fn a_flood_of_list_changed_reaches_clients_as_a_trickle() {
    let hub = TestHub::start(vec![mock("one")], CALL).await;
    let (client, changes) = hub.counting_client(None).await;

    call(&client, "one_grow", json!({ "times": 500 }))
        .await
        .unwrap();
    changes.wait_for(1).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(hub.status("one"), Status::Ready);
    assert_eq!(
        changes.count(),
        1,
        "the tool list changed once, so clients hear of it once"
    );

    hub.stop().await;
}

#[tokio::test]
async fn clients_on_the_newest_protocol_hear_of_changes_through_their_subscription() {
    let hub = TestHub::start(vec![mock("one"), mock("two")], CALL).await;
    let (client, _) = hub
        .counting_client(Some(ProtocolVersion::V_2026_07_28))
        .await;
    let mut subscription = client
        .peer()
        .listen(SubscriptionFilter::builder().tools_list_changed().build())
        .await
        .expect("the hub accepts the subscription");
    assert_eq!(subscription.acknowledged().tools_list_changed, Some(true));

    hub.supervisor
        .apply(with(configs(&hub), "two", |s| s.enabled = false))
        .await;
    let notification = tokio::time::timeout(PROMPT, subscription.next())
        .await
        .expect("a notification arrives")
        .expect("the subscription stays open");
    assert!(
        matches!(
            notification,
            Some(ServerNotification::ToolListChangedNotification(_))
        ),
        "{notification:?}"
    );

    hub.stop().await;
}

#[tokio::test]
async fn hub_status_and_hub_list_servers_report_every_server() {
    let mut off = mock("off");
    off.enabled = false;
    let hub = TestHub::start(vec![mock("one"), off], CALL).await;
    let client = hub.client().await;

    let status = json_of(&call(&client, "hub_status", json!({})).await.unwrap());
    let servers = status["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[0]["alias"], "off");
    assert_eq!(servers[0]["status"], "disabled");
    assert_eq!(servers[1]["alias"], "one");
    assert_eq!(servers[1]["status"], "ready");
    assert_eq!(servers[1]["tools"], 13);
    assert_eq!(
        servers[1]["resources"], 1,
        "the URI with a line break is skipped"
    );
    assert_eq!(servers[1]["resourceTemplates"], 1);
    assert_eq!(servers[1]["prompts"], 1, "`bad prompt` is skipped");

    let list = json_of(&call(&client, "hub_list_servers", json!({})).await.unwrap());
    assert_eq!(
        list["servers"],
        json!([
            { "alias": "off", "enabled": false, "status": "disabled" },
            { "alias": "one", "enabled": true, "status": "ready" },
        ])
    );

    hub.stop().await;
}

#[tokio::test]
async fn hub_reconnect_restarts_a_server_and_refuses_a_disabled_one() {
    let mut off = mock("off");
    off.enabled = false;
    let hub = TestHub::start(vec![mock("one"), off], CALL).await;
    let client = hub.client().await;
    let mut events = hub.registry.subscribe();

    let result = call(&client, "hub_reconnect", json!({ "alias": "one" }))
        .await
        .unwrap();
    assert!(!is_error(&result), "{}", text_of(&result));
    assert_eq!(json_of(&result)["restarted"][0]["status"], "ready");
    let mut restarted = false;
    while let Ok(event) = events.try_recv() {
        restarted |= matches!(
            event,
            RegistryEvent::State {
                status: Status::Starting,
                ..
            }
        );
    }
    assert!(restarted);

    let refused = call(&client, "hub_reconnect", json!({ "alias": "off" }))
        .await
        .unwrap();
    assert!(is_error(&refused));
    assert!(
        text_of(&refused).contains("disabled"),
        "{}",
        text_of(&refused)
    );

    let nothing = call(&client, "hub_reconnect", json!({})).await.unwrap();
    assert_eq!(json_of(&nothing)["restarted"], json!([]));

    hub.stop().await;
}

#[tokio::test]
async fn hub_describe_server_shows_how_it_runs_but_no_environment_values() {
    let mut one = mock("one");
    if let hub_core::config::Transport::Stdio(stdio) = &mut one.transport {
        stdio.env.insert(
            "MOCK_TOKEN".into(),
            ConfigValue::Literal(LiteralValue {
                value: "hunter2-not-for-claude".into(),
                account: None,
                extra: Default::default(),
            }),
        );
        stdio.args.push("--token".into());
        stdio.args.push("tok-not-for-claude".into());
    }
    let hub = TestHub::start(vec![one], CALL).await;
    let client = hub.client().await;

    let result = call(&client, "hub_describe_server", json!({ "alias": "one" }))
        .await
        .unwrap();
    let text = text_of(&result);
    assert!(!text.contains("hunter2"), "an env value leaked: {text}");
    // The value after a credential flag is hidden too (ADR-0057).
    assert!(
        !text.contains("tok-not-for-claude"),
        "an argument leaked: {text}"
    );
    assert!(text.contains("--token"), "the flag itself is shown: {text}");
    let described = json_of(&result);
    assert_eq!(described["transport"]["command"], MOCK);
    assert!(described["transport"]["env"]["MOCK_TOKEN"].is_string());
    assert_eq!(described["reportedServer"]["name"], "mock-mcp-server");
    let capabilities = &described["capabilities"];
    assert!(
        capabilities["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "one_echo" && t["originalName"] == "echo")
    );
    assert_eq!(
        capabilities["resources"],
        json!([{
            "uri": "mcphub://one/mock://greeting",
            "originalUri": "mock://greeting",
            "name": "greeting",
        }])
    );
    assert_eq!(
        capabilities["resourceTemplates"][0]["uriTemplate"],
        "mcphub://one/mock://echo/{text}"
    );
    assert_eq!(
        capabilities["prompts"],
        json!([{ "name": "one_greet", "originalName": "greet" }])
    );
    let stderr = described["stderrTail"]["lines"].as_array().unwrap();
    assert!(
        stderr
            .iter()
            .any(|l| l == "mock-mcp-server: ready on stdio"),
        "{stderr:?}"
    );

    let unknown = call(&client, "hub_describe_server", json!({ "alias": "nope" }))
        .await
        .unwrap();
    assert!(is_error(&unknown));

    hub.stop().await;
}
