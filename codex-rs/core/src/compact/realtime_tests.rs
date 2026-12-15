use super::*;
use codex_history::ResponseItemEnvelope;
use pretty_assertions::assert_eq;
use serde_json::json;

/// History entries of `items`, as tests write them in Responses form.
fn entries(items: Vec<ResponseItemEnvelope>) -> Vec<ConversationEntry> {
    crate::history_entries::to_entries(
        items,
        &codex_history::entry::EntryOrigin::unrecorded_responses(),
    )
}

fn message(role: &str, text: &str) -> ResponseItemEnvelope {
    let kind = if role == "assistant" {
        "output_text"
    } else {
        "input_text"
    };
    ResponseItemEnvelope::new(
        serde_json::from_value(
            json!({"type":"message", "role":role, "content":[{"type":kind, "text":text}]}),
        )
        .unwrap(),
    )
}

#[test]
fn compaction_keeps_recent_dialogue_and_whole_tool_groups() {
    let call = ResponseItemEnvelope::new(
        serde_json::from_value(
            json!({"type":"function_call", "name":"read", "call_id":"c", "arguments":"{}"}),
        )
        .unwrap(),
    );
    let output = ResponseItemEnvelope::new(
        serde_json::from_value(
            json!({"type":"function_call_output", "call_id":"c", "output":"found"}),
        )
        .unwrap(),
    );
    let items = vec![
        message("user", "old fact"),
        call,
        message("user", "interleaved"),
        output,
        message("user", "latest request"),
        message("assistant", "latest answer"),
    ];
    let items = entries(items);
    assert_eq!(prefix(&items, /*server_tokens*/ 20_000), items[..4]);
    assert_eq!(prefix(&items, /*server_tokens*/ 0), Vec::new());
}

#[test]
fn compaction_does_not_cover_an_unfinished_call() {
    let mut items = vec![message("user", "first"), message("assistant", "second")];
    items.push(ResponseItemEnvelope::new(
        serde_json::from_value(
            json!({"type":"function_call", "name":"read", "call_id":"c", "arguments":"{}"}),
        )
        .unwrap(),
    ));
    items.extend([
        message("user", "during call"),
        message("assistant", "latest"),
    ]);
    let items = entries(items);
    assert_eq!(prefix(&items, /*server_tokens*/ 20_000), items[..2]);
}

#[test]
fn subsequent_compaction_includes_the_previous_summary() {
    let summary = crate::history_entries::new_entry_envelope(ContextualUserFragment::into(
        RealtimeSummary("earlier retained facts".into()),
    ))
    .expect("summary item");
    let items = entries(vec![
        summary,
        message("user", "later fact"),
        message("assistant", "later answer"),
        message("user", "latest request"),
        message("assistant", "latest answer"),
    ]);
    assert_eq!(prefix(&items, /*server_tokens*/ 20_000), items[..2]);
}

/// Settings with `reasoning` as the reasoning provider and `voice` (OpenAI's when none) for
/// voice, and a summary provider named only when `summaries` is.
async fn settings(
    reasoning: &str,
    voice: Option<&str>,
    summaries: Option<&str>,
) -> crate::config::Config {
    let codex_home = tempfile::tempdir().expect("data folder");
    let mut config = crate::config::ConfigBuilder::without_managed_config_for_tests()
        .codex_home(codex_home.path().to_path_buf())
        .build()
        .await
        .expect("config");
    config.model_provider_id = reasoning.to_string();
    config.model_provider = config.model_providers[reasoning].clone();
    config.service_providers.voice = voice.map(str::to_string);
    config.service_providers.voice_summary = summaries.map(str::to_string);
    config
}

#[tokio::test]
async fn a_qwen_voice_conversation_is_summarized_by_the_reasoning_provider() {
    // Qwen for voice and reasoning: nothing the user chose speaks to OpenAI.
    let config = settings("qwen", Some("qwen"), /*summaries*/ None).await;
    assert_eq!(config.voice_summary_provider().id, "openai");
    assert_eq!(summary_writer(&config), SummaryWriter::Reasoning);
}

#[tokio::test]
async fn a_provider_the_user_chose_keeps_writing_summaries() {
    // OpenAI's voice: its summaries stay with OpenAI's small model.
    let openai_voice = settings("anthropic", /*voice*/ None, /*summaries*/ None).await;
    // A summary provider the user named is used as named.
    let named = settings("qwen", Some("qwen"), Some("openai")).await;
    for config in [openai_voice, named] {
        assert_eq!(
            summary_writer(&config),
            SummaryWriter::Provider(Box::new(config.voice_summary_provider()))
        );
        assert_eq!(config.voice_summary_provider().id, "openai");
    }
}

#[test]
fn a_refused_summary_is_not_asked_again() {
    let refused = |status: u16| {
        CodexErr::from(CodexErrorDetails::UnexpectedStatus(
            codex_protocol::error::UnexpectedResponseError {
                status: http::StatusCode::from_u16(status).expect("a status"),
                body: String::new(),
                user_message: None,
                url: None,
                cf_ray: None,
                request_id: None,
                identity_authorization_error: None,
                identity_error_code: None,
            },
        ))
    };
    assert_eq!(
        [401, 403, 429, 500].map(|status| summary_refused(&refused(status))),
        [true, true, false, false]
    );
}

#[test]
fn a_summary_too_large_for_its_writer_is_not_asked_again() {
    assert!(summary_refused(&CodexErr::from(
        CodexErrorDetails::ContextWindowExceeded
    )));
    // A writer whose context window cannot hold the summary's input is not asked at all.
    assert_eq!(
        [Some(4_096), Some(INPUT_TOKENS as i64), Some(200_000), None].map(writer_fits),
        [false, false, true, true]
    );
}

#[test]
fn summaries_stop_after_three_failures_in_a_row() {
    let mut failures = SummaryFailures::default();
    let empty = CodexErr::Stream("voice summary was empty".into());
    let timeout = CodexErr::RequestTimeout;
    assert_eq!(
        [failures.failed(&empty), failures.failed(&timeout)],
        [false, false],
        "two failures are tried again"
    );
    // A summary that works starts the count again.
    failures.succeeded();
    assert_eq!(
        [
            failures.failed(&timeout),
            failures.failed(&empty),
            failures.failed(&timeout),
        ],
        [false, false, true]
    );
}
