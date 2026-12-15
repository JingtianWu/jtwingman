use codex_prompts::IDENTITY_PROMPT;
use codex_prompts::personality_prompt;
use codex_protocol::config_types::Personality;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelInstructionsVariables;
use codex_protocol::openai_models::ModelMessages;
use codex_protocol::openai_models::TruncationMode;
use codex_protocol::openai_models::TruncationPolicyConfig;

use crate::config::ModelsManagerConfig;
use codex_utils_output_truncation::approx_bytes_for_tokens;

const IDENTITY_PLACEHOLDER: &str = "{{ identity }}";
const PERSONALITY_PLACEHOLDER: &str = "{{ personality }}";

pub fn with_config_overrides(mut model: ModelInfo, config: &ModelsManagerConfig) -> ModelInfo {
    if let Some(context_window) = config.model_context_window {
        model.context_window = Some(
            model
                .max_context_window
                .map_or(context_window, |max_context_window| {
                    context_window.min(max_context_window)
                }),
        );
    }
    if let Some(auto_compact_token_limit) = config.model_auto_compact_token_limit {
        model.auto_compact_token_limit = Some(auto_compact_token_limit);
    }
    if let Some(token_limit) = config.tool_output_token_limit {
        model.truncation_policy = match model.truncation_policy.mode {
            TruncationMode::Bytes => {
                let byte_limit =
                    i64::try_from(approx_bytes_for_tokens(token_limit)).unwrap_or(i64::MAX);
                TruncationPolicyConfig::bytes(byte_limit)
            }
            TruncationMode::Tokens => {
                let limit = i64::try_from(token_limit).unwrap_or(i64::MAX);
                TruncationPolicyConfig::tokens(limit)
            }
        };
    }

    if let Some(base_instructions) = &config.base_instructions {
        let model_messages = model.model_messages.get_or_insert(ModelMessages {
            content_filter_guidance: None,
            persistent_instructions: None,
            tools: None,
            instructions_template: None,
            instructions_variables: None,
            approvals: None,
            collaboration_modes: None,
            auto_review: None,
            permissions: None,
            multi_agent: None,
            token_budget: None,
            guardian_v2: None,
        });
        model_messages.instructions_template = Some(base_instructions.clone());
        model_messages.instructions_variables = None;
    } else if let Some(model_messages) = model.model_messages.as_mut() {
        // JT's identity and personality fill every model's identity and personality slots.
        if let Some(instructions_template) = model_messages.instructions_template.as_mut() {
            *instructions_template =
                instructions_template.replace(IDENTITY_PLACEHOLDER, IDENTITY_PROMPT.trim_end());
        }
        if config.personality_enabled {
            model_messages.instructions_variables = Some(ModelInstructionsVariables {
                personality_default: Some(personality_prompt(Personality::Default).to_string()),
                personality_friendly: Some(personality_prompt(Personality::Friendly).to_string()),
                personality_pragmatic: Some(personality_prompt(Personality::Pragmatic).to_string()),
            });
        } else {
            if let Some(instructions_template) = model_messages.instructions_template.as_mut() {
                *instructions_template = instructions_template.replace(
                    PERSONALITY_PLACEHOLDER,
                    personality_prompt(Personality::Default),
                );
            }
            model_messages.instructions_variables = None;
        }
    }

    model
}

#[cfg(test)]
#[path = "model_info_tests.rs"]
mod tests;
