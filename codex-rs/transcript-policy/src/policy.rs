//! The replay policy for a provider and model: the provider's own, else the transport's fallback,
//! merged over the default.

use std::sync::LazyLock;

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_anthropic::model_contract::binds_claude_thinking_prefix;
use codex_anthropic::model_contract::resolve_claude_model_identity;
use codex_anthropic::model_contract::resolve_claude_opus5_model_identity;
use regex_lite::Regex;

pub const OPENAI_COMPLETIONS_API: &str = "openai-completions";
pub const ANTHROPIC_MESSAGES_API: &str = "anthropic-messages";
pub const OLLAMA_API: &str = "ollama";

/// How tool-call ids are made acceptable to the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallIdMode {
    /// Letters and digits only.
    Strict,
    /// Letters and digits, nine of them (Mistral).
    Strict9,
}

/// What content sanitizing covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SanitizeMode {
    Full,
    ImagesOnly,
}

/// Which thought signatures may be replayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThoughtSignatureSanitizing {
    pub allow_base64_only: bool,
    pub include_camel_case: bool,
}

/// The replay policy applied to a conversation before it is sent (`TranscriptPolicy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptPolicy {
    pub sanitize_mode: SanitizeMode,
    pub sanitize_tool_call_ids: bool,
    pub tool_call_id_mode: Option<ToolCallIdMode>,
    /// Repeated ids become OpenAI-style `call_` ids.
    pub openai_duplicate_ids: bool,
    pub preserve_native_anthropic_tool_use_ids: bool,
    pub repair_tool_use_result_pairing: bool,
    pub preserve_signatures: bool,
    pub append_only_runtime_context: bool,
    pub sanitize_thought_signatures: Option<ThoughtSignatureSanitizing>,
    pub drop_thinking_blocks: bool,
    pub drop_reasoning_from_history: bool,
    pub apply_google_turn_ordering: bool,
    pub validate_gemini_turns: bool,
    pub validate_anthropic_turns: bool,
    pub allow_synthetic_tool_results: bool,
}

impl Default for TranscriptPolicy {
    fn default() -> Self {
        Self {
            sanitize_mode: SanitizeMode::ImagesOnly,
            sanitize_tool_call_ids: false,
            tool_call_id_mode: None,
            openai_duplicate_ids: false,
            preserve_native_anthropic_tool_use_ids: false,
            repair_tool_use_result_pairing: true,
            preserve_signatures: false,
            append_only_runtime_context: false,
            sanitize_thought_signatures: None,
            drop_thinking_blocks: false,
            drop_reasoning_from_history: false,
            apply_google_turn_ordering: false,
            validate_gemini_turns: false,
            validate_anthropic_turns: false,
            allow_synthetic_tool_results: false,
        }
    }
}

/// A provider's policy: only what it sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ReplayPolicy {
    sanitize_mode: Option<SanitizeMode>,
    sanitize_tool_call_ids: Option<bool>,
    tool_call_id_mode: Option<ToolCallIdMode>,
    openai_duplicate_ids: bool,
    preserve_native_anthropic_tool_use_ids: Option<bool>,
    repair_tool_use_result_pairing: Option<bool>,
    preserve_signatures: Option<bool>,
    append_only_runtime_context: Option<bool>,
    sanitize_thought_signatures: Option<ThoughtSignatureSanitizing>,
    drop_thinking_blocks: Option<bool>,
    drop_reasoning_from_history: Option<bool>,
    apply_assistant_first_ordering_fix: Option<bool>,
    validate_gemini_turns: Option<bool>,
    validate_anthropic_turns: Option<bool>,
    allow_synthetic_tool_results: Option<bool>,
}

/// The model a policy is resolved for.
#[derive(Debug, Clone, Copy)]
pub struct PolicyModel<'a> {
    pub provider: &'a str,
    pub api: &'a str,
    pub model_id: &'a str,
    pub reasoning: bool,
    /// The model's flags turn reasoning effort off.
    pub disables_reasoning_effort: bool,
    pub claude: ClaudeModelRef<'a>,
}

fn is_anthropic_api(api: &str) -> bool {
    api == ANTHROPIC_MESSAGES_API || api == "bedrock-converse-stream"
}

fn is_openai_responses_api(api: &str) -> bool {
    matches!(
        api,
        "openai-responses" | "openai-chatgpt-responses" | "azure-openai-responses"
    )
}

/// Models whose reasoning must be replayed as `reasoning_content`.
fn requires_reasoning_content_replay(model_id: &str) -> bool {
    const MODELS: [&str; 15] = [
        "kimi-for-coding",
        "kimi-k2.5",
        "kimi-k2.6",
        "kimi-k2.7-code",
        "kimi-k2.7-code-highspeed",
        "kimi-k3",
        "kimi-k2-thinking",
        "kimi-k2-thinking-turbo",
        "mimo-v2-pro",
        "mimo-v2-omni",
        "mimo-v2.5",
        "mimo-v2.5-pro",
        "mimo-v2.6-flash",
        "mimo-v2.6-pro",
        "mimo-v2.6-pro-ultraspeed",
    ];
    let normalized = model_id.trim().to_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let last = normalized
        .split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or(&normalized)
        .to_string();
    let mut candidates = vec![last.clone()];
    let colon_parts: Vec<&str> = last.split(':').filter(|part| !part.is_empty()).collect();
    if colon_parts.len() > 1 {
        candidates.push(colon_parts[0].to_string());
        candidates.push(colon_parts[colon_parts.len() - 1].to_string());
    }
    candidates
        .iter()
        .any(|candidate| MODELS.contains(&candidate.as_str()))
}

/// Older Claude models do not take replayed thinking.
fn should_drop_claude_thinking_blocks(claude: ClaudeModelRef<'_>) -> bool {
    static PRESERVING: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r"(?:^|-)claude-(?:fable-5|mythos-(?:5|preview)|opus-4-(?:5|6|7|8)|sonnet-(?:5|4-6))(?:$|[^a-z0-9])",
        )
        .ok()
    });
    let canonical = resolve_claude_model_identity(claude);
    let opus_5 = resolve_claude_opus5_model_identity(claude).is_some();
    let is_claude = canonical.starts_with("claude-") || opus_5;
    let preserves = binds_claude_thinking_prefix(claude)
        || opus_5
        || PRESERVING
            .as_ref()
            .is_some_and(|preserving| preserving.is_match(&canonical));
    is_claude && !preserves
}

/// The policy of OpenAI-compatible APIs.
fn openai_compatible(
    api: &str,
    sanitize_tool_call_ids: bool,
    openai_duplicate_ids: bool,
    drop_reasoning_from_history: bool,
) -> Option<ReplayPolicy> {
    if api != OPENAI_COMPLETIONS_API && !is_openai_responses_api(api) {
        return None;
    }
    let completions = api == OPENAI_COMPLETIONS_API;
    Some(ReplayPolicy {
        sanitize_tool_call_ids: sanitize_tool_call_ids.then_some(true),
        tool_call_id_mode: sanitize_tool_call_ids.then_some(ToolCallIdMode::Strict),
        openai_duplicate_ids: sanitize_tool_call_ids && openai_duplicate_ids,
        allow_synthetic_tool_results: is_openai_responses_api(api).then_some(true),
        apply_assistant_first_ordering_fix: Some(completions),
        validate_gemini_turns: Some(completions),
        validate_anthropic_turns: Some(completions),
        drop_reasoning_from_history: (completions && drop_reasoning_from_history).then_some(true),
        ..ReplayPolicy::default()
    })
}

/// The policy of providers that pass Gemini models through: turns stay as they are, and Gemini's
/// thought signatures are sanitized.
fn passthrough_gemini(model_id: &str) -> ReplayPolicy {
    ReplayPolicy {
        apply_assistant_first_ordering_fix: Some(false),
        validate_gemini_turns: Some(false),
        validate_anthropic_turns: Some(false),
        sanitize_thought_signatures: model_id.to_lowercase().contains("gemini").then_some(
            ThoughtSignatureSanitizing {
                allow_base64_only: true,
                include_camel_case: true,
            },
        ),
        ..ReplayPolicy::default()
    }
}

/// Strict Anthropic replay that keeps native ids.
fn native_anthropic(claude: ClaudeModelRef<'_>) -> ReplayPolicy {
    ReplayPolicy {
        sanitize_mode: Some(SanitizeMode::Full),
        sanitize_tool_call_ids: Some(true),
        tool_call_id_mode: Some(ToolCallIdMode::Strict),
        preserve_native_anthropic_tool_use_ids: Some(true),
        preserve_signatures: Some(true),
        append_only_runtime_context: Some(binds_claude_thinking_prefix(claude)),
        repair_tool_use_result_pairing: Some(true),
        validate_anthropic_turns: Some(true),
        allow_synthetic_tool_results: Some(true),
        drop_thinking_blocks: should_drop_claude_thinking_blocks(claude).then_some(true),
        ..ReplayPolicy::default()
    }
}

/// The transport's fallback policy, for providers without a policy of their own.
fn transport_fallback(model: &PolicyModel<'_>) -> Option<ReplayPolicy> {
    let api = model.api;
    let anthropic = is_anthropic_api(api);
    let completions = api == OPENAI_COMPLETIONS_API;
    let openai_ids = completions || is_openai_responses_api(api);
    if !anthropic && !openai_ids {
        return None;
    }
    let claude_responses =
        is_openai_responses_api(api) && model_id_names_claude(&model.model_id.to_lowercase());
    Some(ReplayPolicy {
        sanitize_mode: anthropic.then_some(SanitizeMode::Full),
        sanitize_tool_call_ids: (anthropic || openai_ids).then_some(true),
        tool_call_id_mode: (anthropic || openai_ids).then_some(ToolCallIdMode::Strict),
        preserve_signatures: anthropic.then_some(true),
        append_only_runtime_context: anthropic.then(|| binds_claude_thinking_prefix(model.claude)),
        drop_thinking_blocks: (anthropic
            && (should_drop_claude_thinking_blocks(model.claude)
                || model.disables_reasoning_effort))
            .then_some(true),
        drop_reasoning_from_history: completions
            .then(|| !(model.reasoning || requires_reasoning_content_replay(model.model_id))),
        apply_assistant_first_ordering_fix: completions.then_some(true),
        validate_gemini_turns: completions.then_some(true),
        validate_anthropic_turns: (anthropic || completions || claude_responses).then_some(true),
        allow_synthetic_tool_results: (anthropic || is_openai_responses_api(api)).then_some(true),
        ..ReplayPolicy::default()
    })
}

fn model_id_names_claude(model_id: &str) -> bool {
    static CLAUDE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?:^|[./:_-])claude(?:$|[./:_-])").ok());
    CLAUDE
        .as_ref()
        .is_some_and(|claude| claude.is_match(model_id))
}

/// The provider's own policy, if it has a replay hook: `Some(None)` is a hook that sets nothing
/// for this model.
fn provider_policy(model: &PolicyModel<'_>) -> Option<Option<ReplayPolicy>> {
    let api = model.api;
    Some(match model.provider.trim().to_lowercase().as_str() {
        "baseten" | "deepseek" | "featherless" | "gmi" | "longcat" | "novita" | "sglang"
        | "xiaomi" | "xiaomi-token-plan" | "zai" => openai_compatible(api, true, false, false),
        "arcee" | "fireworks" | "fireworks-ai" | "meta" | "xai" => {
            openai_compatible(api, true, false, true)
        }
        "openai" => Some(ReplayPolicy {
            sanitize_tool_call_ids: Some(api == OPENAI_COMPLETIONS_API),
            tool_call_id_mode: (api == OPENAI_COMPLETIONS_API).then_some(ToolCallIdMode::Strict),
            allow_synthetic_tool_results: is_openai_responses_api(api).then_some(true),
            append_only_runtime_context: is_openai_responses_api(api).then_some(true),
            ..ReplayPolicy::default()
        }),
        "openrouter" => {
            let mut policy = passthrough_gemini(model.model_id);
            let normalized = model.model_id.trim().to_lowercase();
            let family = normalized
                .strip_prefix("openrouter/")
                .unwrap_or(&normalized);
            let family = family.strip_prefix('~').unwrap_or(family);
            if [
                "mistralai/",
                "mistral/",
                "mistral-",
                "codestral-",
                "devstral-",
                "ministral-",
                "mixtral-",
                "pixtral-",
                "voxtral-",
            ]
            .iter()
            .any(|prefix| family.starts_with(prefix))
            {
                policy.sanitize_tool_call_ids = Some(true);
                policy.tool_call_id_mode = Some(ToolCallIdMode::Strict9);
            }
            Some(policy)
        }
        "clawrouter" if api == ANTHROPIC_MESSAGES_API => Some(native_anthropic(model.claude)),
        "clawrouter" => openai_compatible(api, true, false, false),
        "minimax" if is_anthropic_api(api) => Some(ReplayPolicy {
            preserve_native_anthropic_tool_use_ids: None,
            ..native_anthropic(model.claude)
        }),
        "minimax" => openai_compatible(api, true, false, true),
        "deepinfra" | "kilocode" | "opencode" | "opencode-go" => {
            Some(passthrough_gemini(model.model_id))
        }
        "mistral" => Some(ReplayPolicy {
            sanitize_tool_call_ids: Some(true),
            tool_call_id_mode: Some(ToolCallIdMode::Strict9),
            ..ReplayPolicy::default()
        }),
        "moonshot" => openai_compatible(api, api == OPENAI_COMPLETIONS_API, true, false),
        "anthropic" | "anthropic-vertex" => Some(native_anthropic(model.claude)),
        // Ollama's native chat keeps its own tool-call ids.
        "ollama" | "ollama-cloud" if api == OLLAMA_API => {
            openai_compatible(OPENAI_COMPLETIONS_API, false, false, true)
        }
        "ollama" | "ollama-cloud" => openai_compatible(api, true, false, true),
        "kimi" => Some(ReplayPolicy {
            preserve_signatures: Some(false),
            ..ReplayPolicy::default()
        }),
        // Gemini's own replay family.
        "google" | "google-vertex" | "google-gemini-cli" => Some(ReplayPolicy {
            sanitize_mode: Some(SanitizeMode::Full),
            sanitize_tool_call_ids: Some(true),
            tool_call_id_mode: Some(ToolCallIdMode::Strict),
            append_only_runtime_context: Some(false),
            sanitize_thought_signatures: Some(ThoughtSignatureSanitizing {
                allow_base64_only: true,
                include_camel_case: true,
            }),
            repair_tool_use_result_pairing: Some(true),
            apply_assistant_first_ordering_fix: Some(true),
            validate_gemini_turns: Some(true),
            validate_anthropic_turns: Some(false),
            allow_synthetic_tool_results: Some(true),
            ..ReplayPolicy::default()
        }),
        // Radius replays the transcript as it was recorded.
        "radius" => Some(ReplayPolicy {
            sanitize_tool_call_ids: Some(false),
            preserve_signatures: Some(true),
            append_only_runtime_context: Some(true),
            drop_thinking_blocks: Some(false),
            drop_reasoning_from_history: Some(false),
            ..ReplayPolicy::default()
        }),
        _ => return None,
    })
}

/// The default policy with `policy` over it.
fn merge(policy: Option<ReplayPolicy>) -> TranscriptPolicy {
    let mut merged = TranscriptPolicy::default();
    let Some(policy) = policy else {
        return merged;
    };
    if let Some(mode) = policy.sanitize_mode {
        merged.sanitize_mode = mode;
    }
    if policy.tool_call_id_mode.is_some() {
        merged.tool_call_id_mode = policy.tool_call_id_mode;
    }
    if policy.openai_duplicate_ids {
        merged.openai_duplicate_ids = true;
    }
    if policy.sanitize_thought_signatures.is_some() {
        merged.sanitize_thought_signatures = policy.sanitize_thought_signatures;
    }
    if let Some(fix) = policy.apply_assistant_first_ordering_fix {
        merged.apply_google_turn_ordering = fix;
    }
    let flags = [
        (
            &mut merged.sanitize_tool_call_ids,
            policy.sanitize_tool_call_ids,
        ),
        (
            &mut merged.preserve_native_anthropic_tool_use_ids,
            policy.preserve_native_anthropic_tool_use_ids,
        ),
        (
            &mut merged.repair_tool_use_result_pairing,
            policy.repair_tool_use_result_pairing,
        ),
        (&mut merged.preserve_signatures, policy.preserve_signatures),
        (
            &mut merged.append_only_runtime_context,
            policy.append_only_runtime_context,
        ),
        (
            &mut merged.drop_thinking_blocks,
            policy.drop_thinking_blocks,
        ),
        (
            &mut merged.drop_reasoning_from_history,
            policy.drop_reasoning_from_history,
        ),
        (
            &mut merged.validate_gemini_turns,
            policy.validate_gemini_turns,
        ),
        (
            &mut merged.validate_anthropic_turns,
            policy.validate_anthropic_turns,
        ),
        (
            &mut merged.allow_synthetic_tool_results,
            policy.allow_synthetic_tool_results,
        ),
    ];
    for (field, value) in flags {
        if let Some(value) = value {
            *field = value;
        }
    }
    merged
}

/// The policy for `model`.
pub fn resolve_transcript_policy(model: &PolicyModel<'_>) -> TranscriptPolicy {
    match provider_policy(model) {
        Some(policy) => merge(policy),
        None => merge(transport_fallback(model)),
    }
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
