//! What each Claude model accepts: its identity, thinking modes, effort levels, sampling and replay
//! rules.

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::ThinkingReplayMode;
use std::collections::BTreeMap;

/// The API name of Anthropic's Messages API in JT's stored origins.
pub const ANTHROPIC_MESSAGES_API: &str = "anthropic-messages";

/// A Claude model as the request names it, with the canonical id a deployment may configure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClaudeModelRef<'a> {
    pub id: Option<&'a str>,
    pub canonical_model_id: Option<&'a str>,
    pub thinking_level_map: Option<&'a ThinkingLevelMap>,
}

impl<'a> ClaudeModelRef<'a> {
    pub fn new(id: &'a str) -> Self {
        Self {
            id: Some(id),
            canonical_model_id: None,
            thinking_level_map: None,
        }
    }
}

/// A thinking level a caller can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

/// Route-specific effort mappings. `None` disables a level; an absent entry uses the default
/// behavior for ordinary levels and does not enable an extended level.
pub type ThinkingLevelMap = BTreeMap<ThinkingLevel, Option<AnthropicEffort>>;

/// The levels a model catalog orders, from weakest to strongest.
const CATALOG_THINKING_LEVELS: [ThinkingLevel; 7] = [
    ThinkingLevel::Off,
    ThinkingLevel::Minimal,
    ThinkingLevel::Low,
    ThinkingLevel::Medium,
    ThinkingLevel::High,
    ThinkingLevel::Xhigh,
    ThinkingLevel::Max,
];

/// Anthropic's thinking effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnthropicEffort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl AnthropicEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

fn normalize_claude_model_id(model_id: Option<&str>) -> String {
    let normalized = model_id.unwrap_or_default().trim().to_lowercase();
    let unprefixed = normalized.strip_prefix("anthropic/").unwrap_or(&normalized);
    let mut out = String::with_capacity(unprefixed.len());
    let mut in_separator = false;
    for ch in unprefixed.chars() {
        if ch == '.' || ch == '_' || ch.is_whitespace() {
            if !in_separator {
                out.push('-');
                in_separator = true;
            }
        } else {
            out.push(ch);
            in_separator = false;
        }
    }
    out
}

/// Whether what follows a token ends it: the end, or a character other than a lowercase letter
/// or a digit.
fn ends_token(rest: &str) -> bool {
    rest.chars()
        .next()
        .is_none_or(|ch| !(ch.is_ascii_lowercase() || ch.is_ascii_digit()))
}

/// The id from the leftmost `token` that starts it or follows `-` and ends at a token boundary.
fn match_identity(normalized: &str, token: &str) -> Option<String> {
    normalized
        .match_indices(token)
        .find(|(index, _)| {
            (*index == 0 || normalized.as_bytes()[index - 1] == b'-')
                && ends_token(&normalized[index + token.len()..])
        })
        .map(|(index, _)| normalized[index..].to_string())
}

/// Whether `normalized` starts with `token` at a token boundary.
fn starts_with_token(normalized: &str, token: &str) -> bool {
    normalized.strip_prefix(token).is_some_and(ends_token)
}

fn matches_any(normalized: &str, tokens: &[&str]) -> bool {
    tokens
        .iter()
        .any(|token| match_identity(normalized, token).is_some())
}

/// The canonical normalized Claude model id of a model ref: the last path component's
/// `claude-...` id, else the whole normalized id.
pub fn resolve_claude_model_identity(model: ClaudeModelRef<'_>) -> String {
    let normalized = normalize_claude_model_id(model.canonical_model_id.or(model.id));
    // Routing namespaces can themselves start with "Claude"; only the final path component
    // identifies the backing model.
    let found = normalized.match_indices("claude-").find(|(index, _)| {
        let rest = &normalized[*index..];
        (*index == 0 || matches!(normalized.as_bytes()[index - 1], b'-' | b'/'))
            && rest.len() > "claude-".len()
            && !rest.contains('/')
    });
    match found {
        Some((index, _)) => normalized[index..].to_string(),
        None => normalized,
    }
}

/// Haiku 5.5, through direct ids, cloud ids, aliases or deployment metadata.
pub fn resolve_claude_haiku55_model_identity(model: ClaudeModelRef<'_>) -> Option<String> {
    let normalized = resolve_claude_model_identity(model);
    if normalized == "haiku" || normalized == "haiku-5-5" {
        return Some("claude-haiku-5-5".to_string());
    }
    starts_with_token(&normalized, "claude-haiku-5-5").then_some(normalized)
}

/// Fable 5, through direct ids, cloud ids or deployment metadata.
pub fn resolve_claude_fable5_model_identity(model: ClaudeModelRef<'_>) -> Option<String> {
    match_identity(&resolve_claude_model_identity(model), "claude-fable-5")
}

/// Mythos 5, through direct ids, cloud ids or deployment metadata.
pub fn resolve_claude_mythos5_model_identity(model: ClaudeModelRef<'_>) -> Option<String> {
    match_identity(&resolve_claude_model_identity(model), "claude-mythos-5")
}

/// Sonnet 5.5, without matching other Sonnet 5 generations.
pub fn resolve_claude_sonnet55_model_identity(model: ClaudeModelRef<'_>) -> Option<String> {
    let normalized = resolve_claude_model_identity(model);
    if normalized == "sonnet" || normalized == "sonnet-5-5" {
        return Some("claude-sonnet-5-5".to_string());
    }
    starts_with_token(&normalized, "claude-sonnet-5-5").then_some(normalized)
}

/// Sonnet 5, through aliases, direct ids, cloud ids or deployment metadata.
pub fn resolve_claude_sonnet5_model_identity(model: ClaudeModelRef<'_>) -> Option<String> {
    if let Some(identity) = resolve_claude_sonnet55_model_identity(model) {
        return Some(identity);
    }
    let normalized = resolve_claude_model_identity(model);
    if normalized == "sonnet-5" {
        return Some("claude-sonnet-5".to_string());
    }
    match_identity(&normalized, "claude-sonnet-5")
}

/// Opus 5.5, without matching other Opus 5 generations.
pub fn resolve_claude_opus55_model_identity(model: ClaudeModelRef<'_>) -> Option<String> {
    let normalized = resolve_claude_model_identity(model);
    if normalized == "opus" || normalized == "opus-5-5" {
        return Some("claude-opus-5-5".to_string());
    }
    starts_with_token(&normalized, "claude-opus-5-5").then_some(normalized)
}

/// Opus 5, through aliases, direct ids, cloud ids or deployment metadata.
pub fn resolve_claude_opus5_model_identity(model: ClaudeModelRef<'_>) -> Option<String> {
    if let Some(identity) = resolve_claude_opus55_model_identity(model) {
        return Some(identity);
    }
    let normalized = resolve_claude_model_identity(model);
    if normalized == "opus" || normalized == "opus-5" {
        return Some("claude-opus-5".to_string());
    }
    match_identity(&normalized, "claude-opus-5")
}

/// Fable and Mythos from 5.1, which check that replayed thinking still follows the same history.
fn is_prefix_bound_fable_or_mythos(identity: &str) -> bool {
    [
        "claude-fable-5-1",
        "claude-fable-5-2",
        "claude-mythos-5-1",
        "claude-mythos-5-2",
    ]
    .iter()
    .any(|model| starts_with_token(identity, model))
}

/// Opus 5.5, Sonnet 5.5, Haiku 5.5 and Fable and Mythos from 5.1 require append-only runtime
/// context.
pub fn binds_claude_thinking_prefix(model: ClaudeModelRef<'_>) -> bool {
    resolve_claude_haiku55_model_identity(model).is_some()
        || resolve_claude_opus55_model_identity(model).is_some()
        || resolve_claude_sonnet55_model_identity(model).is_some()
        || is_prefix_bound_fable_or_mythos(&resolve_claude_model_identity(model))
}

/// Whether the model requires adaptive thinking instead of manual budgets.
pub fn requires_claude_mandatory_adaptive_thinking(model: ClaudeModelRef<'_>) -> bool {
    resolve_claude_opus55_model_identity(model).is_some()
        || resolve_claude_fable5_model_identity(model).is_some()
        || resolve_claude_mythos5_model_identity(model).is_some()
        || match_identity(
            &resolve_claude_model_identity(model),
            "claude-mythos-preview",
        )
        .is_some()
}

/// Sonnet 5.5 replaces disabled thinking with between-tool progress updates.
pub fn requires_claude_between_tools_thinking(model: ClaudeModelRef<'_>) -> bool {
    resolve_claude_sonnet55_model_identity(model).is_some()
}

/// The Claude 5 family and the earlier models with adaptive thinking.
fn is_claude5_family(model: ClaudeModelRef<'_>) -> bool {
    resolve_claude_haiku55_model_identity(model).is_some()
        || resolve_claude_opus5_model_identity(model).is_some()
        || resolve_claude_sonnet5_model_identity(model).is_some()
}

/// Whether the model supports adaptive thinking.
pub fn supports_claude_adaptive_thinking(model: ClaudeModelRef<'_>) -> bool {
    is_claude5_family(model)
        || matches_any(
            &resolve_claude_model_identity(model),
            &[
                "claude-fable-5",
                "claude-mythos-5",
                "claude-mythos-preview",
                "claude-opus-4-6",
                "claude-opus-4-7",
                "claude-opus-4-8",
                "claude-sonnet-4-6",
            ],
        )
}

/// Whether the model has a native 1M-token context window.
pub fn supports_claude_1m_context(model: ClaudeModelRef<'_>) -> bool {
    supports_claude_adaptive_thinking(model)
}

/// Whether the model supports Anthropic's native fast mode.
pub fn supports_claude_fast_mode(model: ClaudeModelRef<'_>) -> bool {
    let identity = resolve_claude_model_identity(model);
    resolve_claude_opus5_model_identity(model).is_some()
        || starts_with_token(&identity, "claude-fable-5-2")
        || starts_with_token(&identity, "claude-mythos-5-2")
}

/// Whether the model supports native max effort.
pub fn supports_claude_native_max_effort(model: ClaudeModelRef<'_>) -> bool {
    is_claude5_family(model)
        || matches_any(
            &resolve_claude_model_identity(model),
            &[
                "claude-fable-5",
                "claude-mythos-5",
                "claude-opus-4-6",
                "claude-opus-4-7",
                "claude-opus-4-8",
                "claude-sonnet-4-6",
            ],
        )
}

/// Whether the model supports native xhigh effort.
pub fn supports_claude_native_xhigh_effort(model: ClaudeModelRef<'_>) -> bool {
    is_claude5_family(model)
        || matches_any(
            &resolve_claude_model_identity(model),
            &[
                "claude-fable-5",
                "claude-mythos-5",
                "claude-opus-4-7",
                "claude-opus-4-8",
            ],
        )
}

/// Whether the model rejects caller-selected sampling parameters.
pub fn requires_claude_default_sampling(model: ClaudeModelRef<'_>) -> bool {
    supports_claude_native_xhigh_effort(model)
        || match_identity(
            &resolve_claude_model_identity(model),
            "claude-mythos-preview",
        )
        .is_some()
}

/// Uses a route's published mapping when present; otherwise supplies the model's native
/// efforts above high, when it has max effort.
pub fn resolve_claude_native_thinking_level_map(
    model: ClaudeModelRef<'_>,
) -> Option<ThinkingLevelMap> {
    if let Some(mapping) = model.thinking_level_map {
        return Some(mapping.clone());
    }
    supports_claude_native_max_effort(model).then(|| {
        ThinkingLevelMap::from([
            (
                ThinkingLevel::Xhigh,
                supports_claude_native_xhigh_effort(model).then_some(AnthropicEffort::Xhigh),
            ),
            (ThinkingLevel::Max, Some(AnthropicEffort::Max)),
        ])
    })
}

/// Whether the model uses Fable 5's Messages contract.
pub fn uses_claude_fable5_messages_contract(model: ClaudeModelRef<'_>) -> bool {
    resolve_claude_fable5_model_identity(model).is_some()
}

/// Whether streamed output must wait for the terminal refusal decision.
pub fn uses_claude_streaming_refusal_contract(model: ClaudeModelRef<'_>) -> bool {
    resolve_claude_haiku55_model_identity(model).is_some()
        || resolve_claude_fable5_model_identity(model).is_some()
        || resolve_claude_mythos5_model_identity(model).is_some()
        || resolve_claude_opus5_model_identity(model).is_some()
        || resolve_claude_sonnet5_model_identity(model).is_some()
}

/// Whether omitted thinking defaults to adaptive mode.
pub fn defaults_claude_adaptive_thinking(model: ClaudeModelRef<'_>) -> bool {
    requires_claude_mandatory_adaptive_thinking(model) || is_claude5_family(model)
}

/// The thinking levels the model offers. A model without reasoning offers only `Off`, unless
/// its contract makes thinking mandatory.
pub fn supported_thinking_levels(model: ClaudeModelRef<'_>, reasoning: bool) -> Vec<ThinkingLevel> {
    if !reasoning && !requires_claude_mandatory_adaptive_thinking(model) {
        return vec![ThinkingLevel::Off];
    }
    let map = resolve_claude_native_thinking_level_map(model);
    CATALOG_THINKING_LEVELS
        .into_iter()
        .filter(|level| {
            let mapped = map.as_ref().and_then(|map| map.get(level));
            !matches!(
                (level, mapped),
                (_, Some(None)) | (ThinkingLevel::Xhigh | ThinkingLevel::Max, None)
            )
        })
        .collect()
}

/// Clamps a requested level to the closest one the model offers: explicit extended-level opt-outs walk
/// down first to avoid raising cost; other gaps prefer the next stronger level.
pub fn clamp_thinking_level(
    model: ClaudeModelRef<'_>,
    reasoning: bool,
    level: ThinkingLevel,
) -> ThinkingLevel {
    let available = supported_thinking_levels(model, reasoning);
    if available.contains(&level) {
        return level;
    }
    let first = available.first().copied().unwrap_or(ThinkingLevel::Off);
    let requested = level as usize;
    let map = resolve_claude_native_thinking_level_map(model);
    let lower_first = matches!(level, ThinkingLevel::Xhigh | ThinkingLevel::Max)
        && map.as_ref().and_then(|map| map.get(&level)) == Some(&None);
    let lower = CATALOG_THINKING_LEVELS[..requested].iter().rev();
    let upper = CATALOG_THINKING_LEVELS[requested..].iter();
    let candidates: Vec<ThinkingLevel> = if lower_first {
        lower.chain(upper).copied().collect()
    } else {
        upper.chain(lower).copied().collect()
    };
    candidates
        .into_iter()
        .find(|candidate| available.contains(candidate))
        .unwrap_or(first)
}

/// The model's default thinking level, for models whose profile names one.
fn default_thinking_level(model: ClaudeModelRef<'_>) -> Option<ThinkingLevel> {
    if resolve_claude_haiku55_model_identity(model).is_some()
        || resolve_claude_opus55_model_identity(model).is_some()
    {
        Some(ThinkingLevel::Medium)
    } else if resolve_claude_sonnet55_model_identity(model).is_some()
        || starts_with_token(&resolve_claude_model_identity(model), "claude-fable-5-2")
    {
        Some(ThinkingLevel::High)
    } else if resolve_claude_fable5_model_identity(model).is_some() {
        Some(ThinkingLevel::Medium)
    } else {
        None
    }
}

/// The provider-native effort for a requested level, or the model's default level.
pub fn resolve_anthropic_thinking_effort(
    model: ClaudeModelRef<'_>,
    reasoning: bool,
    level: Option<ThinkingLevel>,
) -> AnthropicEffort {
    let reasoning = reasoning || model.canonical_model_id.is_some();
    let resolved = level
        .or_else(|| default_thinking_level(model))
        .map(|level| clamp_thinking_level(model, reasoning, level));
    let map = resolve_claude_native_thinking_level_map(model);
    let mapped = resolved.and_then(|level| map.as_ref()?.get(&level).copied().flatten());
    if let Some(effort) = mapped {
        return effort;
    }
    match resolved {
        Some(ThinkingLevel::Off | ThinkingLevel::Minimal | ThinkingLevel::Low) => {
            AnthropicEffort::Low
        }
        Some(ThinkingLevel::Medium) => AnthropicEffort::Medium,
        Some(ThinkingLevel::Xhigh) if supports_claude_native_xhigh_effort(model) => {
            AnthropicEffort::Xhigh
        }
        Some(ThinkingLevel::Max) if supports_claude_native_max_effort(model) => {
            AnthropicEffort::Max
        }
        _ => AnthropicEffort::High,
    }
}

/// Anthropic's terminal reason as the contract's stop reason.
pub fn map_anthropic_stop_reason(reason: Option<&str>) -> Result<StopReason, String> {
    match reason {
        Some("end_turn" | "pause_turn" | "compaction" | "stop_sequence") => Ok(StopReason::Stop),
        Some("max_tokens" | "model_context_window_exceeded") => Ok(StopReason::Length),
        Some("tool_use") => Ok(StopReason::ToolUse),
        Some("refusal" | "sensitive") => Ok(StopReason::Error),
        other => Err(format!(
            "Unhandled stop reason: {}",
            other.unwrap_or("undefined")
        )),
    }
}

/// Removes unsupported trailing assistant prefills, keeping completed tool-use turns.
pub fn prepare_claude_no_prefill_request_context(model: ClaudeModelRef<'_>, context: &mut Context) {
    if resolve_claude_opus5_model_identity(model).is_none()
        && resolve_claude_sonnet5_model_identity(model).is_none()
        && resolve_claude_haiku55_model_identity(model).is_none()
    {
        return;
    }
    while let Some(Message::Assistant(message)) = context.messages.last() {
        if message
            .content
            .iter()
            .any(|block| matches!(block, AssistantBlock::ToolCall(_)))
        {
            break;
        }
        context.messages.pop();
    }
}

/// Drops sampling parameters the model rejects, and the service tier on Claude 5 models.
pub fn apply_claude_request_contract(
    params: &mut serde_json::Map<String, serde_json::Value>,
    model: ClaudeModelRef<'_>,
) {
    let opus5 = resolve_claude_opus5_model_identity(model).is_some();
    let sonnet5 = resolve_claude_sonnet5_model_identity(model).is_some();
    let haiku55 = resolve_claude_haiku55_model_identity(model).is_some();
    if !requires_claude_default_sampling(model) && !opus5 && !sonnet5 {
        return;
    }
    params.remove("temperature");
    params.remove("top_p");
    params.remove("top_k");
    if opus5 || sonnet5 || haiku55 {
        params.remove("service_tier");
    }
}

/// The model a reasoning block came from or goes to, for model-bound thinking replay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayModelRef<'a> {
    pub provider: Option<&'a str>,
    pub api: Option<&'a str>,
    pub model_id: Option<&'a str>,
    pub response_model_id: Option<&'a str>,
    pub canonical_model_id: Option<&'a str>,
}

fn normalize_api(api: Option<&str>) -> String {
    let normalized = api.unwrap_or_default().trim().to_lowercase();
    if normalized == "openclaw-anthropic-messages-transport" {
        ANTHROPIC_MESSAGES_API.to_string()
    } else {
        normalized
    }
}

fn has_concrete_response_model(model: ReplayModelRef<'_>) -> bool {
    // Deployment APIs may echo the requested alias. Only a different response model proves the
    // backing identity and overrides configured metadata.
    let response = normalize_claude_model_id(model.response_model_id);
    !response.is_empty() && response != normalize_claude_model_id(model.model_id)
}

fn replay_model_bound_identity(model: ReplayModelRef<'_>) -> Option<String> {
    if normalize_api(model.api) != ANTHROPIC_MESSAGES_API {
        return None;
    }
    let claude = if has_concrete_response_model(model) {
        ClaudeModelRef {
            id: model.response_model_id,
            canonical_model_id: None,
            thinking_level_map: None,
        }
    } else {
        ClaudeModelRef {
            id: model.model_id,
            canonical_model_id: model.canonical_model_id,
            thinking_level_map: None,
        }
    };
    if let Some(identity) = resolve_claude_haiku55_model_identity(claude) {
        return Some(format!("haiku:{identity}"));
    }
    if let Some(identity) = resolve_claude_fable5_model_identity(claude) {
        return Some(format!("fable:{identity}"));
    }
    if let Some(identity) = resolve_claude_mythos5_model_identity(claude) {
        return Some(format!("mythos:{identity}"));
    }
    if let Some(identity) = resolve_claude_opus5_model_identity(claude) {
        return Some(format!("opus:{identity}"));
    }
    resolve_claude_sonnet5_model_identity(claude).map(|identity| format!("sonnet:{identity}"))
}

/// Fable 5.2 and Mythos 5.2 read every other Claude model's thinking, and no other model reads
/// theirs (https://platform.claude.com/docs/en/build-with-claude/preserved-thinking).
/// Fable 5.1 reads every earlier Claude generation except Sonnet 5.5 and Haiku; Sonnet 5.5 reads
/// Sonnet 5 and pre-Claude-5 thinking; no other cross-identity move is known to work.
fn reads_prior_claude_thinking(target: Option<&str>, source: Option<&str>) -> bool {
    let Some(target) = target else {
        return false;
    };
    let reads_all = |identity: &str| {
        starts_with_token(identity, "fable:claude-fable-5-2")
            || starts_with_token(identity, "mythos:claude-mythos-5-2")
    };
    if reads_all(target) {
        return true;
    }
    if source.is_some_and(reads_all) {
        return false;
    }
    if starts_with_token(target, "fable:claude-fable-5-1") {
        return source.is_none_or(|source| {
            !starts_with_token(source, "sonnet:claude-sonnet-5-5") && !source.starts_with("haiku:")
        });
    }
    if starts_with_token(target, "sonnet:claude-sonnet-5-5") {
        return source.is_none_or(|source| source.starts_with("sonnet:"));
    }
    false
}

fn is_claude_replay_source(model: ReplayModelRef<'_>) -> bool {
    let model_id = if has_concrete_response_model(model) {
        model.response_model_id
    } else {
        model.model_id
    };
    let normalized = normalize_claude_model_id(model_id);
    normalized
        .match_indices("claude-")
        .any(|(index, _)| index == 0 || matches!(normalized.as_bytes()[index - 1], b'-' | b'/'))
}

/// How a target Claude model reads thinking a source model produced.
pub fn resolve_model_bound_thinking_replay_mode(
    source: ReplayModelRef<'_>,
    target: ReplayModelRef<'_>,
) -> ThinkingReplayMode {
    let source_api = normalize_api(source.api);
    let target_api = normalize_api(target.api);
    let source_identity = replay_model_bound_identity(source);
    let target_identity = replay_model_bound_identity(target);
    let same_route = source.provider.unwrap_or_default().trim().to_lowercase()
        == target.provider.unwrap_or_default().trim().to_lowercase()
        && source_api == target_api
        && normalize_claude_model_id(source.model_id) == normalize_claude_model_id(target.model_id);
    if source_identity.is_none() && target_identity.is_none() {
        return ThinkingReplayMode::Default;
    }
    if source_api == target_api
        && reads_prior_claude_thinking(target_identity.as_deref(), source_identity.as_deref())
        && is_claude_replay_source(source)
    {
        return ThinkingReplayMode::Preserve;
    }
    if source_identity.is_none()
        && !has_concrete_response_model(source)
        && target_identity.is_some()
        && same_route
    {
        return ThinkingReplayMode::Preserve;
    }
    if source_api == target_api && source_identity == target_identity {
        ThinkingReplayMode::Preserve
    } else {
        ThinkingReplayMode::Drop
    }
}

#[cfg(test)]
#[path = "model_contract_tests.rs"]
mod tests;
