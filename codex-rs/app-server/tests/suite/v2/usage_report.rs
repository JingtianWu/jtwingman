use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::create_mock_responses_server_sequence_unchecked;
use chrono::DateTime;
use chrono::Utc;
use codex_app_server::INVALID_PARAMS_ERROR_CODE;
use codex_app_server_protocol::LocalThreadStartParams as ThreadStartParams;
use codex_app_server_protocol::LocalThreadStartResponse as ThreadStartResponse;
use codex_app_server_protocol::LocalTurnStartParams as TurnStartParams;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::TurnStatus;
use codex_app_server_protocol::UsageCostStatus;
use codex_app_server_protocol::UsageNotableKind;
use codex_app_server_protocol::UsageNotableRun;
use codex_app_server_protocol::UsageReportResponse;
use codex_app_server_protocol::UsageRun;
use codex_app_server_protocol::UsageRunKind;
use codex_app_server_protocol::UsageTokens;
use codex_app_server_protocol::UserInput;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStore;
use codex_executor::Strategy;
use codex_protocol::ThreadId;
use codex_protocol::protocol::SessionSource;
use codex_state::SqliteConfig;
use codex_state::StateRuntime;
use codex_state::ThreadMetadataBuilder;
use codex_state::UsageCall;
use codex_state::UsageKind;
use codex_state::UsageToolCall;
use codex_utils_absolute_path::test_support::PathExt;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

async fn state_db(codex_home: &Path) -> Result<Arc<StateRuntime>> {
    StateRuntime::init(
        SqliteConfig::new_for_testing(codex_home.abs()),
        "mock_provider".into(),
    )
    .await
}

/// A conversation's model call with no known price.
fn call(thread_id: ThreadId, occurred_at: DateTime<Utc>, input: i64, output: i64) -> UsageCall {
    UsageCall {
        occurred_at,
        thread_id,
        kind: UsageKind::Conversation,
        conversation_id: None,
        agent: None,
        delegation_id: None,
        schedule_id: None,
        auxiliary_task: None,
        provider: "mock_provider".to_string(),
        api: "openai-responses".to_string(),
        model: "mock-model".to_string(),
        billing_base_url: None,
        billing_mode: None,
        input_tokens: input,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        output_tokens: output,
        reasoning_tokens: 0,
        input_audio_tokens: 0,
        output_audio_tokens: 0,
        estimated_cost_nanos: None,
        cost_status: "unknown".to_string(),
        cost_source: "none".to_string(),
        pricing_version: None,
    }
}

fn tokens(input: i64, output: i64) -> UsageTokens {
    UsageTokens {
        input,
        cache_read: 0,
        cache_write: 0,
        output,
        reasoning: 0,
        total: input + output,
    }
}

async fn server(codex_home: &Path) -> Result<TestAppServer> {
    TestAppServer::builder()
        .with_codex_home(codex_home)
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await
}

async fn report(server: &mut TestAppServer, params: Value) -> Result<UsageReportResponse> {
    let request = server.send_request("usage/report", Some(params)).await?;
    timeout(DEFAULT_TIMEOUT, server.read_response(request)).await?
}

#[tokio::test]
async fn the_report_covers_the_period_asked() -> Result<()> {
    let codex_home = TempDir::new()?;
    let state_db = state_db(codex_home.path()).await?;
    let now = Utc::now();
    let long_running = ThreadId::new();
    let other = ThreadId::new();
    // A conversation started 40 days ago and used again 3 days ago, and one used 10 days ago.
    state_db.usage().record_call(call(
        long_running,
        now - chrono::Duration::days(40),
        /*input*/ 7_000,
        /*output*/ 700,
    ));
    state_db.usage().record_call(call(
        long_running,
        now - chrono::Duration::days(3),
        /*input*/ 1_000,
        /*output*/ 100,
    ));
    state_db.usage().record_call(call(
        other,
        now - chrono::Duration::days(10),
        /*input*/ 2_000,
        /*output*/ 200,
    ));
    assert!(state_db.usage().flush().await);

    let mut server = server(codex_home.path()).await?;
    let week = report(&mut server, json!({ "days": 7 })).await?;
    let overview = week.overview.expect("a week's overview");
    assert_eq!(
        (
            week.days,
            overview.runs,
            overview.tokens,
            overview.first_used_at
        ),
        (
            7,
            1,
            tokens(/*input*/ 1_000, /*output*/ 100),
            (now - chrono::Duration::days(3)).timestamp(),
        )
    );

    // 30 days when no period is given; the call before the cutoff stays out although its
    // conversation is in the period.
    let month = report(&mut server, json!({})).await?;
    let overview = month.overview.expect("a month's overview");
    assert_eq!(
        (month.days, overview.runs, overview.tokens),
        (30, 2, tokens(/*input*/ 3_000, /*output*/ 300))
    );
    Ok(())
}

#[tokio::test]
async fn days_are_kept_between_1_and_365() -> Result<()> {
    let codex_home = TempDir::new()?;
    let mut server = server(codex_home.path()).await?;

    for days in [0, 366] {
        let request = server
            .send_request("usage/report", Some(json!({ "days": days })))
            .await?;
        let error = timeout(
            DEFAULT_TIMEOUT,
            server.read_stream_until_error_message(RequestId::Integer(request)),
        )
        .await??;
        assert_eq!(error.error.code, INVALID_PARAMS_ERROR_CODE, "{days} days");
    }
    for days in [1, 365] {
        let empty = report(&mut server, json!({ "days": days })).await?;
        assert_eq!((empty.days, empty.overview), (days, None));
    }
    Ok(())
}

#[tokio::test]
async fn a_task_is_named_by_its_instruction() -> Result<()> {
    let codex_home = TempDir::new()?;
    let delegation = DelegationRecord::new(
        "browser_use",
        PathBuf::from("/work"),
        "Book a table for two at Luigi's on Friday".to_string(),
        Strategy::Execute,
    );
    DelegationStore::new(codex_home.path().join("delegations")).save(&delegation)?;

    let state_db = state_db(codex_home.path()).await?;
    let now = Utc::now();
    let conversation = ThreadId::new();
    let mut metadata = ThreadMetadataBuilder::new(
        conversation,
        codex_home.path().join("sessions").join("trip.jsonl"),
        now,
        SessionSource::Cli,
    )
    .build("mock_provider");
    metadata.name = Some("Trip to Lisbon".to_string());
    state_db.upsert_thread(&metadata).await?;

    // The task runs two hours with the most tokens; the conversation makes the tool calls.
    let task_thread = ThreadId::new();
    let task_started = now - chrono::Duration::days(2);
    for at in [task_started, task_started + chrono::Duration::hours(2)] {
        state_db.usage().record_call(UsageCall {
            kind: UsageKind::Task,
            agent: Some("browser_use".to_string()),
            delegation_id: Some(delegation.id.clone()),
            ..call(
                task_thread,
                at,
                /*input*/ 25_000,
                /*output*/ 2_500,
            )
        });
    }
    let talked = now - chrono::Duration::days(1);
    state_db.usage().record_call(call(
        conversation,
        talked,
        /*input*/ 100,
        /*output*/ 10,
    ));
    for _ in 0..2 {
        state_db.usage().record_tool_call(UsageToolCall {
            occurred_at: talked,
            thread_id: conversation,
            kind: UsageKind::Conversation,
            conversation_id: None,
            agent: None,
            schedule_id: None,
            name: "web_search".to_string(),
        });
    }
    assert!(state_db.usage().flush().await);

    let mut server = server(codex_home.path()).await?;
    let report = report(&mut server, json!({})).await?;

    let task = UsageRun {
        kind: UsageRunKind::Task,
        id: delegation.id.clone(),
        name: Some("Book a table for two at Luigi's on Friday".to_string()),
    };
    assert_eq!(
        report.notable,
        vec![
            UsageNotableRun {
                kind: UsageNotableKind::LongestRun,
                run: task.clone(),
                value: 7_200,
                value_label: "2h".to_string(),
                started_at: task_started.timestamp(),
            },
            UsageNotableRun {
                kind: UsageNotableKind::MostTokens,
                run: task,
                value: 55_000,
                value_label: "55,000 tokens".to_string(),
                started_at: task_started.timestamp(),
            },
            UsageNotableRun {
                kind: UsageNotableKind::MostToolCalls,
                run: UsageRun {
                    kind: UsageRunKind::Conversation,
                    id: conversation.to_string(),
                    name: Some("Trip to Lisbon".to_string()),
                },
                value: 2,
                value_label: "2 calls".to_string(),
                started_at: talked.timestamp(),
            },
        ]
    );
    Ok(())
}

/// A call stored as a subscription sign-in's reads back through the report as a subscription:
/// counted apart, priced, labelled as not billed per token, and never unknown.
#[tokio::test]
async fn a_stored_subscription_call_reads_back_as_a_subscription() -> Result<()> {
    let codex_home = TempDir::new()?;
    let state_db = state_db(codex_home.path()).await?;
    // As core stores an xAI sign-in's call through Grok's subscription proxy.
    state_db.usage().record_call(UsageCall {
        provider: "xai".to_string(),
        api: "openai-responses".to_string(),
        model: "grok-4.7".to_string(),
        billing_base_url: Some("https://cli-chat-proxy.grok.com/v1".to_string()),
        billing_mode: Some("subscription_sign_in".to_string()),
        estimated_cost_nanos: Some(0),
        cost_status: "subscription".to_string(),
        cost_source: "none".to_string(),
        pricing_version: Some("subscription-route".to_string()),
        ..call(
            ThreadId::new(),
            Utc::now() - chrono::Duration::days(1),
            /*input*/ 1_000,
            /*output*/ 100,
        )
    });
    assert!(state_db.usage().flush().await);

    let mut server = server(codex_home.path()).await?;
    let report = report(&mut server, json!({})).await?;
    let overview = report.overview.expect("an overview");
    assert_eq!(
        (
            overview.subscription_cost_runs,
            overview.included_cost_runs,
            overview.unknown_cost_runs,
            overview.models_with_pricing,
            overview.models_without_pricing,
        ),
        (1, 0, 0, vec!["grok-4.7".to_string()], Vec::<String>::new())
    );
    assert_eq!(
        report
            .models
            .iter()
            .map(|model| (
                model.model.as_str(),
                model.cost_status,
                model.cost_label.as_str(),
                model.has_pricing,
            ))
            .collect::<Vec<_>>(),
        vec![(
            "grok-4.7",
            UsageCostStatus::Subscription,
            "subscription, not billed per token",
            true,
        )]
    );
    Ok(())
}

#[tokio::test]
async fn usage_still_queued_at_a_graceful_shutdown_is_written() -> Result<()> {
    let reply = responses::sse(vec![
        responses::ev_response_created("resp-1"),
        responses::ev_assistant_message("msg-1", "Done"),
        responses::ev_completed_with_tokens("resp-1", /*total_tokens*/ 42),
    ]);
    let model = create_mock_responses_server_sequence_unchecked(vec![reply; 3]).await;
    let codex_home = TempDir::new()?;
    MockResponsesConfig::new(&model.uri()).write(codex_home.path())?;
    let mut app_server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let start_id = app_server
        .send_thread_start_request_with_auto_env(ThreadStartParams::default())
        .await?;
    let ThreadStartResponse { thread, .. } =
        timeout(DEFAULT_TIMEOUT, app_server.read_response(start_id)).await??;

    // Another connection holds the usage database's write lock, so the reply's usage stays
    // queued behind the writer until well after the shutdown starts.
    let sqlite = SqliteConfig::new_for_testing(codex_home.path().abs());
    let holder_pool = sqlite.open_read_write_pool(&sqlite.usage_db_path()).await?;
    let mut holder = holder_pool.acquire().await?;
    sqlx::query("BEGIN IMMEDIATE").execute(&mut *holder).await?;
    let completed = timeout(
        DEFAULT_TIMEOUT,
        app_server.start_turn_and_wait_for_completion(TurnStartParams {
            thread_id: thread.id.clone(),
            input: vec![UserInput::Text {
                text: "Hello".to_string(),
                text_elements: Vec::new(),
            }],
            ..Default::default()
        }),
    )
    .await??;
    assert_eq!(completed.turn.status, TurnStatus::Completed);

    // Release the lock two seconds into the shutdown: within the writer's five-second busy
    // wait, and after a shutdown that does not wait for the writer has exited.
    let (status, released) = tokio::join!(
        timeout(DEFAULT_TIMEOUT, app_server.shutdown_gracefully()),
        async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            sqlx::query("ROLLBACK").execute(&mut *holder).await
        }
    );
    released?;
    assert!(status??.success());
    drop(holder);
    holder_pool.close().await;
    drop(app_server);

    let state_db = state_db(codex_home.path()).await?;
    let thread_id = ThreadId::from_string(&thread.id)?;
    let replies = state_db
        .usage()
        .calls_since(DateTime::<Utc>::UNIX_EPOCH)
        .await?
        .into_iter()
        .filter(|call| call.thread_id == thread_id && call.auxiliary_task.is_none())
        .map(|call| (call.kind, call.input_tokens))
        .collect::<Vec<_>>();
    state_db.close().await;
    assert_eq!(replies, vec![(UsageKind::Conversation, 42)]);
    Ok(())
}
