//! The `briefing` agent: a scheduled run searches the web and reports its briefing, which reaches
//! the user as any finished work does.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use codex_core::ScheduledRun;
use codex_core::ScheduledTask;
use codex_core::config::Config;
use codex_executor::Authority;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_inbox::Delivery;
use codex_inbox::ItemKind;
use codex_login::CodexAuth;
use codex_model_provider_info::ModelProviderInfo;
use codex_protocol::config_types::WebSearchMode;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

const BRIEFING: &str = "Good weather in Boston today: sunny, with a high of 18 degrees. In the \
     news, the city council approved the new harbor park.";
const DUE_AT: &str = "2026-10-22 07:00 EDT";

/// Requests from the briefing's task: only it offers its result tool.
struct FromBriefing;

impl wiremock::Match for FromBriefing {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("briefing_result")
    }
}

fn web_search(id: &str, query: &str) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call_with_namespace(
            &format!("call-{id}"),
            "web",
            "run",
            &json!({ "search_query": [{ "q": query }] }).to_string(),
        ),
        ev_completed(id),
    ])
}

fn briefing_result(id: &str, message: &str) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call(
            &format!("call-{id}"),
            "briefing_result",
            &json!({ "state": "completed", "message": message }).to_string(),
        ),
        ev_completed(id),
    ])
}

/// A conversation whose reasoning provider searches through the stand-in search server
/// `search`, unless `search_off`.
async fn conversation(brain: &MockServer, search: &MockServer, search_off: bool) -> TestCodex {
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    codex_web_search_extension::install(
        &mut extensions,
        codex_core::test_support::auth_manager_from_auth(CodexAuth::from_api_key("search-key")),
    );
    let search_url = format!("{}/v1", search.uri());
    test_codex()
        .with_extensions(Arc::new(extensions.build()))
        .with_model_info_override("gpt-5.6-terra", |model| {
            model.use_responses_lite = false;
            model.tool_mode = Some(codex_protocol::openai_models::ToolMode::Direct);
        })
        .with_config(move |config| {
            config.service_providers.web_search = Some("search".to_string());
            config.model_providers.insert(
                "search".to_string(),
                ModelProviderInfo {
                    name: "Search".to_string(),
                    base_url: Some(search_url),
                    supports_standalone_web_search: true,
                    requires_openai_auth: true,
                    ..Default::default()
                },
            );
            if search_off {
                config
                    .web_search_mode
                    .set(WebSearchMode::Disabled)
                    .expect("web search can be turned off");
            }
        })
        .build_with_auto_env(brain)
        .await
        .unwrap()
}

/// Starts a run of a scheduled briefing for Boston and the day's news, as JT's schedules do.
async fn run_briefing(test: &TestCodex) -> String {
    let task = ScheduledTask {
        instruction: "A briefing with the weather in Boston and the day's main news.".to_string(),
        executor: "briefing".to_string(),
        app: None,
        browser: None,
        cwd: test.cwd_path().to_path_buf(),
        attachments: Vec::new(),
        conversation_id: test.session_configured.thread_id.to_string(),
        authority: Authority::AskUser,
        goal: None,
    };
    let run = ScheduledRun {
        schedule_id: "sched-briefing".to_string(),
        name: "every morning at 7".to_string(),
        due_at: DUE_AT.to_string(),
        late: false,
    };
    codex_core::start_work(&test.thread_manager, &test.config, task.work(&run).unwrap())
        .await
        .unwrap()
        .id
}

/// The briefing's record once it has ended.
async fn ended(test: &TestCodex, id: &str) -> Value {
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let record = serde_json::to_value(manager.get(id).unwrap()).unwrap();
            if record["status"] == "idle" || record["status"] == "failed" {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the briefing ends")
}

async fn briefing_requests(brain: &MockServer) -> Vec<Value> {
    brain
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| wiremock::Match::matches(&FromBriefing, request))
        .filter_map(|request| serde_json::from_slice(&request.body).ok())
        .collect()
}

async fn search_answers(search: &MockServer, output: &str) {
    Mock::given(method("POST"))
        .and(path("/v1/alpha/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "output": output })))
        .mount(search)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scheduled_briefing_searches_and_reports_its_text() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    search_answers(&search, "Boston today: sunny, high 18C.").await;
    mount_sse_once_match(
        &brain,
        FromBriefing,
        web_search("b1", "weather Boston today"),
    )
    .await;
    mount_sse_once_match(&brain, FromBriefing, briefing_result("b2", BRIEFING)).await;
    let test = conversation(&brain, &search, /*search_off*/ false).await;

    let id = run_briefing(&test).await;
    let record = ended(&test, &id).await;

    let requests = briefing_requests(&brain).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let today =
        codex_scheduler::local_label(i64::try_from(now).unwrap(), &codex_scheduler::user_zone())
            .unwrap()[..10]
            .to_string();
    let tools: Vec<String> = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        (
            requests.len(),
            // Told the day it runs, never the day it was due.
            requests[0]
                .to_string()
                .contains(&format!("It is now {today}")),
            requests[0].to_string().contains(DUE_AT),
            requests[1]
                .to_string()
                .contains("Boston today: sunny, high 18C."),
            tools.contains(&"briefing_result".to_string()),
            tools
                .iter()
                .any(|tool| tool == "request_confirmation" || tool == "schedule"),
            record["executor"].clone(),
            record["status"].clone(),
            record["lastMessage"].as_str().is_some_and(
                |message| message.starts_with(&format!("{BRIEFING}\n\nReceipt: completed;"))
            ),
        ),
        (
            2,
            true,
            false,
            true,
            true,
            false,
            json!("briefing"),
            json!("idle"),
            true,
        ),
        "{record}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_briefing_is_one_inbox_item_with_its_text() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    search_answers(&search, "Boston today: sunny, high 18C.").await;
    mount_sse_once_match(
        &brain,
        FromBriefing,
        web_search("b1", "weather Boston today"),
    )
    .await;
    mount_sse_once_match(&brain, FromBriefing, briefing_result("b2", BRIEFING)).await;
    let test = conversation(&brain, &search, /*search_off*/ false).await;
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    let inbox = codex_core::feed_inbox(test.codex_home_path(), &manager);

    let id = run_briefing(&test).await;
    ended(&test, &id).await;
    let items = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let items = inbox.list().unwrap();
            if items.iter().any(|item| item.delivery != Delivery::Pending) {
                return items;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the briefing reaches the inbox");

    assert_eq!(
        items
            .iter()
            .map(|item| (
                item.kind,
                item.title.clone(),
                item.delegation_id.clone(),
                item.body.contains(BRIEFING),
                item.delivery,
            ))
            .collect::<Vec<_>>(),
        vec![(
            ItemKind::Finished,
            "briefing finished".to_string(),
            Some(id),
            true,
            Delivery::Unheard,
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_briefing_without_web_search_fails_and_says_why() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    let test = conversation(&brain, &search, /*search_off*/ true).await;

    let id = run_briefing(&test).await;
    let record = ended(&test, &id).await;

    assert_eq!(
        (
            record["lastMessage"]
                .as_str()
                .is_some_and(|message| message.starts_with(
                    "The briefing could not be made: JT has no web search on its reasoning \
                 provider. Choose a search provider in JT's settings.\n\nReceipt: failed;"
                )),
            briefing_requests(&brain).await.len(),
        ),
        (true, 0),
        "{record}"
    );
}
