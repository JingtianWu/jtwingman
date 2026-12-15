use super::*;
use crate::runtime::test_support::test_thread_metadata;
use crate::runtime::test_support::unique_temp_dir;
use chrono::Duration as ChronoDuration;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;

async fn test_runtime() -> (Arc<StateRuntime>, PathBuf) {
    let home = unique_temp_dir();
    let runtime = StateRuntime::init(
        crate::SqliteConfig::new_for_testing(home.as_path().abs()),
        "test-provider".to_string(),
    )
    .await
    .expect("state runtime should initialize");
    (runtime, home)
}

async fn finish(runtime: Arc<StateRuntime>, home: PathBuf) {
    runtime.close().await;
    let _ = tokio::fs::remove_dir_all(home).await;
}

fn at(millis: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(millis).expect("valid time")
}

fn now() -> DateTime<Utc> {
    at(1_790_000_000_000)
}

fn conversation_call(thread_id: ThreadId, occurred_at: DateTime<Utc>) -> UsageCall {
    UsageCall {
        occurred_at,
        thread_id,
        kind: UsageKind::Conversation,
        conversation_id: None,
        agent: None,
        delegation_id: None,
        schedule_id: None,
        auxiliary_task: None,
        provider: "openai".to_string(),
        api: "openai-responses".to_string(),
        model: "gpt-5.6".to_string(),
        billing_base_url: Some("https://api.openai.com/v1".to_string()),
        billing_mode: None,
        input_tokens: 1_200,
        cache_read_tokens: 800,
        cache_write_tokens: 0,
        output_tokens: 300,
        reasoning_tokens: 120,
        input_audio_tokens: 0,
        output_audio_tokens: 0,
        estimated_cost_nanos: Some(4_350_000),
        cost_status: "estimated".to_string(),
        cost_source: "official_docs_snapshot".to_string(),
        pricing_version: Some("hermes-27c02f63".to_string()),
    }
}

fn scheduled_task_call(thread_id: ThreadId, occurred_at: DateTime<Utc>) -> UsageCall {
    UsageCall {
        kind: UsageKind::Task,
        conversation_id: Some(ThreadId::new()),
        agent: Some("browser_use".to_string()),
        delegation_id: Some("delegation-7".to_string()),
        schedule_id: Some("schedule-3".to_string()),
        auxiliary_task: Some("compaction".to_string()),
        billing_mode: Some("subscription_included".to_string()),
        estimated_cost_nanos: None,
        cost_status: "unknown".to_string(),
        cost_source: "none".to_string(),
        pricing_version: None,
        ..conversation_call(thread_id, occurred_at)
    }
}

fn voice_call(thread_id: ThreadId, occurred_at: DateTime<Utc>) -> UsageCall {
    UsageCall {
        kind: UsageKind::Voice,
        provider: "openai".to_string(),
        api: "openai-realtime".to_string(),
        model: "gpt-realtime-2.1-mini".to_string(),
        input_audio_tokens: 640,
        output_audio_tokens: 210,
        estimated_cost_nanos: None,
        cost_status: "unknown".to_string(),
        cost_source: "none".to_string(),
        pricing_version: None,
        ..conversation_call(thread_id, occurred_at)
    }
}

fn tool_call(
    thread_id: ThreadId,
    occurred_at: DateTime<Utc>,
    kind: UsageKind,
    name: &str,
) -> UsageToolCall {
    UsageToolCall {
        occurred_at,
        thread_id,
        kind,
        conversation_id: None,
        agent: None,
        schedule_id: None,
        name: name.to_string(),
    }
}

#[tokio::test]
async fn a_flush_makes_queued_rows_readable() {
    let (runtime, home) = test_runtime().await;
    let usage = runtime.usage();
    let thread_id = ThreadId::new();
    let calls = (0..200)
        .map(|index| match index % 3 {
            0 => conversation_call(thread_id, now() + ChronoDuration::milliseconds(index)),
            1 => scheduled_task_call(thread_id, now() + ChronoDuration::milliseconds(index)),
            _ => voice_call(thread_id, now() + ChronoDuration::milliseconds(index)),
        })
        .collect::<Vec<_>>();
    let tool_calls = (0..200)
        .map(|index| {
            tool_call(
                thread_id,
                now() + ChronoDuration::milliseconds(index),
                UsageKind::Conversation,
                &format!("tool_{index}"),
            )
        })
        .collect::<Vec<_>>();
    for (call, tool) in calls.iter().zip(&tool_calls) {
        usage.record_call(call.clone());
        usage.record_tool_call(tool.clone());
    }

    assert!(
        usage.flush().await,
        "flush should finish within its timeout"
    );

    assert_eq!(usage.calls_since(now()).await.expect("read calls"), calls);
    assert_eq!(
        usage
            .tool_calls_since(now())
            .await
            .expect("read tool calls"),
        tool_calls
    );
    finish(runtime, home).await;
}

#[tokio::test]
async fn usage_rows_are_read_back_by_the_time_they_happened() {
    let (runtime, home) = test_runtime().await;
    let usage = runtime.usage();
    // A conversation that started long before the period still has usage inside it.
    let thread_id = ThreadId::new();
    runtime
        .upsert_thread(&test_thread_metadata(&home, thread_id, home.clone()))
        .await
        .expect("thread should be stored");
    let cutoff = now() - ChronoDuration::days(30);
    let before = conversation_call(thread_id, cutoff - ChronoDuration::milliseconds(1));
    let at_cutoff = scheduled_task_call(thread_id, cutoff);
    let later = voice_call(thread_id, cutoff + ChronoDuration::days(2));
    // Recorded out of time order: a report reads them by when they happened.
    usage.record_call(later.clone());
    usage.record_call(before.clone());
    usage.record_call(at_cutoff.clone());
    assert!(usage.flush().await);

    assert_eq!(
        usage.calls_since(cutoff).await.expect("read calls"),
        vec![at_cutoff.clone(), later.clone()]
    );
    assert_eq!(
        usage
            .calls_since(cutoff - ChronoDuration::days(1))
            .await
            .expect("read calls"),
        vec![before, at_cutoff, later]
    );
    finish(runtime, home).await;
}

#[tokio::test]
async fn deleting_a_thread_deletes_its_usage() {
    let (runtime, home) = test_runtime().await;
    let usage = runtime.usage();
    let conversation_id = ThreadId::new();
    runtime
        .upsert_thread(&test_thread_metadata(&home, conversation_id, home.clone()))
        .await
        .expect("thread should be stored");
    // A task the conversation delegated runs on its own thread, which has no thread row.
    let task_thread_id = ThreadId::new();
    let task_call = UsageCall {
        kind: UsageKind::Task,
        conversation_id: Some(conversation_id),
        agent: Some("briefing".to_string()),
        delegation_id: Some("delegation-4".to_string()),
        ..conversation_call(task_thread_id, now())
    };
    let task_tool = UsageToolCall {
        conversation_id: Some(conversation_id),
        agent: Some("briefing".to_string()),
        ..tool_call(task_thread_id, now(), UsageKind::Task, "web_search")
    };
    // A scheduled run the conversation set up stays, as does another conversation's task.
    let scheduled_thread_id = ThreadId::new();
    let scheduled_call = UsageCall {
        conversation_id: Some(conversation_id),
        ..scheduled_task_call(scheduled_thread_id, now())
    };
    let scheduled_tool = UsageToolCall {
        conversation_id: Some(conversation_id),
        agent: Some("browser_use".to_string()),
        schedule_id: Some("schedule-3".to_string()),
        ..tool_call(
            scheduled_thread_id,
            now(),
            UsageKind::Task,
            "browser_navigate",
        )
    };
    let other_task_call = UsageCall {
        conversation_id: Some(ThreadId::new()),
        ..task_call.clone()
    };
    usage.record_call(conversation_call(conversation_id, now()));
    usage.record_call(voice_call(conversation_id, now()));
    usage.record_call(task_call);
    usage.record_call(scheduled_call.clone());
    usage.record_call(other_task_call.clone());
    usage.record_tool_call(tool_call(
        conversation_id,
        now(),
        UsageKind::Conversation,
        "shell",
    ));
    usage.record_tool_call(task_tool);
    usage.record_tool_call(scheduled_tool.clone());

    // Deleted while its rows may still be queued.
    assert_eq!(
        runtime
            .delete_thread(conversation_id)
            .await
            .expect("delete thread"),
        1
    );
    assert!(usage.flush().await);

    assert_eq!(
        usage.calls_since(at(0)).await.expect("read calls"),
        vec![scheduled_call, other_task_call]
    );
    assert_eq!(
        usage
            .tool_calls_since(at(0))
            .await
            .expect("read tool calls"),
        vec![scheduled_tool]
    );
    finish(runtime, home).await;
}

#[tokio::test]
async fn deleting_usage_waits_for_a_successful_flush() {
    let (runtime, home) = test_runtime().await;
    let thread_id = ThreadId::new();
    let call = conversation_call(thread_id, now());
    let tool = tool_call(thread_id, now(), UsageKind::Conversation, "shell");
    // Hold the receiver to reproduce a writer that cannot reach the flush barrier.
    let (sender, receiver) = mpsc::unbounded_channel();
    let usage = UsageStore {
        pool: Arc::clone(&runtime.usage().pool),
        sender,
    };
    usage.record_call(call.clone());
    usage.record_tool_call(tool.clone());
    let deletion = usage.delete_thread_usage(thread_id).await;

    // Resume the production writer, then retry deletion after the queued rows land.
    tokio::spawn(run_usage_writer(Arc::clone(&usage.pool), receiver));
    assert!(usage.flush().await);
    let calls_before_retry = usage.calls_since(at(0)).await.expect("read calls");
    let tools_before_retry = usage.tool_calls_since(at(0)).await.expect("read tools");
    usage
        .delete_thread_usage(thread_id)
        .await
        .expect("retry deletion");
    let calls_after_retry = usage.calls_since(at(0)).await.expect("read calls");
    let tools_after_retry = usage.tool_calls_since(at(0)).await.expect("read tools");
    usage.close().await;
    finish(runtime, home).await;

    deletion.expect_err("deletion must not succeed while usage is still queued");
    assert_eq!(calls_before_retry, vec![call]);
    assert_eq!(tools_before_retry, vec![tool]);
    assert!(calls_after_retry.is_empty());
    assert!(tools_after_retry.is_empty());
}

#[tokio::test]
async fn tool_calls_are_read_back_by_name_in_the_period() {
    let (runtime, home) = test_runtime().await;
    let usage = runtime.usage();
    let conversation_id = ThreadId::new();
    let task_thread_id = ThreadId::new();
    let cutoff = now() - ChronoDuration::days(7);
    let outside = tool_call(
        conversation_id,
        cutoff - ChronoDuration::seconds(1),
        UsageKind::Conversation,
        "shell",
    );
    let voice = tool_call(conversation_id, cutoff, UsageKind::Voice, "think_deeper");
    let scheduled = UsageToolCall {
        agent: Some("briefing".to_string()),
        schedule_id: Some("schedule-3".to_string()),
        ..tool_call(
            task_thread_id,
            cutoff + ChronoDuration::hours(1),
            UsageKind::Task,
            "web_search",
        )
    };
    let thinking = tool_call(
        conversation_id,
        cutoff + ChronoDuration::hours(2),
        UsageKind::Conversation,
        "shell",
    );
    for call in [&thinking, &outside, &scheduled, &voice] {
        usage.record_tool_call(call.clone());
    }
    assert!(usage.flush().await);

    let read = usage
        .tool_calls_since(cutoff)
        .await
        .expect("read tool calls");
    assert_eq!(
        read.iter()
            .map(|call| call.name.as_str())
            .collect::<Vec<_>>(),
        vec!["think_deeper", "web_search", "shell"]
    );
    assert_eq!(read, vec![voice, scheduled, thinking]);
    finish(runtime, home).await;
}

/// The time start-up pruning last ran, in Unix milliseconds.
async fn last_prune(runtime: &StateRuntime) -> Option<i64> {
    sqlx::query_scalar("SELECT value FROM usage_meta WHERE key = ?")
        .bind(LAST_PRUNE_KEY)
        .fetch_optional(runtime.usage().pool.as_ref())
        .await
        .expect("read last prune")
}

async fn reopen(runtime: Arc<StateRuntime>, home: &Path) -> Arc<StateRuntime> {
    runtime.close().await;
    StateRuntime::init(
        crate::SqliteConfig::new_for_testing(home.abs()),
        "test-provider".to_string(),
    )
    .await
    .expect("state runtime should reopen")
}

#[tokio::test]
async fn usage_older_than_a_year_is_pruned_at_start_up_at_most_once_a_day() {
    let (runtime, home) = test_runtime().await;
    // The store keeps milliseconds, so the rows are built at that precision.
    let started = at(Utc::now().timestamp_millis());
    // A fresh store prunes at its first start-up.
    let first_prune = last_prune(&runtime).await.expect("pruned at start-up");
    assert!(first_prune >= started.timestamp_millis() - 60_000);
    let thread_id = ThreadId::new();
    let expired = conversation_call(thread_id, started - ChronoDuration::days(366));
    let kept = scheduled_task_call(thread_id, started - ChronoDuration::days(364));
    let expired_tool = tool_call(
        thread_id,
        started - ChronoDuration::days(366),
        UsageKind::Conversation,
        "shell",
    );
    let kept_tool = tool_call(
        thread_id,
        started - ChronoDuration::days(364),
        UsageKind::Voice,
        "think_deeper",
    );
    let usage = runtime.usage();
    usage.record_call(expired.clone());
    usage.record_call(kept.clone());
    usage.record_tool_call(expired_tool.clone());
    usage.record_tool_call(kept_tool.clone());
    assert!(usage.flush().await);

    // Within a day of the last prune, start-up leaves the rows alone.
    let runtime = reopen(runtime, &home).await;
    assert_eq!(
        runtime
            .usage()
            .calls_since(at(0))
            .await
            .expect("read calls"),
        vec![expired.clone(), kept.clone()]
    );
    assert_eq!(
        runtime
            .usage()
            .tool_calls_since(at(0))
            .await
            .expect("read tool calls"),
        vec![expired_tool, kept_tool.clone()]
    );
    assert_eq!(last_prune(&runtime).await, Some(first_prune));

    // A day later, start-up prunes what no report can show and keeps the rest.
    let a_day_ago = Utc::now() - ChronoDuration::hours(24) - ChronoDuration::minutes(1);
    sqlx::query("UPDATE usage_meta SET value = ? WHERE key = ?")
        .bind(a_day_ago.timestamp_millis())
        .bind(LAST_PRUNE_KEY)
        .execute(runtime.usage().pool.as_ref())
        .await
        .expect("move the last prune back");
    let runtime = reopen(runtime, &home).await;
    assert_eq!(
        runtime
            .usage()
            .calls_since(at(0))
            .await
            .expect("read calls"),
        vec![kept]
    );
    assert_eq!(
        runtime
            .usage()
            .tool_calls_since(at(0))
            .await
            .expect("read tool calls"),
        vec![kept_tool]
    );
    assert!(last_prune(&runtime).await.expect("pruned again") > a_day_ago.timestamp_millis());
    finish(runtime, home).await;
}
