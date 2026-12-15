//! The model a Converse request names, and the Claude and prompt-cache rules Bedrock applies to it.

use std::collections::BTreeMap;

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_anthropic::model_contract::requires_claude_mandatory_adaptive_thinking;
use codex_anthropic::model_contract::resolve_claude_fable5_model_identity;
use codex_anthropic::model_contract::resolve_claude_model_identity;
use codex_anthropic::model_contract::resolve_claude_mythos5_model_identity;
use codex_anthropic::model_contract::resolve_claude_opus5_model_identity;
use codex_anthropic::model_contract::resolve_claude_sonnet5_model_identity;
use codex_anthropic::model_contract::supports_claude_adaptive_thinking;
use codex_anthropic::model_contract::supports_claude_native_xhigh_effort;
use codex_protocol::openai_models::InputModality;

/// A Bedrock model as a request needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct BedrockModel {
    pub provider: String,
    pub api: String,
    /// A foundation model id, an inference profile id or an ARN.
    pub id: String,
    pub name: String,
    /// The Claude model behind an inference profile.
    pub canonical_model_id: Option<String>,
    pub reasoning: bool,
    pub input: Vec<InputModality>,
    pub max_tokens: u64,
    /// The route's value for each thinking level; `None` turns a level off.
    pub thinking_level_map: BTreeMap<String, Option<String>>,
    pub region: String,
    /// The runtime endpoint, such as `https://bedrock-runtime.us-east-1.amazonaws.com`.
    pub base_url: String,
}

impl BedrockModel {
    pub fn claude(&self) -> ClaudeModelRef<'_> {
        ClaudeModelRef {
            id: Some(&self.id),
            canonical_model_id: self.canonical_model_id.as_deref(),
            thinking_level_map: None,
        }
    }

    pub fn takes_images(&self) -> bool {
        self.input.contains(&InputModality::Image)
    }
}

fn normalize(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut separator = false;
    for ch in value.trim().to_lowercase().chars() {
        if ch.is_whitespace() || matches!(ch, '_' | '.' | ':') {
            if !separator {
                out.push('-');
                separator = true;
            }
        } else {
            out.push(ch);
            separator = false;
        }
    }
    out
}

/// The Claude model a profile's display name names.
pub fn claude_id_from_profile_name(name: &str) -> Option<String> {
    let normalized = normalize(name);
    if !normalized.contains("claude") {
        return None;
    }
    const FAMILIES: [&str; 14] = [
        "fable-5-2",
        "fable-5-1",
        "mythos-5-2",
        "opus-5-5",
        "sonnet-5-5",
        "fable-5",
        "mythos-5",
        "mythos-preview",
        "opus-5",
        "opus-4-6",
        "opus-4-7",
        "opus-4-8",
        "sonnet-5",
        "sonnet-4-6",
    ];
    normalized.match_indices(|_| true).find_map(|(index, _)| {
        let rest = &normalized[index..];
        FAMILIES.iter().find_map(|family| {
            let after = rest.strip_prefix(family)?;
            (after.is_empty() || after.starts_with('-')).then(|| format!("claude-{family}"))
        })
    })
}

fn is_mythos_preview(id: &str) -> bool {
    let normalized = normalize(id);
    normalized
        .match_indices("claude-mythos-preview")
        .any(|(index, _)| {
            (index == 0 || normalized.as_bytes()[index - 1] == b'-')
                && normalized[index + "claude-mythos-preview".len()..]
                    .chars()
                    .next()
                    .is_none_or(|ch| !(ch.is_ascii_lowercase() || ch.is_ascii_digit()))
        })
}

fn by_profile_name(model: &BedrockModel, check: impl Fn(ClaudeModelRef<'_>) -> bool) -> bool {
    claude_id_from_profile_name(&model.name).is_some_and(|id| check(ClaudeModelRef::new(&id)))
}

pub fn uses_fable5_contract(model: &BedrockModel) -> bool {
    resolve_claude_fable5_model_identity(model.claude()).is_some()
}

pub fn uses_opus5_contract(model: &BedrockModel) -> bool {
    resolve_claude_opus5_model_identity(model.claude()).is_some()
}

pub fn uses_sonnet5_contract(model: &BedrockModel) -> bool {
    resolve_claude_sonnet5_model_identity(model.claude()).is_some()
}

/// Claude 5 classifiers may refuse after partial output.
pub fn uses_streaming_refusal_contract(model: &BedrockModel) -> bool {
    uses_fable5_contract(model)
        || resolve_claude_mythos5_model_identity(model.claude()).is_some()
        || uses_opus5_contract(model)
        || uses_sonnet5_contract(model)
}

/// Adaptive Claude thinking, through the id, a profile's name or Mythos Preview.
pub fn supports_adaptive_thinking(model: &BedrockModel) -> bool {
    supports_claude_adaptive_thinking(model.claude())
        || by_profile_name(model, supports_claude_adaptive_thinking)
        || is_mythos_preview(&resolve_claude_model_identity(model.claude()))
}

pub fn requires_mandatory_adaptive_thinking(model: &BedrockModel) -> bool {
    requires_claude_mandatory_adaptive_thinking(model.claude())
        || by_profile_name(model, requires_claude_mandatory_adaptive_thinking)
        || is_mythos_preview(&resolve_claude_model_identity(model.claude()))
        || uses_sonnet5_contract(model)
        || by_profile_name(model, |model| {
            resolve_claude_sonnet5_model_identity(model).is_some()
        })
}

pub fn supports_native_xhigh_effort(model: &BedrockModel) -> bool {
    supports_claude_native_xhigh_effort(model.claude())
        || by_profile_name(model, supports_claude_native_xhigh_effort)
}

/// An Anthropic Claude model, by its id or its name.
pub fn is_anthropic_claude(model: &BedrockModel) -> bool {
    if resolve_claude_model_identity(model.claude()).starts_with("claude-") {
        return true;
    }
    let id = model.id.to_lowercase();
    let name = model.name.to_lowercase();
    id.contains("anthropic.claude")
        || id.contains("anthropic/claude")
        || name.contains("anthropic.claude")
        || name.contains("anthropic/claude")
        || name.contains("claude")
}

/// The region in a Bedrock ARN.
pub fn arn_region(model_id: &str) -> Option<&str> {
    let rest = model_id.strip_prefix("arn:aws")?;
    let rest = match rest.strip_prefix('-') {
        Some(partition) => partition.split_once(':')?.1,
        None => rest.strip_prefix(':')?,
    };
    let region = rest.strip_prefix("bedrock:")?.split(':').next()?;
    (!region.is_empty()
        && region
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'))
    .then_some(region)
}

/// GovCloud, by region or model id.
pub fn is_gov_cloud(model: &BedrockModel) -> bool {
    let id = model.id.to_lowercase();
    model.region.to_lowercase().starts_with("us-gov-")
        || id.starts_with("us-gov.")
        || id.starts_with("arn:aws-us-gov:")
}

/// Which prompt-cache checkpoints the model takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CachePolicy {
    Nova,
    Claude,
}

/// The foundation model behind a foundation-model or system profile id.
fn unwrapped_model_id(model_id: &str) -> String {
    let lower = model_id.trim().to_lowercase();
    let unarned = if lower.starts_with("arn:aws") {
        [":foundation-model/", ":inference-profile/"]
            .iter()
            .find_map(|marker| lower.split_once(marker).map(|(_, rest)| rest.to_string()))
            .unwrap_or_else(|| lower.clone())
    } else {
        lower
    };
    for prefix in ["us.", "eu.", "apac.", "jp.", "global."] {
        if let Some(rest) = unarned.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    unarned
}

/// Claude models whose Bedrock routes take prompt caching; `AWS_BEDROCK_FORCE_CACHE=1` opts other
/// models in.
fn supports_claude_prompt_caching(model_id: &str, name: &str) -> bool {
    let candidates: Vec<String> = [model_id, name]
        .iter()
        .filter(|value| !value.is_empty())
        .flat_map(|value| {
            let lower = value.to_lowercase();
            [lower.clone(), normalize(&lower)]
        })
        .collect();
    if !candidates
        .iter()
        .any(|candidate| candidate.contains("claude"))
    {
        return std::env::var("AWS_BEDROCK_FORCE_CACHE").is_ok_and(|value| value == "1");
    }
    candidates.iter().any(|candidate| {
        candidate.contains("-4-")
            || [
                "claude-fable-5",
                "claude-mythos-5",
                "claude-opus-5",
                "claude-sonnet-5",
                "claude-3-7-sonnet",
                "claude-3-5-haiku",
            ]
            .iter()
            .any(|family| candidate.contains(family))
    })
}

pub fn cache_policy(model: &BedrockModel) -> Option<CachePolicy> {
    let unwrapped = unwrapped_model_id(&model.id);
    if matches!(
        unwrapped.as_str(),
        "amazon.nova-micro-v1:0"
            | "amazon.nova-lite-v1:0"
            | "amazon.nova-pro-v1:0"
            | "amazon.nova-premier-v1:0"
            | "amazon.nova-2-lite-v1:0"
    ) {
        return Some(CachePolicy::Nova);
    }
    (supports_claude_prompt_caching(&model.id, &model.name)
        || supports_claude_prompt_caching(
            &resolve_claude_model_identity(model.claude()),
            &model.name,
        ))
    .then_some(CachePolicy::Claude)
}

#[cfg(test)]
#[path = "model_tests.rs"]
pub(crate) mod tests;
