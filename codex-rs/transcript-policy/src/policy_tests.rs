use super::*;
use pretty_assertions::assert_eq;

fn model<'a>(
    provider: &'a str,
    api: &'a str,
    model_id: &'a str,
    reasoning: bool,
) -> PolicyModel<'a> {
    PolicyModel {
        provider,
        api,
        model_id,
        reasoning,
        disables_reasoning_effort: false,
        claude: ClaudeModelRef::new(model_id),
    }
}

#[test]
fn an_unowned_completions_provider_gets_the_transport_fallback() {
    let policy = resolve_transcript_policy(&model("groq", OPENAI_COMPLETIONS_API, "llama", false));
    assert_eq!(
        policy,
        TranscriptPolicy {
            sanitize_tool_call_ids: true,
            tool_call_id_mode: Some(ToolCallIdMode::Strict),
            drop_reasoning_from_history: true,
            apply_google_turn_ordering: true,
            validate_gemini_turns: true,
            validate_anthropic_turns: true,
            ..TranscriptPolicy::default()
        }
    );
    // Reasoning models, and models that replay `reasoning_content`, keep their reasoning.
    for (id, reasoning) in [("qwen3", true), ("moonshotai/kimi-k2.6", false)] {
        assert!(
            !resolve_transcript_policy(&model("together", OPENAI_COMPLETIONS_API, id, reasoning))
                .drop_reasoning_from_history,
            "{id}"
        );
    }
}

#[test]
fn provider_policies_replace_the_fallback() {
    let mistral = resolve_transcript_policy(&model("mistral", OPENAI_COMPLETIONS_API, "m", false));
    assert_eq!(
        (mistral.tool_call_id_mode, mistral.validate_anthropic_turns),
        (Some(ToolCallIdMode::Strict9), false)
    );
    let deepseek = resolve_transcript_policy(&model(
        "deepseek",
        OPENAI_COMPLETIONS_API,
        "deepseek-v4-pro",
        true,
    ));
    assert_eq!(
        (
            deepseek.drop_reasoning_from_history,
            deepseek.validate_gemini_turns
        ),
        (false, true)
    );
    let fireworks =
        resolve_transcript_policy(&model("fireworks", OPENAI_COMPLETIONS_API, "k", true));
    assert!(fireworks.drop_reasoning_from_history);
    let moonshot =
        resolve_transcript_policy(&model("moonshot", OPENAI_COMPLETIONS_API, "kimi-k3", true));
    assert!(moonshot.openai_duplicate_ids);
    let gemini = resolve_transcript_policy(&model(
        "opencode",
        OPENAI_COMPLETIONS_API,
        "gemini-3.6-flash",
        true,
    ));
    assert_eq!(
        (
            gemini.sanitize_tool_call_ids,
            gemini.apply_google_turn_ordering,
            gemini.sanitize_thought_signatures.is_some()
        ),
        (false, false, true)
    );
}

#[test]
fn anthropic_keeps_native_ids_and_drops_thinking_only_for_older_claude_models() {
    let opus = resolve_transcript_policy(&model(
        "anthropic",
        ANTHROPIC_MESSAGES_API,
        "claude-opus-5",
        true,
    ));
    assert_eq!(
        (
            opus.preserve_native_anthropic_tool_use_ids,
            opus.preserve_signatures,
            opus.drop_thinking_blocks,
            opus.sanitize_mode,
        ),
        (true, true, false, SanitizeMode::Full)
    );
    let older = resolve_transcript_policy(&model(
        "anthropic",
        ANTHROPIC_MESSAGES_API,
        "claude-3-7-sonnet-20250219",
        true,
    ));
    assert!(older.drop_thinking_blocks);
    let kimi = resolve_transcript_policy(&model("kimi", ANTHROPIC_MESSAGES_API, "k3", true));
    assert_eq!(kimi, TranscriptPolicy::default());
}

#[test]
fn openrouter_replay_uses_its_model_family_policy() {
    use crate::sanitize_history;
    use crate::test_support::assistant;
    use crate::test_support::call;
    use crate::test_support::thinking;
    use crate::test_support::tool_result;
    use crate::test_support::user;
    use crate::test_support::values;
    use serde_json::json;

    for id in [
        "mistralai/mistral-large",
        " OpenRouter/~mistral/ministral-8b ",
        "openrouter/codestral-22b",
    ] {
        let policy =
            resolve_transcript_policy(&model("openrouter", OPENAI_COMPLETIONS_API, id, false));
        let mut messages = vec![
            user("go"),
            assistant(json!([thinking("reasoning"), call("toolu_01ABCDEFGHIJ")])),
            tool_result("toolu_01ABCDEFGHIJ"),
            user("continue"),
        ];
        sanitize_history(
            &mut messages,
            &policy,
            &crate::HistoryContext {
                provider: "openrouter",
                api: OPENAI_COMPLETIONS_API,
                tool_names: &[],
            },
        );
        let mut expected = messages.clone();
        expected[1] = assistant(json!([thinking("reasoning"), call("toolu01AB")]));
        expected[2] = tool_result("toolu01AB");
        assert_eq!(values(&messages), values(&expected), "{id}");
    }
    let policy = resolve_transcript_policy(&model(
        "openrouter",
        OPENAI_COMPLETIONS_API,
        "google/gemini-3.6-flash",
        true,
    ));
    assert_eq!(
        policy,
        TranscriptPolicy {
            sanitize_thought_signatures: Some(ThoughtSignatureSanitizing {
                allow_base64_only: true,
                include_camel_case: true,
            }),
            ..TranscriptPolicy::default()
        }
    );
}

#[test]
fn owned_completions_hooks_do_not_use_the_reasoning_model_fallback() {
    for provider in ["arcee", "meta", "ollama", "ollama-cloud", "xai", "minimax"] {
        let policy =
            resolve_transcript_policy(&model(provider, OPENAI_COMPLETIONS_API, "reasoner", true));
        assert!(policy.drop_reasoning_from_history, "{provider}");
    }
    let clawrouter =
        resolve_transcript_policy(&model("clawrouter", OPENAI_COMPLETIONS_API, "chat", false));
    assert!(!clawrouter.drop_reasoning_from_history);
    let native = resolve_transcript_policy(&model(
        "clawrouter",
        ANTHROPIC_MESSAGES_API,
        "claude-opus-5",
        true,
    ));
    assert!(native.preserve_native_anthropic_tool_use_ids);
    let minimax = resolve_transcript_policy(&model(
        "minimax",
        ANTHROPIC_MESSAGES_API,
        "claude-3-7-sonnet",
        true,
    ));
    assert!(minimax.drop_thinking_blocks);
    assert!(!minimax.preserve_native_anthropic_tool_use_ids);
    let openai = resolve_transcript_policy(&model("openai", OPENAI_COMPLETIONS_API, "chat", false));
    assert_eq!(
        openai,
        TranscriptPolicy {
            sanitize_tool_call_ids: true,
            tool_call_id_mode: Some(ToolCallIdMode::Strict),
            ..TranscriptPolicy::default()
        }
    );
}

#[test]
fn provider_ids_are_normalized_before_resolving_the_hook() {
    assert_eq!(
        resolve_transcript_policy(&model(
            " Moonshot ",
            OPENAI_COMPLETIONS_API,
            "kimi-k3",
            true
        )),
        resolve_transcript_policy(&model("moonshot", OPENAI_COMPLETIONS_API, "kimi-k3", true)),
    );
}

#[test]
fn the_pipeline_keeps_mistrals_history_valid_for_it() {
    use crate::HistoryContext;
    use crate::sanitize_history;
    use crate::test_support::assistant;
    use crate::test_support::call;
    use crate::test_support::thinking;
    use crate::test_support::tool_result;
    use crate::test_support::user;
    use crate::test_support::values;
    use serde_json::json;
    let policy = resolve_transcript_policy(&model("mistral", OPENAI_COMPLETIONS_API, "m", false));
    let mut messages = vec![
        user("go"),
        assistant(json!([thinking("t"), call("call_abcdefghijkl")])),
        tool_result("call_abcdefghijkl"),
        assistant(json!([call("gone_tool_call")])),
    ];
    // The last call names a tool the request no longer offers and has no result.
    if let codex_protocol::conversation::Message::Assistant(message) = &mut messages[3]
        && let codex_protocol::conversation::AssistantBlock::ToolCall(call) =
            &mut message.content[0]
    {
        call.name = "retired".to_string();
    }
    sanitize_history(
        &mut messages,
        &policy,
        &HistoryContext {
            provider: "mistral",
            api: OPENAI_COMPLETIONS_API,
            tool_names: &["read".to_string()],
        },
    );
    let values = values(&messages);
    assert_eq!(values.len(), 3);
    assert_eq!(values[1]["content"][1]["id"], json!("callabcde"));
    assert_eq!(values[2]["toolCallId"], json!("callabcde"));
}

#[test]
fn radius_replays_the_transcript_as_recorded() {
    assert_eq!(
        resolve_transcript_policy(&model("radius", "pi-messages", "balanced", true)),
        TranscriptPolicy {
            preserve_signatures: true,
            append_only_runtime_context: true,
            ..TranscriptPolicy::default()
        }
    );
}

#[test]
fn gemini_uses_its_own_replay_family() {
    let policy = resolve_transcript_policy(&model(
        "google",
        "google-generative-ai",
        "gemini-3-pro",
        true,
    ));
    assert_eq!(
        (
            policy.sanitize_mode,
            policy.sanitize_tool_call_ids,
            policy.tool_call_id_mode,
            policy.apply_google_turn_ordering,
            policy.validate_gemini_turns,
            policy.validate_anthropic_turns,
            policy.allow_synthetic_tool_results,
        ),
        (
            SanitizeMode::Full,
            true,
            Some(ToolCallIdMode::Strict),
            true,
            true,
            false,
            true
        )
    );
}
