#![allow(clippy::unwrap_used)]
//! Slow thinking's steps: one answer or one tool call per step, at most three more steps after
//! a tool, then a report that calls no tools.

use std::time::Duration;

use codex_features::Feature;
use core_test_support::responses::ResponsesRequest;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

const STATUS: &str = r#"{"action":"status"}"#;

fn call(response: &str, call_id: &str, name: &str, arguments: &str) -> String {
    sse(vec![
        ev_response_created(response),
        ev_function_call(call_id, name, arguments),
        ev_completed(response),
    ])
}

fn answer(response: &str, text: &str) -> String {
    sse(vec![
        ev_response_created(response),
        ev_assistant_message(&format!("msg-{response}"), text),
        ev_completed(response),
    ])
}

async fn slow_thinking(
    server: &wiremock::MockServer,
    configure: impl FnOnce(&mut codex_core::config::Config) + Send + 'static,
) -> TestCodex {
    test_codex()
        .with_config(|config| {
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
            configure(config);
        })
        .build_with_auto_env(server)
        .await
        .unwrap()
}

/// The names of the tools a request offers, whether as `tools` or Responses Lite's
/// `additional_tools` item.
fn offered(request: &ResponsesRequest) -> Vec<String> {
    let body = request.body_json();
    let mut tools = body["tools"].as_array().cloned().unwrap_or_default();
    for item in body["input"].as_array().into_iter().flatten() {
        if item["type"] == "additional_tools" {
            tools.extend(item["tools"].as_array().cloned().unwrap_or_default());
        }
    }
    let mut names = Vec::new();
    for tool in tools {
        match tool["tools"].as_array() {
            Some(nested) => names.extend(
                nested
                    .iter()
                    .filter_map(|tool| tool["name"].as_str().map(str::to_string)),
            ),
            None => names.extend(tool["name"].as_str().map(str::to_string)),
        }
    }
    names.sort();
    names
}

fn tool_choice(request: &ResponsesRequest) -> Value {
    request.body_json()["tool_choice"].clone()
}

fn developer_text(request: &ResponsesRequest) -> String {
    request.message_input_texts("developer").join("\n")
}

/// A step runs one call: a second call in the same reply gets an error result and never runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_step_runs_at_most_one_call() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("call-1", "manage_delegation", STATUS),
                ev_function_call("call-2", "manage_delegation", STATUS),
                ev_completed("resp-1"),
            ]),
            answer("resp-2", "Nothing is running."),
        ],
    )
    .await;
    let test = slow_thinking(&server, |_| {}).await;
    test.submit_turn("How is my work going?").await.unwrap();

    let requests = responses.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body_json()["parallel_tool_calls"], json!(false));
    assert_eq!(
        requests[1].function_call_output_text("call-1").as_deref(),
        Some("[]")
    );
    let refused = requests[1]
        .function_call_output_text("call-2")
        .expect("the second call gets a result");
    assert!(refused.contains("one tool call"), "{refused}");
}

/// After a tool, at most three more steps; then a report that offers and runs no tools and
/// knows the limit was reached.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn three_more_steps_after_a_tool_then_a_tool_free_report() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let responses = mount_sse_sequence(
        &server,
        vec![
            call("resp-1", "call-1", "manage_delegation", STATUS),
            call("resp-2", "call-2", "manage_delegation", STATUS),
            call("resp-3", "call-3", "manage_delegation", STATUS),
            call("resp-4", "call-4", "manage_delegation", STATUS),
            // A call in the report step is refused; the report is asked for once more.
            call("resp-5", "call-5", "manage_delegation", STATUS),
            answer("resp-6", "I checked four times; nothing is running."),
        ],
    )
    .await;
    let test = slow_thinking(&server, |_| {}).await;
    test.submit_turn("Keep checking my work.").await.unwrap();

    let requests = responses.requests();
    assert_eq!(requests.len(), 6);
    for request in &requests[..4] {
        assert_ne!(tool_choice(request), json!("none"));
    }
    for request in &requests[4..] {
        assert_eq!(tool_choice(request), json!("none"));
        let note = developer_text(request);
        assert!(note.contains("limit"), "the report knows the cap: {note}");
    }
    for call_id in ["call-1", "call-2", "call-3", "call-4"] {
        assert_eq!(
            requests[5].function_call_output_text(call_id).as_deref(),
            Some("[]")
        );
    }
    let refused = requests[5]
        .function_call_output_text("call-5")
        .expect("the report step's call gets a result");
    assert!(refused.contains("not run"), "{refused}");
}

/// Invalid arguments get one correction step with the same tool, then a report.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_arguments_get_one_correction_then_a_report() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let bad = r#"{"action":"status","when":"now"}"#;
    let responses = mount_sse_sequence(
        &server,
        vec![
            call("resp-1", "call-1", "manage_delegation", bad),
            call("resp-2", "call-2", "manage_delegation", bad),
            answer("resp-3", "I could not check on your work."),
        ],
    )
    .await;
    let test = slow_thinking(&server, |_| {}).await;
    test.submit_turn("How is my work going?").await.unwrap();

    let requests = responses.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(offered(&requests[1]), vec!["manage_delegation".to_string()]);
    assert_ne!(tool_choice(&requests[1]), json!("none"));
    assert_eq!(tool_choice(&requests[2]), json!("none"));
}

#[test_case::test_case("manage_delegation", r#"{"action":"stop"}"#; "missing conditional argument")]
#[test_case::test_case("manage_delegation", r#"{"action":"unknown"}"#; "unknown action")]
#[test_case::test_case("delegate", r#"{"instruction":""}"#; "empty instruction")]
#[test_case::test_case("delegate", r#"{"instruction":"Work","strategy":"unknown"}"#; "unknown strategy")]
#[test_case::test_case("delegate", r#"{"instruction":"Work","speed":"unknown"}"#; "unknown speed")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_argument_values_get_a_correction(tool: &str, arguments: &str) {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let responses = mount_sse_sequence(
        &server,
        vec![
            call("resp-1", "call-1", tool, arguments),
            answer("resp-2", "I need to correct that request."),
        ],
    )
    .await;
    let test = slow_thinking(&server, |_| {}).await;
    test.submit_turn("Manage my work.").await.unwrap();

    let requests = responses.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(tool_choice(&requests[1]), json!("auto"));
    assert_eq!(offered(&requests[1]), vec![tool.to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_gets_only_one_argument_correction() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let bad = r#"{"action":"status","when":"now"}"#;
    let responses = mount_sse_sequence(
        &server,
        vec![
            call("resp-1", "call-1", "manage_delegation", bad),
            call("resp-2", "call-2", "manage_delegation", STATUS),
            call("resp-3", "call-3", "manage_delegation", bad),
            answer("resp-4", "Nothing is running; the next check failed."),
        ],
    )
    .await;
    let test = slow_thinking(&server, |_| {}).await;
    test.submit_turn("Check my work again after correcting the request.")
        .await
        .unwrap();

    let requests = responses.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(offered(&requests[1]), vec!["manage_delegation".to_string()]);
    assert_eq!(tool_choice(&requests[3]), json!("none"));
}

#[test_case::test_case("{"; "malformed JSON")]
#[test_case::test_case(r#"{"search_query":5}"#; "invalid argument type")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_web_arguments_get_one_namespaced_correction(arguments: &str) {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let malformed_call = |response, call_id| {
        sse(vec![
            ev_response_created(response),
            core_test_support::responses::ev_function_call_with_namespace(
                call_id, "web", "run", arguments,
            ),
            ev_completed(response),
        ])
    };
    let responses = mount_sse_sequence(
        &server,
        vec![
            malformed_call("resp-1", "call-1"),
            malformed_call("resp-2", "call-2"),
            answer("resp-3", "The search request was invalid."),
        ],
    )
    .await;
    let mut extensions = codex_extension_api::ExtensionRegistryBuilder::new();
    codex_web_search_extension::install(
        &mut extensions,
        codex_core::test_support::auth_manager_from_auth(codex_login::CodexAuth::from_api_key(
            "test-key",
        )),
    );
    let test = test_codex()
        .with_extensions(std::sync::Arc::new(extensions.build()))
        .with_config(|config| {
            config.features.disable(Feature::FullToolSet).unwrap();
            config
                .features
                .enable(Feature::StandaloneWebSearch)
                .unwrap();
            config.model_provider.supports_standalone_web_search = true;
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Search the web.").await.unwrap();

    let requests = responses.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(tool_choice(&requests[1]), json!("auto"));
    assert_eq!(offered(&requests[1]), vec!["run".to_string()]);
    assert_eq!(tool_choice(&requests[2]), json!("none"));
}

/// Once background work is accepted the turn ends with no further step, and a later protocol
/// mistake leaves that work running and the conversation open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_work_ends_the_turn_and_survives_a_protocol_mistake() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    // The stand-in executor works until the test releases it.
    let delegate = json!({ "instruction": "Wait for signal", "strategy": "execute" }).to_string();
    let responses = mount_sse_sequence(
        &server,
        vec![
            call("resp-1", "call-1", "delegate", &delegate),
            // The next turn: two calls in one step, then a call in the report step.
            sse(vec![
                ev_response_created("resp-2"),
                ev_function_call("call-2", "manage_delegation", STATUS),
                ev_function_call("call-3", "manage_delegation", STATUS),
                ev_completed("resp-2"),
            ]),
            call("resp-3", "call-4", "manage_delegation", STATUS),
            call("resp-4", "call-5", "manage_delegation", STATUS),
            call("resp-5", "call-6", "manage_delegation", STATUS),
            call("resp-6", "call-7", "manage_delegation", STATUS),
            call("resp-7", "call-8", "manage_delegation", STATUS),
            // The second refused report call ends the turn; the next turn answers.
            answer("resp-8", "Still here."),
        ],
    )
    .await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let adapters_path = adapters.path().to_path_buf();
    let test = slow_thinking(&server, move |config| {
        config.executor_adapters_dir = Some(adapters_path);
    })
    .await;

    test.submit_turn("Start the long job.").await.unwrap();
    assert_eq!(responses.requests().len(), 1, "no step after accepted work");

    test.submit_turn("Check it twice.").await.unwrap();
    test.submit_turn("Are you there?").await.unwrap();
    let requests = responses.requests();
    assert_eq!(requests.len(), 8);
    let delegations = test.home.path().join("delegations");
    let record = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(record) = std::fs::read_dir(&delegations)
                .ok()
                .and_then(|mut entries| entries.next())
                .and_then(|entry| std::fs::read_to_string(entry.ok()?.path()).ok())
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the delegation is recorded");
    assert_eq!(record["status"], json!("running"));
    std::fs::write(test.cwd_path().join("release-codex"), "go").unwrap();
}
