//! Microsoft Foundry: the user's resource endpoint and deployments, each a model at its own API
//! (Responses, Chat Completions, or Claude's Messages at `/anthropic`), with the request flags and
//! limits its base model takes.

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_anthropic::model_contract::resolve_claude_fable5_model_identity;
use codex_anthropic::model_contract::supports_claude_adaptive_thinking;
use codex_anthropic::model_contract::supports_claude_native_xhigh_effort;
use codex_model_provider_info::registry::RegistryModel;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

pub const MICROSOFT_FOUNDRY_PROVIDER_ID: &str = "microsoft-foundry";
/// The key an Entra ID credential keeps in place of an API key: requests take a token from
/// the Azure CLI.
pub const ENTRA_ID_KEY: &str = "__entra_id_dynamic__";
/// The credential's metadata: the resource endpoint, its deployments as JSON, and the account
/// an Entra ID token is for.
pub const ENDPOINT_METADATA: &str = "endpoint";
pub const DEPLOYMENTS_METADATA: &str = "deployments";
/// The deployment chosen when connecting, listed first.
pub const MODEL_ID_METADATA: &str = "modelId";
pub const AUTH_METHOD_METADATA: &str = "authMethod";
pub const SUBSCRIPTION_METADATA: &str = "subscriptionId";
pub const TENANT_METADATA: &str = "tenantId";

pub const CHAT_COMPLETIONS_API: &str = "openai-completions";
pub const RESPONSES_API: &str = "openai-responses";
pub const ANTHROPIC_MESSAGES_API: &str = "anthropic-messages";

/// A deployment on the user's resource: its name, the model behind it, and the API it is
/// called through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Deployment {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
}

fn lower(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
}

/// The model name, else the deployment name.
pub fn model_name<'a>(deployment: &'a str, model_name: Option<&'a str>) -> &'a str {
    model_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| deployment.trim())
}

fn is_anthropic_deployment(name: &str) -> bool {
    lower(Some(name)).is_some_and(|name| name.starts_with("claude"))
}

fn starts_with_reasoning_family(name: &str) -> bool {
    name.starts_with("gpt-5")
        || name.starts_with("o1")
        || name.starts_with("o3")
        || name.starts_with("o4")
}

/// The models Foundry serves through Responses unless told otherwise.
pub fn uses_responses_by_default(name: &str) -> bool {
    lower(Some(name)).is_some_and(|name| {
        name.starts_with("gpt-")
            || name.starts_with("o1")
            || name.starts_with("o3")
            || name.starts_with("o4")
            || name.starts_with("deepseek-v4")
            || name == "computer-use-preview"
    })
}

/// MAI's image models, which JT does not use.
pub fn is_mai_image_model(name: &str) -> bool {
    lower(Some(name)).is_some_and(|name| {
        matches!(
            name.as_str(),
            "mai-image-2.5-flash"
                | "mai-image-2.5"
                | "mai-image-2e"
                | "mai-image-2"
                | "mai-image-2-efficient"
        )
    })
}

fn supports_reasoning_content(name: &str) -> bool {
    lower(Some(name)).is_some_and(|name| name == "mai-ds-r1" || name == "mai-thinking-1")
}

fn supports_image_input(name: &str) -> bool {
    lower(Some(name)).is_some_and(|name| {
        is_anthropic_deployment(&name)
            || starts_with_reasoning_family(&name)
            || name.starts_with("gpt-")
            || name == "computer-use-preview"
    })
}

fn is_claude_mythos(name: &str) -> bool {
    name == "claude-mythos-preview" || name.starts_with("claude-mythos-")
}

/// Claude Mythos deployments take only Entra ID.
pub fn requires_entra_id_claude_auth(name: &str) -> bool {
    lower(Some(name)).is_some_and(|name| is_claude_mythos(&name))
}

/// Whether a Foundry Claude deployment requires adaptive thinking in its requests.
pub fn requires_mandatory_adaptive_claude_thinking(name: &str) -> bool {
    lower(Some(name)).is_some_and(|name| {
        resolve_claude_fable5_model_identity(ClaudeModelRef::new(&name)).is_some()
            || is_claude_mythos(&name)
    })
}

/// Claude models that take manual thinking budgets.
fn supports_manual_claude_thinking(name: &str) -> bool {
    let Some(name) = lower(Some(name)).map(|name| name.replace('.', "-")) else {
        return false;
    };
    name.match_indices("claude-").any(|(index, _)| {
        if index > 0 && !name[..index].ends_with('-') {
            return false;
        }
        let rest = &name[index + "claude-".len()..];
        ["opus-4-1", "opus-4-5", "sonnet-4-5", "haiku-4-5"]
            .iter()
            .any(|family| {
                rest.strip_prefix(family).is_some_and(|after| {
                    after
                        .chars()
                        .next()
                        .is_none_or(|ch| !ch.is_ascii_lowercase() && !ch.is_ascii_digit())
                })
            })
    })
}

/// The context window and output limit Foundry publishes for the model.
fn token_limits(name: &str) -> (i64, i64) {
    let normalized = lower(Some(name)).unwrap_or_default();
    let version = normalized.replace('.', "-");
    if matches!(
        normalized.as_str(),
        "gpt-5.4"
            | "gpt-5.4-pro"
            | "gpt-5.5"
            | "gpt-5.6"
            | "gpt-5.6-sol"
            | "gpt-5.6-terra"
            | "gpt-5.6-luna"
    ) {
        return (1_050_000, 128_000);
    }
    if matches!(normalized.as_str(), "gpt-5.4-mini" | "gpt-5.4-nano") {
        return (400_000, 128_000);
    }
    if !normalized.is_empty()
        && (supports_claude_adaptive_thinking(ClaudeModelRef::new(&normalized))
            || requires_mandatory_adaptive_claude_thinking(&normalized))
    {
        return (1_000_000, 128_000);
    }
    match version.as_str() {
        "claude-opus-4-5" | "claude-sonnet-4-5" | "claude-haiku-4-5" => (200_000, 64_000),
        "claude-opus-4-1" => (200_000, 32_000),
        _ if normalized == "mai-ds-r1" => (163_840, 163_840),
        _ => (128_000, 16_384),
    }
}

fn requires_max_completion_tokens(name: &str) -> bool {
    lower(Some(name)).is_some_and(|name| starts_with_reasoning_family(&name))
}

fn has_family_prefix(name: &str, family: &str) -> bool {
    name.strip_prefix(family)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

fn supports_reasoning_effort(name: &str) -> bool {
    let Some(name) = lower(Some(name)) else {
        return false;
    };
    if has_family_prefix(&name, "gpt-5-chat") || has_family_prefix(&name, "o1-mini") {
        return false;
    }
    requires_max_completion_tokens(&name)
}

/// The reasoning efforts the model takes.
fn reasoning_efforts(name: &str) -> Option<Vec<&'static str>> {
    let name = lower(Some(name))?;
    if !supports_reasoning_effort(&name) {
        return None;
    }
    if name == "gpt-5.1-codex-max" {
        return Some(vec!["none", "medium", "high", "xhigh"]);
    }
    if name == "gpt-5-pro" {
        return Some(vec!["high"]);
    }
    let minor = name
        .strip_prefix("gpt-5.")
        .and_then(|rest| rest.chars().next())
        .filter(char::is_ascii_digit);
    // `gpt-5.2` to `gpt-5.9` with any suffix; `gpt-5.1` alone or with a `-` suffix.
    let minor_ends = |digit: char| {
        name.strip_prefix(&format!("gpt-5.{digit}"))
            .is_some_and(|rest| {
                rest.is_empty() || rest.starts_with('-') || (digit != '1' && rest.starts_with('.'))
            })
    };
    if let Some(digit) = minor
        && ('1'..='9').contains(&digit)
        && minor_ends(digit)
    {
        return Some(vec!["none", "low", "medium", "high"]);
    }
    if has_family_prefix(&name, "gpt-5-codex") {
        return Some(vec!["low", "medium", "high"]);
    }
    if has_family_prefix(&name, "gpt-5") {
        return Some(vec!["minimal", "low", "medium", "high"]);
    }
    Some(vec!["low", "medium", "high"])
}

fn thinking_level_map(efforts: &[&str]) -> std::collections::BTreeMap<String, Option<String>> {
    let level = |effort: &str| efforts.contains(&effort).then(|| effort.to_string());
    [
        ("off", level("none")),
        ("minimal", level("minimal")),
        ("low", level("low")),
        ("medium", level("medium")),
        ("high", level("high")),
        ("xhigh", level("xhigh")),
        ("max", None),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect()
}

pub fn is_foundry_api(api: &str) -> bool {
    matches!(
        api,
        CHAT_COMPLETIONS_API | RESPONSES_API | ANTHROPIC_MESSAGES_API
    )
}

/// The API a deployment is called through: the one chosen for it, else Claude's Messages for
/// a Claude model, Responses for the models served there by default, else Chat Completions.
pub fn resolve_api(
    deployment: &str,
    model: Option<&str>,
    configured: Option<&str>,
) -> &'static str {
    match configured {
        Some(CHAT_COMPLETIONS_API) => return CHAT_COMPLETIONS_API,
        Some(RESPONSES_API) => return RESPONSES_API,
        Some(ANTHROPIC_MESSAGES_API) => return ANTHROPIC_MESSAGES_API,
        _ => {}
    }
    let name = model_name(deployment, model);
    if is_anthropic_deployment(name) {
        ANTHROPIC_MESSAGES_API
    } else if uses_responses_by_default(name) {
        RESPONSES_API
    } else {
        CHAT_COMPLETIONS_API
    }
}

/// The resource endpoint without an API path, query or trailing slash.
pub fn normalize_endpoint(endpoint: &str) -> String {
    let strip_api_path = |path: &str| {
        let lower = path.to_ascii_lowercase();
        let cut = ["/openai", "/anthropic"]
            .iter()
            .filter_map(|marker| {
                lower.match_indices(marker).find_map(|(index, _)| {
                    let after = &lower[index + marker.len()..];
                    (after.is_empty() || after.starts_with('/')).then_some(index)
                })
            })
            .min();
        let path = cut.map_or(path, |cut| &path[..cut]);
        path.trim_end_matches('/').to_string()
    };
    let trimmed = endpoint.trim();
    match url::Url::parse(trimmed) {
        Ok(url) => {
            let path = strip_api_path(url.path());
            format!("{}{}", url.origin().ascii_serialization(), path)
        }
        Err(_) => {
            let without_query = trimmed
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .trim_end_matches('/');
            strip_api_path(without_query)
        }
    }
}

/// The resource endpoint a base URL is on, for an `http`/`https` URL.
pub fn extract_endpoint(base_url: &str) -> Option<String> {
    let url = url::Url::parse(base_url.trim()).ok()?;
    matches!(url.scheme(), "https" | "http")
        .then(|| normalize_endpoint(base_url))
        .filter(|endpoint| !endpoint.is_empty())
}

/// Where a deployment's API is served on the resource.
pub fn base_url(endpoint: &str, api: &str) -> String {
    let base = normalize_endpoint(endpoint);
    let path = if api == ANTHROPIC_MESSAGES_API {
        "/anthropic"
    } else {
        "/openai/v1"
    };
    if base.ends_with(path) {
        base
    } else {
        format!("{base}{path}")
    }
}

/// The Chat Completions and Responses flags the deployment's model takes.
fn compat(name: &str, api: &str) -> Map<String, Value> {
    let mut compat = Map::new();
    if api == ANTHROPIC_MESSAGES_API {
        return compat;
    }
    let supports_effort = supports_reasoning_effort(name);
    let efforts = reasoning_efforts(name);
    let max_tokens_field = if requires_max_completion_tokens(name) {
        "max_completion_tokens"
    } else {
        "max_tokens"
    };
    if api == RESPONSES_API {
        compat.insert("supportsStore".to_string(), json!(false));
        if supports_effort {
            compat.insert("supportsReasoningEffort".to_string(), json!(true));
            compat.insert("supportedReasoningEfforts".to_string(), json!(efforts));
        }
    } else {
        compat.insert(
            "supportsReasoningEffort".to_string(),
            json!(supports_effort),
        );
        if let Some(efforts) = efforts {
            compat.insert("supportedReasoningEfforts".to_string(), json!(efforts));
        }
    }
    compat.insert("maxTokensField".to_string(), json!(max_tokens_field));
    compat
}

/// A deployment as a model on `endpoint`.
pub fn deployment_model(endpoint: &str, deployment: &Deployment) -> RegistryModel {
    let name = model_name(&deployment.name, deployment.model_name.as_deref()).to_string();
    let api = resolve_api(&deployment.name, Some(&name), deployment.api.as_deref());
    let claude = api == ANTHROPIC_MESSAGES_API || is_anthropic_deployment(&name);
    let lower_name = name.to_ascii_lowercase();
    let claude_thinking = claude
        && (supports_claude_adaptive_thinking(ClaudeModelRef::new(&lower_name))
            || supports_manual_claude_thinking(&name)
            || requires_mandatory_adaptive_claude_thinking(&name));
    let thinking_level_map =
        if claude && supports_claude_native_xhigh_effort(ClaudeModelRef::new(&lower_name)) {
            [("xhigh", "xhigh"), ("max", "max")]
                .into_iter()
                .map(|(level, value)| (level.to_string(), Some(value.to_string())))
                .collect()
        } else {
            reasoning_efforts(&name)
                .map(|efforts| thinking_level_map(&efforts))
                .unwrap_or_default()
        };
    let (context_window, max_tokens) = token_limits(&name);
    RegistryModel {
        canonical_model_id: None,
        id: deployment.name.clone(),
        name: name.clone(),
        api: Some(api.to_string()),
        base_url: Some(base_url(endpoint, api)),
        reasoning: claude_thinking
            || supports_reasoning_effort(&name)
            || supports_reasoning_content(&name),
        input: if supports_image_input(&name) {
            vec!["text".to_string(), "image".to_string()]
        } else {
            vec!["text".to_string()]
        },
        context_window: Some(context_window),
        max_tokens: Some(max_tokens),
        status: None,
        compat: compat(&name, api),
        thinking_level_map,
    }
}

/// The deployments a credential's metadata lists, without MAI's image models.
pub fn deployments(metadata: Option<&str>) -> Vec<Deployment> {
    metadata
        .and_then(|raw| serde_json::from_str::<Vec<Deployment>>(raw).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|deployment| {
            !is_mai_image_model(model_name(
                &deployment.name,
                deployment.model_name.as_deref(),
            ))
        })
        .collect()
}

#[cfg(test)]
#[path = "microsoft_foundry_tests.rs"]
mod tests;
