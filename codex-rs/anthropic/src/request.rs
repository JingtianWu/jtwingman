//! An Anthropic Messages request from the contract's context.

use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::ModelRef;
use codex_protocol::conversation::ThinkingReplayMode;
use codex_protocol::conversation::TransformHooks;
use codex_protocol::conversation::transform_messages;
use codex_protocol::openai_models::InputModality;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::messages::convert_messages;
use crate::model_contract::ANTHROPIC_MESSAGES_API;
use crate::model_contract::AnthropicEffort;
use crate::model_contract::ClaudeModelRef;
use crate::model_contract::ReplayModelRef;
use crate::model_contract::ThinkingLevel;
use crate::model_contract::apply_claude_request_contract;
use crate::model_contract::binds_claude_thinking_prefix;
use crate::model_contract::defaults_claude_adaptive_thinking;
use crate::model_contract::prepare_claude_no_prefill_request_context;
use crate::model_contract::requires_claude_between_tools_thinking;
use crate::model_contract::requires_claude_mandatory_adaptive_thinking;
use crate::model_contract::resolve_anthropic_thinking_effort;
use crate::model_contract::resolve_claude_haiku55_model_identity;
use crate::model_contract::resolve_claude_sonnet55_model_identity;
use crate::model_contract::resolve_model_bound_thinking_replay_mode;
use crate::model_contract::supports_claude_adaptive_thinking;
use crate::payload_policy::apply_request_betas;
use crate::payload_policy::apply_request_cache_control;
use crate::payload_policy::system_blocks;
use crate::tool_projection::ToolChoice;
use crate::tool_projection::ToolProjection;
use crate::tool_projection::normalize_tool_call_id;
use crate::tool_projection::normalize_tool_choice;
use crate::tool_projection::project_tools;
use crate::tool_projection::reconcile_tool_choice;

const MIN_THINKING_BUDGET_TOKENS: u64 = 1024;
const MIN_OUTPUT_TOKENS: u64 = 1024;

/// The Claude model a request goes to.
#[derive(Debug, Clone, PartialEq)]
pub struct AnthropicModel {
    pub provider: String,
    /// The id the request sends, which may be a deployment alias.
    pub id: String,
    /// The Claude model behind an alias, when the deployment names it.
    pub canonical_model_id: Option<String>,
    /// Whether the catalog lists the model as reasoning.
    pub reasoning: bool,
    pub input: Vec<InputModality>,
    /// The most output tokens the model writes.
    pub max_tokens: u64,
    /// The Messages API base URL, such as `https://api.anthropic.com`.
    pub base_url: String,
}

impl AnthropicModel {
    pub fn claude(&self) -> ClaudeModelRef<'_> {
        ClaudeModelRef {
            id: Some(&self.id),
            canonical_model_id: self.canonical_model_id.as_deref(),
            thinking_level_map: None,
        }
    }

    fn model_ref(&self) -> ModelRef {
        ModelRef {
            provider: self.provider.clone(),
            api: ANTHROPIC_MESSAGES_API.to_string(),
            id: self.id.clone(),
            input: self.input.clone(),
        }
    }

    /// How this model reads reasoning another message's model produced.
    pub fn thinking_replay_mode(&self, source: &AssistantMessage) -> ThinkingReplayMode {
        resolve_model_bound_thinking_replay_mode(
            ReplayModelRef {
                provider: Some(&source.provider),
                api: Some(&source.api),
                model_id: Some(&source.model),
                response_model_id: source.response_model.as_deref(),
                canonical_model_id: None,
            },
            ReplayModelRef {
                provider: Some(&self.provider),
                api: Some(ANTHROPIC_MESSAGES_API),
                model_id: Some(&self.id),
                response_model_id: None,
                canonical_model_id: self.canonical_model_id.as_deref(),
            },
        )
    }
}

/// How thinking content comes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingDisplay {
    Summarized,
    Omitted,
}

impl ThinkingDisplay {
    fn as_str(self) -> &'static str {
        match self {
            Self::Summarized => "summarized",
            Self::Omitted => "omitted",
        }
    }
}

/// Request options for the Messages API.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnthropicOptions {
    pub max_tokens: Option<u64>,
    /// Adaptive thinking on models that have it, budget thinking on older ones.
    pub thinking_enabled: Option<bool>,
    /// Budget for older models' thinking.
    pub thinking_budget_tokens: Option<u64>,
    /// Effort for adaptive thinking.
    pub effort: Option<AnthropicEffort>,
    /// Defaults to summarized, so newer models show thinking like older Claude 4 models.
    pub thinking_display: Option<ThinkingDisplay>,
    pub tool_choice: Option<ToolChoice>,
    /// Ask for at most one tool call in the reply.
    pub disable_parallel_tool_use: bool,
    /// Offer Anthropic's own web search, which runs inside the reply.
    pub web_search: bool,
}

/// What a caller asks for in provider-neutral terms.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SimpleOptions {
    pub max_tokens: Option<u64>,
    pub reasoning: Option<ThinkingLevel>,
    pub tool_choice: Option<ToolChoice>,
    /// Ask for at most one tool call in the reply.
    pub disable_parallel_tool_use: bool,
    pub thinking_display: Option<ThinkingDisplay>,
    /// Offer Anthropic's own web search.
    pub web_search: bool,
}

fn clamp_max_tokens_to_model(model: &AnthropicModel, requested: u64) -> u64 {
    requested.min(model.max_tokens).max(1)
}

/// Fits a thinking budget for older models inside the output limit.
fn adjust_max_tokens_for_thinking(
    base_max_tokens: u64,
    model_max_tokens: u64,
    level: ThinkingLevel,
) -> (u64, u64) {
    let mut thinking_budget = match level {
        ThinkingLevel::Off | ThinkingLevel::Minimal => 1024,
        ThinkingLevel::Low => 2048,
        ThinkingLevel::Medium => 8192,
        ThinkingLevel::High | ThinkingLevel::Xhigh => 16384,
        ThinkingLevel::Max => 32768,
    };
    let max_tokens = (base_max_tokens + thinking_budget).min(model_max_tokens);
    if max_tokens <= thinking_budget {
        thinking_budget = max_tokens.saturating_sub(MIN_OUTPUT_TOKENS);
    }
    (max_tokens, thinking_budget)
}

/// Resolves provider-neutral options into the Messages API's thinking and effort.
pub fn resolve_simple_options(model: &AnthropicModel, options: SimpleOptions) -> AnthropicOptions {
    if crate::kimi::is_kimi(model) {
        return crate::kimi::simple_options(model, options);
    }
    let claude = model.claude();
    let base = AnthropicOptions {
        max_tokens: Some(clamp_max_tokens_to_model(
            model,
            options.max_tokens.unwrap_or(model.max_tokens),
        )),
        thinking_display: options.thinking_display,
        tool_choice: options.tool_choice,
        disable_parallel_tool_use: options.disable_parallel_tool_use,
        web_search: options.web_search,
        ..AnthropicOptions::default()
    };
    let mandatory_adaptive_thinking = requires_claude_mandatory_adaptive_thinking(claude);
    if options.reasoning == Some(ThinkingLevel::Off) && !mandatory_adaptive_thinking {
        return AnthropicOptions {
            thinking_enabled: Some(false),
            ..base
        };
    }
    // Mandatory thinking cannot be turned off; off asks for the least of it.
    let reasoning = options.reasoning.map(|level| match level {
        ThinkingLevel::Off => ThinkingLevel::Low,
        level => level,
    });
    if defaults_claude_adaptive_thinking(claude) {
        return AnthropicOptions {
            thinking_enabled: Some(true),
            effort: Some(resolve_anthropic_thinking_effort(
                claude,
                model.reasoning,
                reasoning,
            )),
            ..base
        };
    }
    let Some(reasoning) = reasoning else {
        return AnthropicOptions {
            thinking_enabled: Some(mandatory_adaptive_thinking),
            ..base
        };
    };
    if supports_claude_adaptive_thinking(claude) {
        return AnthropicOptions {
            thinking_enabled: Some(true),
            effort: Some(resolve_anthropic_thinking_effort(
                claude,
                model.reasoning,
                Some(reasoning),
            )),
            ..base
        };
    }
    let base_max_tokens = base.max_tokens.unwrap_or(model.max_tokens);
    let (adjusted_max_tokens, thinking_budget) =
        adjust_max_tokens_for_thinking(base_max_tokens, model.max_tokens, reasoning);
    // A budget below the minimum turns thinking off, and the visible-output cap is restored.
    let thinking_enabled = thinking_budget >= MIN_THINKING_BUDGET_TOKENS;
    AnthropicOptions {
        max_tokens: Some(if thinking_enabled {
            adjusted_max_tokens
        } else {
            base_max_tokens
        }),
        thinking_enabled: Some(thinking_enabled),
        thinking_budget_tokens: thinking_enabled.then_some(thinking_budget),
        ..base
    }
}

/// Manual thinking is one request-wide mode: a budget that cannot fit turns it off for replay,
/// tool choice and the payload alike.
fn normalize_thinking_options(
    model: &AnthropicModel,
    options: AnthropicOptions,
) -> AnthropicOptions {
    if options.thinking_enabled != Some(true)
        || supports_claude_adaptive_thinking(model.claude())
        || crate::kimi::is_k3(model)
    {
        return options;
    }
    let budget_tokens = options
        .thinking_budget_tokens
        .unwrap_or(MIN_THINKING_BUDGET_TOKENS);
    let max_tokens = options.max_tokens.unwrap_or(model.max_tokens);
    if budget_tokens >= MIN_THINKING_BUDGET_TOKENS && budget_tokens < max_tokens {
        return options;
    }
    AnthropicOptions {
        thinking_enabled: Some(false),
        thinking_budget_tokens: None,
        ..options
    }
}

/// Thinking, effort, tools and tool choice for one request.
fn generation_params(
    model: &AnthropicModel,
    options: &AnthropicOptions,
    tool_projection: Option<&ToolProjection>,
    params: &mut Map<String, Value>,
) -> Result<(), String> {
    let claude = model.claude();
    let mandatory_adaptive_thinking = requires_claude_mandatory_adaptive_thinking(claude);

    // Anthropic's own search tool, ahead of the client's tools.
    let mut tools: Vec<Value> = Vec::new();
    if options.web_search {
        tools.push(json!({ "type": "web_search_20250305", "name": "web_search" }));
    }
    if let Some(projection) = tool_projection
        && !projection.tools.is_empty()
    {
        tools.extend(projection.tools.iter().map(|tool| {
            let mut projected = Map::new();
            projected.insert("name".to_string(), json!(tool.name));
            if let Some(description) = &tool.description {
                projected.insert("description".to_string(), json!(description));
            }
            projected.insert(
                "input_schema".to_string(),
                Value::Object(tool.input_schema.clone()),
            );
            projected.insert("eager_input_streaming".to_string(), json!(true));
            Value::Object(projected)
        }));
    }
    if !tools.is_empty() {
        params.insert("tools".to_string(), Value::Array(tools));
    }

    // Always-on adaptive (Fable 5, Mythos 5, Opus 5.5), adaptive (Opus 4.6+, Sonnet 4.6),
    // budget-based (older models), or explicitly disabled.
    if mandatory_adaptive_thinking || model.reasoning || supports_claude_adaptive_thinking(claude) {
        if mandatory_adaptive_thinking || options.thinking_enabled == Some(true) {
            let display = options
                .thinking_display
                .unwrap_or(ThinkingDisplay::Summarized)
                .as_str();
            if supports_claude_adaptive_thinking(claude) {
                params.insert(
                    "thinking".to_string(),
                    json!({ "type": "adaptive", "display": display }),
                );
                let effort = options.effort.or_else(|| {
                    mandatory_adaptive_thinking
                        .then(|| resolve_anthropic_thinking_effort(claude, model.reasoning, None))
                });
                if let Some(effort) = effort {
                    params.insert(
                        "output_config".to_string(),
                        json!({ "effort": effort.as_str() }),
                    );
                }
            } else {
                params.insert(
                    "thinking".to_string(),
                    json!({
                        "type": "enabled",
                        "budget_tokens": options
                            .thinking_budget_tokens
                            .unwrap_or(MIN_THINKING_BUDGET_TOKENS),
                        "display": display,
                    }),
                );
            }
        } else if options.thinking_enabled == Some(false) {
            let kind = if requires_claude_between_tools_thinking(claude) {
                "between_tools"
            } else {
                "disabled"
            };
            params.insert("thinking".to_string(), json!({ "type": kind }));
        }
    }

    let has_tools = tool_projection.is_some_and(|projection| !projection.tools.is_empty());
    // At most one call: `auto` with parallel use off, when no other choice is asked for.
    let requested = options
        .tool_choice
        .clone()
        .or_else(|| (options.disable_parallel_tool_use && has_tools).then_some(ToolChoice::Auto));
    if let Some(choice) = requested {
        let thinking = resolve_claude_haiku55_model_identity(claude).is_none()
            && (mandatory_adaptive_thinking
                || options.thinking_enabled == Some(true)
                || resolve_claude_sonnet55_model_identity(claude).is_some());
        let choice = normalize_tool_choice(thinking, choice);
        let choice = match tool_projection {
            Some(projection) => reconcile_tool_choice(choice, projection)?,
            None => Some(choice),
        };
        if let Some(choice) = choice {
            let mut choice = choice.to_json();
            if options.disable_parallel_tool_use
                && has_tools
                && choice["type"] != "none"
                && let Some(choice) = choice.as_object_mut()
            {
                choice.insert("disable_parallel_tool_use".to_string(), Value::Bool(true));
            }
            params.insert("tool_choice".to_string(), choice);
        }
    }
    Ok(())
}

/// A Messages API request body, ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct AnthropicRequest {
    pub payload: Map<String, Value>,
    /// The `anthropic-beta` header the request needs.
    pub beta_header: Option<String>,
    pub tool_projection: Option<ToolProjection>,
}

/// Builds the request body for one turn.
pub fn build_request(
    model: &AnthropicModel,
    context: &Context,
    options: AnthropicOptions,
) -> Result<AnthropicRequest, String> {
    let mut context = context.clone();
    prepare_claude_no_prefill_request_context(model.claude(), &mut context);
    let options = normalize_thinking_options(model, options);
    let replay_thinking_enabled = requires_claude_mandatory_adaptive_thinking(model.claude())
        || options.thinking_enabled == Some(true);
    let tool_projection = context.tools.as_deref().map(project_tools);

    let thinking_replay_mode =
        |source: &AssistantMessage, _: &ModelRef| model.thinking_replay_mode(source);
    let normalize_id = |id: &str, _: &ModelRef, _: &AssistantMessage| normalize_tool_call_id(id);
    let messages = transform_messages(
        &context.messages,
        &model.model_ref(),
        &TransformHooks {
            thinking_replay_mode: Some(&thinking_replay_mode),
            normalize_tool_call_id: Some(&normalize_id),
        },
    );

    let (messages, cache_breakpoint_opt_outs) = convert_messages(
        &messages,
        replay_thinking_enabled,
        binds_claude_thinking_prefix(model.claude()),
        crate::kimi::is_k3(model),
    )?;
    let mut payload = Map::new();
    payload.insert("model".to_string(), json!(model.id));
    payload.insert("messages".to_string(), Value::Array(messages));
    payload.insert(
        "max_tokens".to_string(),
        json!(options.max_tokens.unwrap_or(model.max_tokens)),
    );
    payload.insert("stream".to_string(), json!(true));
    if let Some(system) = system_blocks(context.system_prompt.as_deref()) {
        payload.insert("system".to_string(), system);
    }
    generation_params(model, &options, tool_projection.as_ref(), &mut payload)?;
    apply_request_cache_control(&mut payload, &cache_breakpoint_opt_outs);
    apply_claude_request_contract(&mut payload, model.claude());
    let beta_header = apply_request_betas(model, &mut payload);
    crate::kimi::apply_request(model, &options, &mut payload);
    crate::payload_policy::strip_thinking_prefill(model, &mut payload);
    Ok(AnthropicRequest {
        payload,
        beta_header,
        tool_projection,
    })
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
