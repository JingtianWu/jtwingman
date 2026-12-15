use super::*;
use crate::ModelsManagerConfig;
use codex_protocol::config_types::Personality;
use codex_protocol::openai_models::ApprovalMessages;
use codex_protocol::openai_models::AutoReviewMessages;
use codex_protocol::openai_models::CollaborationModeMessages;
use codex_protocol::openai_models::GuardianV2ModelConfig;
use codex_protocol::openai_models::ModelTokenBudgetConfig;
use codex_protocol::openai_models::MultiAgentMessages;
use codex_protocol::openai_models::MultiAgentModeMessages;
use codex_protocol::openai_models::MultiAgentRoleMessages;
use codex_protocol::openai_models::PermissionMessages;
use codex_protocol::openai_models::ToolMessage;
use codex_protocol::openai_models::ToolMessages;
use pretty_assertions::assert_eq;

fn bundled_model() -> ModelInfo {
    crate::bundled_models_response()
        .expect("bundled models.json should parse")
        .models
        .into_iter()
        .find(|model| model.slug == "gpt-5.6-terra")
        .expect("bundled catalog should include gpt-5.6-terra")
}

fn config_with_personality(personality: Option<Personality>) -> ModelsManagerConfig {
    ModelsManagerConfig {
        personality_enabled: true,
        personality,
        ..Default::default()
    }
}

#[test]
fn base_instruction_override_is_literal_and_preserves_catalog_messages() {
    let override_instructions = "override {{ personality }}";
    let persistent_instructions = "Follow up on the active task.";
    let async_message_description = "Catalog async message description.";
    let mut model = bundled_model();
    let approvals = ApprovalMessages {
        on_request: Some("user approvals".to_string()),
        on_request_auto_review: Some("auto approvals".to_string()),
        never: Some("never approvals".to_string()),
        unless_trusted: Some("unless-trusted approvals".to_string()),
    };
    let collaboration_modes = CollaborationModeMessages {
        default: Some("default instructions".to_string()),
        plan: Some("plan instructions".to_string()),
    };
    let auto_review = AutoReviewMessages {
        policy: Some("review policy".to_string()),
        policy_template: Some("review policy template".to_string()),
        rejection_instructions: Some("rejection instructions".to_string()),
        timeout_instructions: Some(String::new()),
    };
    let permissions = PermissionMessages {
        danger_full_access: Some("danger".to_string()),
        workspace_write: Some(String::new()),
        read_only: None,
    };
    let multi_agent = MultiAgentMessages {
        role: Some(MultiAgentRoleMessages {
            root: Some("root base".to_string()),
            subagent: Some("subagent base".to_string()),
        }),
        mode: Some(MultiAgentModeMessages {
            explicit: Some("explicit mode".to_string()),
            proactive: Some("proactive mode".to_string()),
            hint_text: Some("mode hint".to_string()),
        }),
    };
    let token_budget = ModelTokenBudgetConfig {
        enabled: false,
        use_history_notes_extension: false,
        reminder_threshold_tokens: 128,
        reminder_message_template: "budget reminder".to_string(),
        guidance_message: "budget guidance".to_string(),
        auto_compact_fallback_prompt: "compact prompt".to_string(),
        auto_compact_fallback_buffer_tokens: 64,
    };
    let guardian_v2 = GuardianV2ModelConfig {
        classifier_instructions: Some("Guardian experiment".to_string()),
        ..Default::default()
    };
    model.model_messages = Some(ModelMessages {
        content_filter_guidance: None,
        persistent_instructions: Some(persistent_instructions.to_string()),
        tools: Some(ToolMessages {
            send_user_message_async: Some(ToolMessage {
                description: Some(async_message_description.to_string()),
            }),
        }),
        instructions_template: Some("template".to_string()),
        instructions_variables: Some(ModelInstructionsVariables {
            personality_default: Some("default".to_string()),
            personality_friendly: Some("friendly".to_string()),
            personality_pragmatic: Some("pragmatic".to_string()),
        }),
        approvals: Some(approvals.clone()),
        collaboration_modes: Some(collaboration_modes.clone()),
        auto_review: Some(auto_review.clone()),
        permissions: Some(permissions.clone()),
        multi_agent: Some(multi_agent.clone()),
        token_budget: Some(token_budget.clone()),
        guardian_v2: Some(guardian_v2.clone()),
    });
    let config = ModelsManagerConfig {
        base_instructions: Some(override_instructions.to_string()),
        ..Default::default()
    };

    let updated = with_config_overrides(model, &config);

    assert_eq!(
        updated.model_messages,
        Some(ModelMessages {
            content_filter_guidance: None,
            persistent_instructions: Some(persistent_instructions.to_string()),
            tools: Some(ToolMessages {
                send_user_message_async: Some(ToolMessage {
                    description: Some(async_message_description.to_string()),
                }),
            }),
            instructions_template: Some(override_instructions.to_string()),
            instructions_variables: None,
            approvals: Some(approvals),
            collaboration_modes: Some(collaboration_modes),
            auto_review: Some(auto_review),
            permissions: Some(permissions),
            multi_agent: Some(multi_agent),
            token_budget: Some(token_budget),
            guardian_v2: Some(guardian_v2),
        })
    );
    assert_eq!(
        updated.get_model_instructions(/*personality*/ None),
        override_instructions
    );
}

#[test]
fn disabled_personality_bakes_jts_personality_and_preserves_catalog_approval_messages() {
    let mut model = bundled_model();
    let approvals = ApprovalMessages {
        on_request: Some("user approvals".to_string()),
        on_request_auto_review: None,
        never: None,
        unless_trusted: None,
    };
    model.model_messages = Some(ModelMessages {
        content_filter_guidance: None,
        persistent_instructions: Some(String::new()),
        tools: Some(ToolMessages {
            send_user_message_async: Some(ToolMessage {
                description: Some(String::new()),
            }),
        }),
        instructions_template: Some("before {{ personality }} after".to_string()),
        instructions_variables: Some(ModelInstructionsVariables {
            personality_default: Some("default".to_string()),
            personality_friendly: Some("friendly".to_string()),
            personality_pragmatic: Some("pragmatic".to_string()),
        }),
        approvals: Some(approvals.clone()),
        collaboration_modes: None,
        auto_review: None,
        permissions: None,
        multi_agent: None,
        token_budget: None,
        guardian_v2: None,
    });
    let config = ModelsManagerConfig {
        personality_enabled: false,
        ..Default::default()
    };

    let updated = with_config_overrides(model, &config);

    assert_eq!(
        updated.model_messages,
        Some(ModelMessages {
            content_filter_guidance: None,
            persistent_instructions: Some(String::new()),
            tools: Some(ToolMessages {
                send_user_message_async: Some(ToolMessage {
                    description: Some(String::new()),
                }),
            }),
            instructions_template: Some(format!(
                "before {} after",
                personality_prompt(Personality::Default)
            )),
            instructions_variables: None,
            approvals: Some(approvals),
            collaboration_modes: None,
            auto_review: None,
            permissions: None,
            multi_agent: None,
            token_budget: None,
            guardian_v2: None,
        })
    );
}

#[test]
fn a_template_without_slots_is_unchanged_by_every_personality_setting() {
    let instructions = "Intro\n# Personality\nKeep me\n# General\nKeep me too";
    let configs = [
        config_with_personality(/*personality*/ None),
        config_with_personality(Some(Personality::Friendly)),
        config_with_personality(Some(Personality::Pragmatic)),
        config_with_personality(Some(Personality::Default)),
        ModelsManagerConfig {
            personality: Some(Personality::Friendly),
            ..Default::default()
        },
    ];

    for config in configs {
        let mut model = bundled_model();
        model
            .model_messages
            .as_mut()
            .expect("bundled model messages")
            .instructions_template = Some(instructions.to_string());

        assert_eq!(
            with_config_overrides(model, &config).get_model_instructions(config.personality),
            instructions
        );
    }
}

#[test]
fn model_context_window_override_clamps_to_max_context_window() {
    let mut model = bundled_model();
    model.context_window = Some(273_000);
    model.max_context_window = Some(400_000);
    let config = ModelsManagerConfig {
        model_context_window: Some(500_000),
        ..Default::default()
    };

    let updated = with_config_overrides(model.clone(), &config);
    let mut expected = with_config_overrides(model, &ModelsManagerConfig::default());
    expected.context_window = Some(400_000);

    assert_eq!(updated, expected);
}

#[test]
fn model_context_window_uses_model_value_without_override() {
    let mut model = bundled_model();
    model.context_window = Some(273_000);
    model.max_context_window = Some(400_000);
    let config = ModelsManagerConfig::default();
    let mut expected = with_config_overrides(model.clone(), &config);
    expected.context_window = Some(273_000);

    let updated = with_config_overrides(model, &config);

    assert_eq!(updated, expected);
}

#[test]
fn every_bundled_model_opens_with_jts_identity_and_personality() {
    let models = crate::bundled_models_response()
        .expect("bundled models.json should parse")
        .models;
    let config = config_with_personality(/*personality*/ None);

    for model in models {
        let slug = model.slug.clone();
        let model = with_config_overrides(model, &config);
        assert!(model.supports_personality(), "{slug} lacks a personality");
        assert_eq!(
            model.get_model_instructions(/*personality*/ None),
            model.get_model_instructions(Some(Personality::Default)),
            "{slug}: an unset personality is JT's"
        );
        for personality in [
            Personality::Default,
            Personality::Friendly,
            Personality::Pragmatic,
        ] {
            let instructions = model.get_model_instructions(Some(personality));

            assert!(
                instructions.starts_with(&format!("{}\n\n", IDENTITY_PROMPT.trim_end())),
                "{slug} should open with JT's identity"
            );
            assert!(
                instructions.contains(&format!(
                    "# Personality\n\n{}\n\n",
                    personality_prompt(personality)
                )),
                "{slug} should carry the {personality} personality"
            );
            assert!(!instructions.contains("Codex"), "{slug} still names Codex");
            assert!(
                !instructions.contains(IDENTITY_PLACEHOLDER)
                    && !instructions.contains(PERSONALITY_PLACEHOLDER),
                "{slug} has an unfilled slot"
            );
        }
    }
}
