#![allow(clippy::unwrap_used)]
//! Each completed model call is counted in the usage store: slow thinking's replies, its
//! compaction and approval reviews as auxiliary jobs, and background agents' steps under their
//! agent, delegation and schedule, also on task threads that keep no thread row. Each tool call
//! the model makes is counted by name under the same work. A call on a subscription sign-in is
//! told from one on an API key by its credential.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::DateTime;
use chrono::Utc;
use codex_core::ScheduledRun;
use codex_core::ScheduledTask;
use codex_core::TurnInputRequest;
use codex_core::Work;
use codex_core::config::ApprovalsReviewerSettings;
use codex_core::config::Config;
use codex_core::config::Constrained;
use codex_core::sandboxing::SandboxPermissions;
use codex_executor::Authority;
use codex_executor::DelegationStatus;
use codex_executor::Strategy;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_login::CodexAuth;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::SandboxPolicy;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use codex_state::UsageCall;
use codex_state::UsageKind;
use codex_state::UsageToolCall;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_response_once_match;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::sse_response;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::local_selections;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

/// The tests' reasoning model, priced in the snapshot at $2.00 input, $12.00 output and $0.20
/// cache read per million tokens.
const MODEL: &str = "gpt-5.6-terra";
const PRICING_VERSION: &str = "openai-gpt-5.6-2026-12";

/// A Responses API completion that used `input` prompt tokens, `cached` of them read from the
/// cache, and `output` output tokens, `reasoning` of them reasoning.
fn completed(id: &str, input: i64, cached: i64, output: i64, reasoning: i64) -> Value {
    json!({
        "type": "response.completed",
        "response": {
            "id": id,
            "usage": {
                "input_tokens": input,
                "input_tokens_details": { "cached_tokens": cached },
                "output_tokens": output,
                "output_tokens_details": { "reasoning_tokens": reasoning },
                "total_tokens": input + output,
            }
        }
    })
}

/// Every model call counted so far, oldest first.
async fn counted(test: &TestCodex) -> Vec<UsageCall> {
    let store = test.codex.state_db().expect("state db enabled");
    assert!(store.usage().flush().await, "the usage writer catches up");
    store
        .usage()
        .calls_since(DateTime::<Utc>::UNIX_EPOCH)
        .await
        .unwrap()
}

/// Every tool call counted so far, oldest first.
async fn tools_counted(test: &TestCodex) -> Vec<UsageToolCall> {
    let store = test.codex.state_db().expect("state db enabled");
    assert!(store.usage().flush().await, "the usage writer catches up");
    store
        .usage()
        .tool_calls_since(DateTime::<Utc>::UNIX_EPOCH)
        .await
        .unwrap()
}

/// What a row says of the work a call served and its route.
fn attribution(
    call: &UsageCall,
) -> (
    UsageKind,
    Option<&str>,
    Option<&str>,
    Option<&str>,
    Option<&str>,
) {
    (
        call.kind,
        call.agent.as_deref(),
        call.delegation_id.as_deref(),
        call.schedule_id.as_deref(),
        call.auxiliary_task.as_deref(),
    )
}

/// A row's tokens: input (uncached), cache read, cache write, output, reasoning.
fn tokens(call: &UsageCall) -> (i64, i64, i64, i64, i64) {
    (
        call.input_tokens,
        call.cache_read_tokens,
        call.cache_write_tokens,
        call.output_tokens,
        call.reasoning_tokens,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_thinking_reply_records_its_model_tokens_and_cost() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("r1"),
            ev_assistant_message("m1", "Done."),
            completed(
                "r1", /*input*/ 1_000, /*cached*/ 200, /*output*/ 50,
                /*reasoning*/ 10,
            ),
        ]),
    )
    .await;
    let test = test_codex().build_with_auto_env(&server).await.unwrap();
    test.submit_turn("Say done.").await.unwrap();

    let calls = counted(&test).await;
    assert_eq!(calls.len(), 1, "{calls:?}");
    let call = &calls[0];
    assert_eq!(
        (
            call.thread_id,
            attribution(call),
            call.provider.as_str(),
            call.api.as_str(),
            call.model.as_str(),
            call.billing_base_url.clone(),
            call.billing_mode.as_deref(),
            tokens(call),
            (call.input_audio_tokens, call.output_audio_tokens),
        ),
        (
            test.session_configured.thread_id,
            (UsageKind::Conversation, None, None, None, None),
            "openai",
            "openai-responses",
            MODEL,
            Some(format!("{}/v1", server.uri())),
            Some("official_docs_snapshot"),
            // The 200 cached tokens are taken out of the 1,000 prompt tokens.
            (800, 200, 0, 50, 10),
            (0, 0),
        )
    );
    // 800 × $2.00/M + 200 × $0.20/M + 50 × $12.00/M = $0.00224.
    assert_eq!(
        (
            call.estimated_cost_nanos,
            call.cost_status.as_str(),
            call.cost_source.as_str(),
            call.pricing_version.as_deref(),
        ),
        (
            Some(2_240_000),
            "estimated",
            "official_docs_snapshot",
            Some(PRICING_VERSION),
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_records_the_endpoint_used_by_its_model() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let response = mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("m1", "Done."),
            completed(
                "r1", /*input*/ 100, /*cached*/ 0, /*output*/ 10,
                /*reasoning*/ 0,
            ),
        ]),
    )
    .await;
    let base_url = format!("{}/v1", server.uri());
    let model_base_url = base_url.clone();
    let test = test_codex()
        .with_model_info_override(MODEL, move |model| {
            model.base_url = Some(model_base_url);
            model.wire_api = Some("openai-responses".to_string());
        })
        .with_config(|config| {
            config.model_provider_id = "opencode-go".to_string();
            config.model_provider = built_in_model_providers(/*openai_base_url*/ None)
                .remove("opencode-go")
                .expect("provider with model-specific endpoints");
            config.model_provider.experimental_bearer_token = Some("test-key".into());
            config.model_provider.supports_websockets = false;
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Say done.").await.unwrap();
    response.single_request();

    let calls = counted(&test).await;
    assert_eq!(
        calls
            .iter()
            .map(|call| (
                call.provider.as_str(),
                call.api.as_str(),
                call.billing_base_url.as_deref(),
                call.billing_mode.as_deref(),
                call.estimated_cost_nanos,
                call.cost_status.as_str(),
            ))
            .collect::<Vec<_>>(),
        vec![(
            "opencode-go",
            "openai-responses",
            Some(base_url.as_str()),
            Some("unknown"),
            None,
            "unknown"
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_records_its_usage_as_an_auxiliary_task() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("m1", "The summary so far."),
            completed(
                "r1", /*input*/ 400, /*cached*/ 0, /*output*/ 30,
                /*reasoning*/ 0,
            ),
        ]),
    )
    .await;
    // A provider named apart from OpenAI's own compacts locally, through the summary request.
    let mut provider = built_in_model_providers(/*openai_base_url*/ None)["openai"].clone();
    provider.name = "OpenAI (test)".into();
    provider.base_url = Some(format!("{}/v1", server.uri()));
    provider.supports_websockets = false;
    let test = test_codex()
        .with_config(move |config| config.model_provider = provider)
        .build(&server)
        .await
        .unwrap();
    test.codex.submit(Op::Compact).await.unwrap();
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    let calls = counted(&test).await;
    assert_eq!(
        calls
            .iter()
            .map(|call| (
                call.thread_id,
                attribution(call),
                tokens(call),
                call.estimated_cost_nanos
            ))
            .collect::<Vec<_>>(),
        vec![(
            test.session_configured.thread_id,
            (
                UsageKind::Conversation,
                None,
                None,
                None,
                Some("compaction")
            ),
            (400, 0, 0, 30, 0),
            // 400 × $2.00/M + 30 × $12.00/M.
            Some(1_160_000),
        )]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_review_records_its_usage() {
    let server = start_mock_server().await;
    let args = json!({
        "cmd": "echo hello > reviewed.txt",
        "yield_time_ms": 10_000,
        "sandbox_permissions": SandboxPermissions::RequireEscalated,
        "justification": "write the file the user asked for",
    });
    mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("r1"),
            ev_function_call("reviewed", "exec_command", &args.to_string()),
            completed(
                "r1", /*input*/ 1_000, /*cached*/ 0, /*output*/ 40,
                /*reasoning*/ 0,
            ),
        ]),
    )
    .await;
    mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("review"),
            ev_assistant_message(
                "review",
                r#"{"decision":"deny","risk":"high","rationale":"a narrower path exists"}"#,
            ),
            completed(
                "review", /*input*/ 300, /*cached*/ 0, /*output*/ 20,
                /*reasoning*/ 0,
            ),
        ]),
    )
    .await;
    mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("m2", "I left it."),
            completed(
                "r2", /*input*/ 1_100, /*cached*/ 0, /*output*/ 10,
                /*reasoning*/ 0,
            ),
        ]),
    )
    .await;
    let test = test_codex()
        .with_config(|config| {
            config.permissions.approval_policy = Constrained::allow_any(AskForApproval::OnRequest);
            config
                .set_legacy_sandbox_policy(SandboxPolicy::new_read_only_policy())
                .expect("set sandbox policy");
            config.approvals_reviewer = ApprovalsReviewer::AutoReview;
            config.approvals_reviewer_settings = ApprovalsReviewerSettings {
                provider: Some(config.model_provider_id.clone()),
                model: config.model.clone(),
                timeout_ms: None,
            };
        })
        .build(&server)
        .await
        .unwrap();
    // The turn's own settings ask before escalating, so the reviewer decides.
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "write hello to reviewed.txt".into(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                environments: Some(local_selections(test.config.cwd.clone())),
                approval_policy: Some(AskForApproval::OnRequest),
                sandbox_policy: Some(SandboxPolicy::new_read_only_policy()),
                model: Some(test.session_configured.model.clone()),
                effort: Some(None),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    let calls = counted(&test).await;
    let thread = test.session_configured.thread_id;
    assert_eq!(
        calls
            .iter()
            .map(|call| (
                call.thread_id,
                attribution(call),
                call.model.as_str(),
                tokens(call),
                call.estimated_cost_nanos,
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                thread,
                (UsageKind::Conversation, None, None, None, None),
                MODEL,
                (1_000, 0, 0, 40, 0),
                Some(2_480_000),
            ),
            // 300 × $2.00/M + 20 × $12.00/M.
            (
                thread,
                (
                    UsageKind::Conversation,
                    None,
                    None,
                    None,
                    Some("approval_review")
                ),
                MODEL,
                (300, 0, 0, 20, 0),
                Some(840_000),
            ),
            (
                thread,
                (UsageKind::Conversation, None, None, None, None),
                MODEL,
                (1_100, 0, 0, 10, 0),
                Some(2_320_000),
            ),
        ]
    );
}

/// Requests from a briefing's task: only it offers its result tool.
struct FromBriefing;

impl wiremock::Match for FromBriefing {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("briefing_result")
    }
}

/// Requests from the conversation's own turns, not a briefing's.
struct FromConversation;

impl wiremock::Match for FromConversation {
    fn matches(&self, request: &wiremock::Request) -> bool {
        !wiremock::Match::matches(&FromBriefing, request)
    }
}

/// A briefing's requests made after (true) or before (false) the user's retry.
struct BriefingRun {
    retried: Arc<AtomicBool>,
    after_retry: bool,
}

impl wiremock::Match for BriefingRun {
    fn matches(&self, request: &wiremock::Request) -> bool {
        self.retried.load(Ordering::SeqCst) == self.after_retry
            && wiremock::Match::matches(&FromBriefing, request)
    }
}

fn web_search(id: &str, input: i64) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call_with_namespace(
            &format!("call-{id}"),
            "web",
            "run",
            &json!({ "search_query": [{ "q": "weather Boston today" }] }).to_string(),
        ),
        completed(
            id, input, /*cached*/ 0, /*output*/ 10, /*reasoning*/ 0,
        ),
    ])
}

fn briefing_result(id: &str, input: i64) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call(
            &format!("call-{id}"),
            "briefing_result",
            &json!({ "state": "completed", "message": "Sunny in Boston." }).to_string(),
        ),
        completed(
            id, input, /*cached*/ 0, /*output*/ 20, /*reasoning*/ 0,
        ),
    ])
}

/// A conversation whose reasoning provider searches through the stand-in search server
/// `search`, which a briefing needs.
async fn conversation(brain: &MockServer, search: &MockServer) -> TestCodex {
    Mock::given(method("POST"))
        .and(path("/v1/alpha/search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "output": "Boston today: sunny, high 18C." })),
        )
        .mount(search)
        .await;
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    codex_web_search_extension::install(
        &mut extensions,
        codex_core::test_support::auth_manager_from_auth(CodexAuth::from_api_key("search-key")),
    );
    let search_url = format!("{}/v1", search.uri());
    test_codex()
        .with_extensions(Arc::new(extensions.build()))
        .with_model_info_override(MODEL, |model| {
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
        })
        .build_with_auto_env(brain)
        .await
        .unwrap()
}

const INSTRUCTION: &str = "A briefing with the weather in Boston.";

/// Starts a briefing the user asked for, outside any schedule.
async fn start_briefing(test: &TestCodex) -> String {
    let work = Work {
        executor: "briefing".to_string(),
        instruction: INSTRUCTION.to_string(),
        app: None,
        browser: None,
        cwd: test.cwd_path().to_path_buf(),
        attachments: Vec::new(),
        strategy: Strategy::Execute,
        token_budget: None,
        contract: None,
        model: None,
        reasoning_effort: None,
        speed: None,
        authority: Authority::AskUser,
        conversation: test.session_configured.thread_id,
        call_id: None,
        call_arguments: json!({ "executor": "briefing", "instruction": INSTRUCTION }).to_string(),
    };
    codex_core::start_work(&test.thread_manager, &test.config, work)
        .await
        .unwrap()
        .id
}

/// Starts a run of the scheduled briefing `sched-briefing`, as JT's schedules do.
async fn run_scheduled_briefing(test: &TestCodex) -> String {
    let task = ScheduledTask {
        instruction: INSTRUCTION.to_string(),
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
        due_at: "2026-10-22 07:00 EDT".to_string(),
        late: false,
    };
    codex_core::start_work(&test.thread_manager, &test.config, task.work(&run).unwrap())
        .await
        .unwrap()
        .id
}

/// The delegation `id`'s record once `done` holds for it.
async fn record_when(test: &TestCodex, id: &str, done: impl Fn(&Value) -> bool) -> Value {
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let record = serde_json::to_value(manager.get(id).unwrap()).unwrap();
            if done(&record) {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the delegation reaches the state")
}

fn idle(record: &Value) -> bool {
    record["status"] == "idle"
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_tasks_usage_carries_its_agent_and_task() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    mount_sse_once_match(&brain, FromBriefing, briefing_result("b1", /*input*/ 500)).await;
    let test = conversation(&brain, &search).await;

    let id = start_briefing(&test).await;
    record_when(&test, &id, idle).await;

    let calls = counted(&test).await;
    assert_eq!(
        calls
            .iter()
            .map(|call| (attribution(call), call.model.as_str(), tokens(call)))
            .collect::<Vec<_>>(),
        vec![(
            (
                UsageKind::Task,
                Some("briefing"),
                Some(id.as_str()),
                None,
                None
            ),
            MODEL,
            (500, 0, 0, 20, 0),
        )]
    );
    // The task's own thread, not the conversation's.
    assert_ne!(calls[0].thread_id, test.session_configured.thread_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ephemeral_task_thread_records_usage_but_no_thread_row() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    mount_sse_once_match(&brain, FromBriefing, briefing_result("b1", /*input*/ 500)).await;
    let test = conversation(&brain, &search).await;

    let id = start_briefing(&test).await;
    record_when(&test, &id, idle).await;

    let calls = counted(&test).await;
    assert_eq!(calls.len(), 1, "{calls:?}");
    let db = test.codex.state_db().expect("state db enabled");
    assert_eq!(
        db.get_thread(calls[0].thread_id)
            .await
            .unwrap()
            .map(|thread| thread.id),
        None
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scheduled_runs_usage_carries_its_schedule() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    mount_sse_once_match(&brain, FromBriefing, briefing_result("b1", /*input*/ 500)).await;
    let test = conversation(&brain, &search).await;

    let id = run_scheduled_briefing(&test).await;
    record_when(&test, &id, idle).await;

    let calls = counted(&test).await;
    assert_eq!(
        calls.iter().map(attribution).collect::<Vec<_>>(),
        vec![(
            UsageKind::Task,
            Some("briefing"),
            Some(id.as_str()),
            Some("sched-briefing"),
            None,
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_a_conversation_deletes_its_tasks_usage_but_not_its_scheduled_runs() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    mount_sse_once_match(&brain, FromBriefing, briefing_result("b1", /*input*/ 500)).await;
    mount_sse_once_match(&brain, FromBriefing, briefing_result("b2", /*input*/ 700)).await;
    let test = conversation(&brain, &search).await;
    let conversation_id = test.session_configured.thread_id;

    let asked = start_briefing(&test).await;
    record_when(&test, &asked, idle).await;
    let scheduled = run_scheduled_briefing(&test).await;
    record_when(&test, &scheduled, idle).await;

    // Each task's rows name the conversation it served, scheduled or not.
    let calls = counted(&test).await;
    assert_eq!(
        calls
            .iter()
            .map(|call| (
                call.delegation_id.as_deref(),
                call.schedule_id.as_deref(),
                call.conversation_id,
            ))
            .collect::<Vec<_>>(),
        vec![
            (Some(asked.as_str()), None, Some(conversation_id)),
            (
                Some(scheduled.as_str()),
                Some("sched-briefing"),
                Some(conversation_id)
            ),
        ]
    );
    let tools = tools_counted(&test).await;
    assert!(!tools.is_empty(), "the briefings' result calls are counted");
    assert!(
        tools
            .iter()
            .all(|tool| tool.kind == UsageKind::Task
                && tool.conversation_id == Some(conversation_id)),
        "{tools:?}"
    );

    let db = test.codex.state_db().expect("state db enabled");
    db.delete_thread(conversation_id).await.unwrap();

    // The task it asked for goes with it; the scheduled run stays.
    assert_eq!(
        counted(&test)
            .await
            .iter()
            .map(|call| call.delegation_id.as_deref())
            .collect::<Vec<_>>(),
        vec![Some(scheduled.as_str())]
    );
    assert_eq!(
        tools_counted(&test).await,
        tools
            .into_iter()
            .filter(|tool| tool.schedule_id.as_deref() == Some("sched-briefing"))
            .collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_records_under_the_same_task() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    let retried = Arc::new(AtomicBool::new(false));
    let run = |after_retry| BriefingRun {
        retried: Arc::clone(&retried),
        after_retry,
    };
    // The first run searches, then its next step is under way when JT stops.
    mount_sse_once_match(&brain, run(false), web_search("b1", /*input*/ 300)).await;
    mount_response_once_match(
        &brain,
        run(false),
        sse_response(briefing_result("b2", /*input*/ 999)).set_delay(Duration::from_secs(60)),
    )
    .await;
    mount_sse_once_match(&brain, run(true), briefing_result("b3", /*input*/ 700)).await;
    let test = conversation(&brain, &search).await;

    let id = run_scheduled_briefing(&test).await;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let from_briefing = brain
                .received_requests()
                .await
                .unwrap_or_default()
                .iter()
                .filter(|request| wiremock::Match::matches(&FromBriefing, request))
                .count();
            if from_briefing >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the first run's search and next step");
    codex_core::executor_manager(test.codex_home_path(), None).shutdown();
    record_when(&test, &id, |record| record["status"] == "interrupted").await;
    retried.store(true, Ordering::SeqCst);
    codex_core::retry_work(
        &test.thread_manager,
        &test.config,
        &id,
        DelegationStatus::Interrupted,
    )
    .await
    .unwrap();
    record_when(&test, &id, |record| idle(record) && record["attempt"] == 2).await;

    let calls = counted(&test).await;
    let task = (
        UsageKind::Task,
        Some("briefing"),
        Some(id.as_str()),
        Some("sched-briefing"),
        None,
    );
    assert_eq!(
        calls
            .iter()
            .map(|call| (attribution(call), call.input_tokens))
            .collect::<Vec<_>>(),
        vec![(task, 300), (task, 700)]
    );
    // Each run has its own thread; both count under the one task.
    assert_ne!(calls[0].thread_id, calls[1].thread_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_calls_are_counted_by_name() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let search = start_mock_server().await;
    let echo = |id: &str, text: &str| {
        sse(vec![
            ev_response_created(id),
            ev_function_call(
                &format!("call-{id}"),
                "exec_command",
                &json!({ "cmd": format!("echo {text}"), "yield_time_ms": 10_000 }).to_string(),
            ),
            completed(
                id, /*input*/ 100, /*cached*/ 0, /*output*/ 10, /*reasoning*/ 0,
            ),
        ])
    };
    // Slow thinking runs a command twice, then answers.
    mount_sse_once_match(&brain, FromConversation, echo("c1", "one")).await;
    mount_sse_once_match(&brain, FromConversation, echo("c2", "two")).await;
    mount_sse_once_match(
        &brain,
        FromConversation,
        sse(vec![
            ev_assistant_message("m3", "Done."),
            completed(
                "c3", /*input*/ 150, /*cached*/ 0, /*output*/ 5,
                /*reasoning*/ 0,
            ),
        ]),
    )
    .await;
    // A scheduled briefing searches, then gives its result.
    mount_sse_once_match(&brain, FromBriefing, web_search("b1", /*input*/ 300)).await;
    mount_sse_once_match(&brain, FromBriefing, briefing_result("b2", /*input*/ 500)).await;
    let test = conversation(&brain, &search).await;

    test.submit_turn("Run echo one, then echo two.")
        .await
        .unwrap();
    let id = run_scheduled_briefing(&test).await;
    record_when(&test, &id, idle).await;

    let task_thread = counted(&test)
        .await
        .iter()
        .find(|call| call.kind == UsageKind::Task)
        .map(|call| call.thread_id)
        .expect("the briefing's model calls");
    let conversation_thread = test.session_configured.thread_id;
    let tools = tools_counted(&test).await;
    assert_eq!(
        tools
            .iter()
            .map(|call| (
                call.thread_id,
                call.kind,
                call.agent.as_deref(),
                call.schedule_id.as_deref(),
                call.name.as_str(),
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                conversation_thread,
                UsageKind::Conversation,
                None,
                None,
                "exec_command"
            ),
            (
                conversation_thread,
                UsageKind::Conversation,
                None,
                None,
                "exec_command"
            ),
            // A namespaced tool by the one flat name voice also calls it by.
            (
                task_thread,
                UsageKind::Task,
                Some("briefing"),
                Some("sched-briefing"),
                "web__run"
            ),
            (
                task_thread,
                UsageKind::Task,
                Some("briefing"),
                Some("sched-briefing"),
                "briefing_result"
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_and_refused_tool_calls_are_counted() {
    skip_if_no_network!();
    let server = start_mock_server().await;
    let responses = core_test_support::responses::mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("r1"),
                // Neither call reaches dispatch: malformed JSON, then the one-call guard.
                ev_function_call("malformed", "manage_delegation", "{"),
                ev_function_call("refused", "remain_silent", "{}"),
                core_test_support::responses::ev_completed("r1"),
            ]),
            sse(vec![
                ev_response_created("r2"),
                ev_assistant_message("m2", "The calls did not run."),
                core_test_support::responses::ev_completed("r2"),
            ]),
        ],
    )
    .await;
    let test = test_codex()
        .with_config(|config| {
            config
                .features
                .disable(codex_features::Feature::FullToolSet)
                .unwrap();
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Check my work.").await.unwrap();

    let requests = responses.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .function_call_output_text("malformed")
            .unwrap()
            .contains("failed to parse function arguments")
    );
    assert!(
        requests[1]
            .function_call_output_text("refused")
            .unwrap()
            .contains("one tool call")
    );
    let tools = tools_counted(&test).await;
    let thread = test.session_configured.thread_id;
    assert_eq!(
        tools
            .iter()
            .map(|call| (
                call.thread_id,
                call.kind,
                call.agent.as_deref(),
                call.schedule_id.as_deref(),
                call.name.as_str(),
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                thread,
                UsageKind::Conversation,
                None,
                None,
                "manage_delegation"
            ),
            (thread, UsageKind::Conversation, None, None, "remain_silent"),
        ]
    );
}

/// The Anthropic model the sign-in tests use, priced in the snapshot at $1.00 input and $5.00
/// output per million tokens for a key.
const CLAUDE: &str = "claude-haiku-4-5";
const GROK: &str = "grok-4.7";

/// An Anthropic Messages stream of `CLAUDE` that used 10 input and 5 output tokens.
fn messages_reply() -> ResponseTemplate {
    let frames = [
        json!({ "type": "message_start", "message": { "id": "m1", "model": CLAUDE, "usage": { "input_tokens": 10, "output_tokens": 0 } } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Done." } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 5 } }),
        json!({ "type": "message_stop" }),
    ];
    let body: String = frames
        .iter()
        .map(|frame| {
            format!(
                "event: {}\ndata: {frame}\n\n",
                frame["type"].as_str().unwrap()
            )
        })
        .collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

/// One finished turn of `model` on `provider_id`'s provider at `server`, with `credential` as
/// the provider's only credential.
async fn turn_with(
    server: &MockServer,
    provider_id: &'static str,
    model: &'static str,
    credential: ProfileCredential,
) -> TestCodex {
    let base_url = server.uri();
    let test = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(/*openai_base_url*/ None)
                .remove(provider_id)
                .expect("a built-in provider");
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = provider_id.to_string();
            config.model_provider = provider;
            config.model = Some(model.to_string());
            config.model_catalog = None;
            ProfileStore::new(&config.codex_home)
                .upsert(&format!("{provider_id}:default"), credential)
                .unwrap();
        })
        .build(server)
        .await
        .unwrap();
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Say done.".to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();
    let event = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    let EventMsg::TurnComplete(completed) = event else {
        panic!("{provider_id}: {event:?}")
    };
    assert_eq!(completed.last_agent_message.as_deref(), Some("Done."));
    test
}

/// A mock that answers `provider_id`'s requests with one finished reply.
async fn mount_reply(server: &MockServer, provider_id: &str) {
    let (request_path, reply) = if provider_id == "anthropic" {
        ("/v1/messages", messages_reply())
    } else {
        (
            "/responses",
            sse_response(sse(vec![
                ev_assistant_message("m1", "Done."),
                completed(
                    "r1", /*input*/ 100, /*cached*/ 0, /*output*/ 10,
                    /*reasoning*/ 0,
                ),
            ])),
        )
    };
    Mock::given(method("POST"))
        .and(path(request_path))
        .respond_with(reply)
        .expect(1)
        .mount(server)
        .await;
}

/// A row's provider, billing mode, tokens, estimated cost, cost status, cost source and pricing
/// version.
type Billing<'a> = (
    &'a str,
    Option<&'a str>,
    (i64, i64, i64, i64, i64),
    Option<i64>,
    &'a str,
    &'a str,
    Option<&'a str>,
);

/// What a row says of its billing.
fn billing(call: &UsageCall) -> Billing<'_> {
    (
        call.provider.as_str(),
        call.billing_mode.as_deref(),
        tokens(call),
        call.estimated_cost_nanos,
        call.cost_status.as_str(),
        call.cost_source.as_str(),
        call.pricing_version.as_deref(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn api_keys_are_priced_as_before() {
    skip_if_no_network!();
    let key = |provider: &str, key: &str| ProfileCredential::ApiKey {
        provider: provider.to_string(),
        key: key.to_string(),
        email: None,
        display_name: None,
        metadata: Default::default(),
    };
    for (provider_id, model, credential, expected) in [
        (
            "anthropic",
            CLAUDE,
            key("anthropic", "sk-ant-api03-local-test-key"),
            // 10 × $1.00/M + 5 × $5.00/M.
            (
                "anthropic",
                Some("official_docs_snapshot"),
                (10, 0, 0, 5, 0),
                Some(35_000),
                "estimated",
                "official_docs_snapshot",
                Some("anthropic-pricing-2026-05"),
            ),
        ),
        (
            "xai",
            GROK,
            key("xai", "xai-local-test-key"),
            // The snapshot has no xAI prices.
            (
                "xai",
                Some("unknown"),
                (100, 0, 0, 10, 0),
                None,
                "unknown",
                "none",
                None,
            ),
        ),
    ] {
        let server = MockServer::start().await;
        mount_reply(&server, provider_id).await;
        let test = turn_with(&server, provider_id, model, credential).await;

        let calls = counted(&test).await;
        assert_eq!(
            calls.iter().map(billing).collect::<Vec<_>>(),
            vec![expected],
            "{provider_id}"
        );
    }
}

/// A token pasted for xAI goes to xAI's API, which bills per token: it is priced as a key, not
/// recorded as a subscription.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pasted_xai_token_is_billed_per_token() {
    skip_if_no_network!();
    let token = ProfileCredential::Token {
        provider: "xai".to_string(),
        token: "xai-local-test-token".to_string(),
        expires: None,
        email: None,
        display_name: None,
    };
    let server = MockServer::start().await;
    mount_reply(&server, "xai").await;
    let test = turn_with(&server, "xai", GROK, token).await;

    let calls = counted(&test).await;
    // The stand-in is a local endpoint, which no price source covers, so the cost is unknown,
    // as a key's is.
    assert_eq!(
        calls.iter().map(billing).collect::<Vec<_>>(),
        vec![(
            "xai",
            Some("unknown"),
            (100, 0, 0, 10, 0),
            None,
            "unknown",
            "none",
            None,
        )]
    );
}
