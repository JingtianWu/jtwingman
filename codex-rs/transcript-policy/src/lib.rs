//! Transcript hygiene before replay: the policy a provider's history is sent under and the
//! sanitizing it asks for, for the contract adapters (Anthropic Messages and Chat Completions).

mod content;
mod pairing;
pub mod policy;
#[cfg(test)]
mod test_support;
mod thinking;
mod tool_call_ids;
mod tool_inputs;
mod turns;

#[cfg(test)]
#[path = "replay_tests.rs"]
mod replay_tests;

use codex_protocol::conversation::Message;

pub use policy::PolicyModel;
pub use policy::TranscriptPolicy;
pub use policy::resolve_transcript_policy;

use crate::policy::ANTHROPIC_MESSAGES_API;

/// Providers whose thinking is signed and must replay unchanged.
fn requires_signed_thinking(provider: &str) -> bool {
    matches!(
        provider.trim().to_lowercase().as_str(),
        "anthropic" | "amazon-bedrock" | "anthropic-vertex"
    )
}

/// What sanitizing needs to know about the request.
pub struct HistoryContext<'a> {
    pub provider: &'a str,
    pub api: &'a str,
    /// The tools the request offers.
    pub tool_names: &'a [String],
}

/// Sanitizes `messages` as `policy` asks, then validates the turn order.
pub fn sanitize_history(
    messages: &mut Vec<Message>,
    policy: &TranscriptPolicy,
    context: &HistoryContext<'_>,
) {
    let anthropic = context.api == ANTHROPIC_MESSAGES_API;
    let signed_thinking = requires_signed_thinking(context.provider);
    // Thinking the provider signed stays as it is.
    let provider_owned_thinking = anthropic
        && policy.validate_anthropic_turns
        && (policy.preserve_signatures || signed_thinking)
        && !policy.drop_thinking_blocks;
    let allowed = tool_inputs::allowed_names(context.tool_names);

    content::normalize_replay_content(messages);
    content::sanitize_content(
        messages,
        policy.preserve_signatures,
        policy.sanitize_thought_signatures,
    );
    let preserve_latest = thinking::preserve_latest_assistant_thinking(messages);
    if signed_thinking || policy.preserve_signatures {
        thinking::strip_invalid_thinking_signatures(messages, preserve_latest);
    }
    if policy.drop_reasoning_from_history {
        thinking::drop_reasoning_from_history(messages);
    }
    if policy.drop_thinking_blocks {
        thinking::drop_thinking_blocks(messages);
    }
    tool_inputs::sanitize_tool_call_inputs(messages, allowed.as_ref(), provider_owned_thinking);
    if policy.repair_tool_use_result_pairing {
        pairing::repair_pairing(messages);
    }
    if policy.sanitize_tool_call_ids
        && let Some(mode) = policy.tool_call_id_mode
    {
        tool_call_ids::sanitize_tool_call_ids(
            messages,
            &tool_call_ids::IdOptions {
                mode,
                preserve_native_anthropic: policy.preserve_native_anthropic_tool_use_ids,
                openai_duplicates: policy.openai_duplicate_ids,
                preserve_replay_safe_thinking: provider_owned_thinking,
                allowed: allowed.as_ref(),
            },
        );
    }
    content::strip_tool_result_details(messages);
    if policy.apply_google_turn_ordering {
        turns::assistant_first_ordering(messages);
    }
    if policy.validate_gemini_turns {
        turns::validate_gemini_turns(messages);
    }
    if policy.validate_anthropic_turns {
        // Prefix-bound Anthropic replay keeps consecutive user turns apart.
        let merge_users = !(policy.append_only_runtime_context && anthropic);
        turns::validate_anthropic_turns(messages, merge_users);
    }
}
