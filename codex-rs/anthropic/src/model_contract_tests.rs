// What each Claude model's contract says, and the thinking levels it gives.

use super::*;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::Usage;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;
use pretty_assertions::assert_eq;

fn id(id: &str) -> ClaudeModelRef<'_> {
    ClaudeModelRef::new(id)
}

fn canonical<'a>(id: &'a str, canonical_model_id: &'a str) -> ClaudeModelRef<'a> {
    ClaudeModelRef {
        id: Some(id),
        canonical_model_id: Some(canonical_model_id),
        thinking_level_map: None,
    }
}

#[test]
fn binds_claude_thinking_prefix_by_identity() {
    let cases = [
        (id("Claude Gateway/claude-fable-5-1"), true),
        (id("Claude Gateway/claude-sonnet-5"), false),
        (id("claude-mythos-5-1"), true),
        (id("claude-mythos-5-2"), true),
        (id("claude-mythos-5"), false),
        (id("anthropic/claude-fable-5.1"), true),
        (id("us.anthropic.claude-fable-5-1-v1:0"), true),
        (id("claude-fable-5-1@20260801"), true),
        (canonical("deployment", "claude-fable-5-1"), true),
        (canonical("claude-fable-5-1", "claude-opus-5"), false),
        (id("claude-fable-5"), false),
        (id("claude-opus-5-5"), true),
        (id("claude-haiku-5-5"), true),
        (id("claude-fable-5-10"), false),
        (id("global.anthropic.claude-fable-5-2"), true),
        (id("claude-fable-5-2"), true),
        (id("claude-fable-5-20"), false),
        (ClaudeModelRef::default(), false),
    ];
    for (model, expected) in cases {
        assert_eq!(binds_claude_thinking_prefix(model), expected, "{model:?}");
    }
}

#[test]
fn resolves_haiku55_without_broadening_the_version_boundary() {
    let cases = [
        ("haiku", Some("claude-haiku-5-5")),
        ("haiku-5.5", Some("claude-haiku-5-5")),
        (
            "us.anthropic.claude-haiku-5-5-v1:0",
            Some("claude-haiku-5-5-v1:0"),
        ),
        ("claude-haiku-4-5", None),
        ("claude-haiku-5-50", None),
    ];
    for (model, expected) in cases {
        assert_eq!(
            resolve_claude_haiku55_model_identity(id(model)).as_deref(),
            expected,
            "{model}"
        );
    }
}

#[test]
fn haiku55_uses_optional_adaptive_thinking_without_between_tools_mode() {
    let model = canonical("deployment", "claude-haiku-5-5");
    assert!(supports_claude_adaptive_thinking(model));
    assert!(supports_claude_1m_context(model));
    assert!(!requires_claude_mandatory_adaptive_thinking(model));
    assert!(!requires_claude_between_tools_thinking(model));
    assert!(!supports_claude_fast_mode(model));
    assert!(supports_claude_native_xhigh_effort(model));
    assert!(supports_claude_native_max_effort(model));
}

#[test]
fn resolves_sonnet55_without_broadening_the_version_boundary() {
    let cases = [
        ("claude-sonnet-5-5", Some("claude-sonnet-5-5")),
        ("sonnet", Some("claude-sonnet-5-5")),
        ("sonnet-5.5", Some("claude-sonnet-5-5")),
        ("sonnet-5-5", Some("claude-sonnet-5-5")),
        (
            "Claude Gateway/claude-sonnet-5-5",
            Some("claude-sonnet-5-5"),
        ),
        (
            "us.anthropic.claude-sonnet-5-5-v1:0",
            Some("claude-sonnet-5-5-v1:0"),
        ),
        (
            "claude-sonnet-5-5@20260928",
            Some("claude-sonnet-5-5@20260928"),
        ),
        ("claude-sonnet-5", None),
        ("claude-sonnet-5-50", None),
        ("claude-sonnet-5-5other", None),
    ];
    for (model, expected) in cases {
        assert_eq!(
            resolve_claude_sonnet55_model_identity(id(model)).as_deref(),
            expected,
            "{model}"
        );
    }
}

#[test]
fn keeps_the_sonnet5_family_identity() {
    let cases = [
        ("sonnet", "claude-sonnet-5-5"),
        ("sonnet-5", "claude-sonnet-5"),
        ("claude-sonnet-5-5-v1:0", "claude-sonnet-5-5-v1:0"),
    ];
    for (model, expected) in cases {
        assert_eq!(
            resolve_claude_sonnet5_model_identity(id(model)).as_deref(),
            Some(expected),
            "{model}"
        );
    }
}

#[test]
fn sonnet5_family_keeps_capabilities_with_between_tools_thinking_only_on_55() {
    let cases = [
        (id("claude-sonnet-5-5"), true),
        (id("sonnet"), true),
        (id("sonnet-5.5"), true),
        (id("sonnet-5-5"), true),
        (canonical("deployment", "claude-sonnet-5-5"), true),
        (canonical("claude-sonnet-5-5", "claude-sonnet-5"), false),
        (id("claude-sonnet-5"), false),
        (id("sonnet-5"), false),
    ];
    for (model, between_tools) in cases {
        assert_eq!(
            requires_claude_between_tools_thinking(model),
            between_tools,
            "{model:?}"
        );
        assert_eq!(
            binds_claude_thinking_prefix(model),
            between_tools,
            "{model:?}"
        );
        assert!(
            !requires_claude_mandatory_adaptive_thinking(model),
            "{model:?}"
        );
        assert!(supports_claude_adaptive_thinking(model), "{model:?}");
        assert!(supports_claude_1m_context(model), "{model:?}");
        assert!(supports_claude_native_xhigh_effort(model), "{model:?}");
        assert!(supports_claude_native_max_effort(model), "{model:?}");
        assert!(requires_claude_default_sampling(model), "{model:?}");
        assert!(!supports_claude_fast_mode(model), "{model:?}");
    }
}

#[test]
fn between_tools_thinking_is_sonnet55_only() {
    for model in [
        "claude-opus-5-5",
        "claude-fable-5-1",
        "claude-sonnet-5-50",
        "claude-sonnet-5-5other",
        "claude-sonnet-4-6",
    ] {
        assert!(
            !requires_claude_between_tools_thinking(id(model)),
            "{model}"
        );
    }
}

#[test]
fn resolves_opus55_without_broadening_the_version_boundary() {
    let cases = [
        ("opus", Some("claude-opus-5-5")),
        ("opus-5.5", Some("claude-opus-5-5")),
        (
            "us.anthropic.claude-opus-5-5-v1:0",
            Some("claude-opus-5-5-v1:0"),
        ),
        ("claude-opus-5-5@20260922", Some("claude-opus-5-5@20260922")),
        ("claude-opus-5", None),
        ("claude-opus-5-50", None),
        ("claude-opus-5-5other", None),
    ];
    for (model, expected) in cases {
        assert_eq!(
            resolve_claude_opus55_model_identity(id(model)).as_deref(),
            expected,
            "{model}"
        );
    }
}

#[test]
fn opus5_family_keeps_capabilities_with_mandatory_thinking_only_on_55() {
    for (model, mandatory) in [
        ("claude-opus-5-5", true),
        ("claude-opus-5", false),
        ("opus-5", false),
    ] {
        let model = id(model);
        assert_eq!(
            requires_claude_mandatory_adaptive_thinking(model),
            mandatory,
            "{model:?}"
        );
        assert!(supports_claude_adaptive_thinking(model), "{model:?}");
        assert!(supports_claude_1m_context(model), "{model:?}");
        assert!(supports_claude_native_xhigh_effort(model), "{model:?}");
        assert!(supports_claude_native_max_effort(model), "{model:?}");
        assert!(supports_claude_fast_mode(model), "{model:?}");
    }
}

#[test]
fn downgrades_explicit_xhigh_opt_outs() {
    // Opus 4.6 has native max but no native xhigh.
    let model = id("claude-opus-4-6");
    assert_eq!(
        clamp_thinking_level(model, true, ThinkingLevel::Xhigh),
        ThinkingLevel::High
    );
    assert_eq!(
        resolve_anthropic_thinking_effort(model, true, Some(ThinkingLevel::Xhigh)),
        AnthropicEffort::High
    );
}

#[test]
fn honors_canonical_fable_capabilities_when_catalog_reasoning_is_stale() {
    let model = canonical("company-fable", "claude-fable-5");
    assert!(supported_thinking_levels(model, false).contains(&ThinkingLevel::Max));
    assert_eq!(
        clamp_thinking_level(model, false, ThinkingLevel::Max),
        ThinkingLevel::Max
    );
}

#[test]
fn models_without_native_extended_efforts_clamp_to_high() {
    let model = id("claude-sonnet-4-5");
    assert_eq!(
        supported_thinking_levels(model, true),
        vec![
            ThinkingLevel::Off,
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ]
    );
    assert_eq!(
        resolve_anthropic_thinking_effort(model, true, Some(ThinkingLevel::Max)),
        AnthropicEffort::High
    );
    assert_eq!(
        supported_thinking_levels(model, false),
        vec![ThinkingLevel::Off]
    );
}

#[test]
fn honors_route_effort_restrictions_and_remapping() {
    let cases = [
        (
            "claude-opus-4.6-1m",
            true,
            vec![(ThinkingLevel::Xhigh, None), (ThinkingLevel::Max, None)],
            Some(ThinkingLevel::Max),
            AnthropicEffort::High,
        ),
        (
            "claude-opus-4.7-1m-internal",
            true,
            vec![(ThinkingLevel::Xhigh, Some(AnthropicEffort::Xhigh))],
            Some(ThinkingLevel::Max),
            AnthropicEffort::Xhigh,
        ),
        (
            "claude-fable-5",
            false,
            vec![(ThinkingLevel::Xhigh, None), (ThinkingLevel::Max, None)],
            Some(ThinkingLevel::Xhigh),
            AnthropicEffort::High,
        ),
        (
            "claude-fable-5",
            false,
            vec![(ThinkingLevel::Medium, None)],
            None,
            AnthropicEffort::High,
        ),
        (
            "claude-fable-5",
            false,
            vec![(ThinkingLevel::Medium, Some(AnthropicEffort::Low))],
            None,
            AnthropicEffort::Low,
        ),
    ];
    for (model_id, reasoning, mapping, requested, expected) in cases {
        let mapping = mapping.into_iter().collect();
        let model = ClaudeModelRef {
            thinking_level_map: Some(&mapping),
            ..id(model_id)
        };
        assert_eq!(
            resolve_anthropic_thinking_effort(model, reasoning, requested),
            expected,
            "{model:?}, {requested:?}"
        );
    }
}

#[test]
fn route_effort_map_replaces_family_defaults_and_clamps_lower_gaps_upward() {
    let empty = ThinkingLevelMap::new();
    let model = ClaudeModelRef {
        thinking_level_map: Some(&empty),
        ..id("claude-opus-5")
    };
    assert_eq!(
        supported_thinking_levels(model, /*reasoning*/ true),
        vec![
            ThinkingLevel::Off,
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
        ]
    );
    let mapping = ThinkingLevelMap::from([(ThinkingLevel::Minimal, None)]);
    let model = ClaudeModelRef {
        thinking_level_map: Some(&mapping),
        ..model
    };
    assert_eq!(
        clamp_thinking_level(model, /*reasoning*/ true, ThinkingLevel::Minimal),
        ThinkingLevel::Low
    );
}

#[test]
fn thinking_effort_uses_the_profile_default_when_none_is_requested() {
    let cases = [
        ("claude-haiku-5-5", AnthropicEffort::Medium),
        ("claude-opus-5-5", AnthropicEffort::Medium),
        ("claude-sonnet-5-5", AnthropicEffort::High),
        ("claude-fable-5", AnthropicEffort::Medium),
        ("claude-opus-5", AnthropicEffort::High),
    ];
    for (model, expected) in cases {
        assert_eq!(
            resolve_anthropic_thinking_effort(id(model), true, None),
            expected,
            "{model}"
        );
    }
    assert_eq!(
        resolve_anthropic_thinking_effort(id("claude-opus-5"), true, Some(ThinkingLevel::Minimal)),
        AnthropicEffort::Low
    );
    assert_eq!(
        resolve_anthropic_thinking_effort(id("claude-opus-5"), true, Some(ThinkingLevel::Xhigh)),
        AnthropicEffort::Xhigh
    );
}

#[test]
fn maps_anthropic_stop_reasons() {
    let cases = [
        ("end_turn", StopReason::Stop),
        ("pause_turn", StopReason::Stop),
        ("compaction", StopReason::Stop),
        ("stop_sequence", StopReason::Stop),
        ("max_tokens", StopReason::Length),
        ("model_context_window_exceeded", StopReason::Length),
        ("tool_use", StopReason::ToolUse),
        ("refusal", StopReason::Error),
        ("sensitive", StopReason::Error),
    ];
    for (reason, expected) in cases {
        assert_eq!(
            map_anthropic_stop_reason(Some(reason)),
            Ok(expected),
            "{reason}"
        );
    }
    assert_eq!(
        map_anthropic_stop_reason(Some("other")),
        Err("Unhandled stop reason: other".to_string())
    );
    assert_eq!(
        map_anthropic_stop_reason(None),
        Err("Unhandled stop reason: undefined".to_string())
    );
}

fn assistant(content: Vec<AssistantBlock>) -> Message {
    Message::Assistant(AssistantMessage {
        content,
        api: ANTHROPIC_MESSAGES_API.to_string(),
        provider: "anthropic".to_string(),
        model: "claude-opus-5".to_string(),
        response_model: None,
        response_id: None,
        provider_replay: None,
        turn_id: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        end_turn: None,
        error_message: None,
        error_code: None,
        error_type: None,
        error_body: None,
        timestamp: 0,
    })
}

fn user(text: &str) -> Message {
    Message::User(UserMessage {
        content: UserContent::Text(text.to_string()),
        timestamp: 0,
        runtime_context_carrier: None,
        runtime_context_carrier_retained: None,
    })
}

fn text(text: &str) -> AssistantBlock {
    AssistantBlock::Text(TextContent {
        text: text.to_string(),
        text_signature: None,
    })
}

#[test]
fn removes_trailing_prefills_but_keeps_completed_tool_use_turns() {
    let tool_call = AssistantBlock::ToolCall(ToolCall {
        is_async: false,
        id: "call-1".to_string(),
        name: "read".to_string(),
        arguments: serde_json::Map::new(),
        thought_signature: None,
        execution_mode: None,
    });
    let mut context = Context {
        system_prompt: None,
        messages: vec![
            user("hi"),
            assistant(vec![tool_call.clone()]),
            assistant(vec![text("prefill")]),
        ],
        tools: None,
    };
    prepare_claude_no_prefill_request_context(id("claude-opus-5"), &mut context);
    assert_eq!(
        context.messages,
        vec![user("hi"), assistant(vec![tool_call])]
    );

    let mut older = Context {
        system_prompt: None,
        messages: vec![user("hi"), assistant(vec![text("prefill")])],
        tools: None,
    };
    let unchanged = older.clone();
    prepare_claude_no_prefill_request_context(id("claude-sonnet-4-5"), &mut older);
    assert_eq!(older, unchanged);
}

#[test]
fn claude5_requests_drop_sampling_and_service_tier() {
    let params = || {
        serde_json::json!({
            "temperature": 0.5,
            "top_p": 0.9,
            "top_k": 5,
            "service_tier": "auto",
            "max_tokens": 10,
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    };

    let mut opus = params();
    apply_claude_request_contract(&mut opus, id("claude-opus-5"));
    assert_eq!(
        serde_json::Value::Object(opus),
        serde_json::json!({ "max_tokens": 10 })
    );

    let mut opus_4_7 = params();
    apply_claude_request_contract(&mut opus_4_7, id("claude-opus-4-7"));
    assert_eq!(
        serde_json::Value::Object(opus_4_7),
        serde_json::json!({ "service_tier": "auto", "max_tokens": 10 })
    );

    let mut sonnet_4_5 = params();
    apply_claude_request_contract(&mut sonnet_4_5, id("claude-sonnet-4-5"));
    assert_eq!(sonnet_4_5, params());
}

fn replay<'a>(provider: &'a str, model_id: &'a str) -> ReplayModelRef<'a> {
    ReplayModelRef {
        provider: Some(provider),
        api: Some(ANTHROPIC_MESSAGES_API),
        model_id: Some(model_id),
        ..ReplayModelRef::default()
    }
}

#[test]
fn model_bound_thinking_replay_follows_the_proven_moves() {
    let cases = [
        (
            "claude-sonnet-4-5",
            "claude-sonnet-4-6",
            ThinkingReplayMode::Default,
        ),
        (
            "claude-opus-5",
            "claude-opus-5",
            ThinkingReplayMode::Preserve,
        ),
        ("claude-opus-5", "claude-sonnet-5", ThinkingReplayMode::Drop),
        (
            "claude-opus-5",
            "claude-fable-5-1",
            ThinkingReplayMode::Preserve,
        ),
        (
            "claude-sonnet-4-5",
            "claude-fable-5-1",
            ThinkingReplayMode::Preserve,
        ),
        (
            "claude-sonnet-5-5",
            "claude-fable-5-1",
            ThinkingReplayMode::Drop,
        ),
        (
            "claude-haiku-5-5",
            "claude-fable-5-1",
            ThinkingReplayMode::Drop,
        ),
        (
            "claude-fable-5-1",
            "claude-fable-5-2",
            ThinkingReplayMode::Preserve,
        ),
        (
            "claude-haiku-5-5",
            "claude-fable-5-2",
            ThinkingReplayMode::Preserve,
        ),
        (
            "claude-fable-5-2",
            "claude-fable-5-1",
            ThinkingReplayMode::Drop,
        ),
        (
            "claude-fable-5-2",
            "claude-opus-5-5",
            ThinkingReplayMode::Drop,
        ),
        (
            "claude-sonnet-5",
            "claude-sonnet-5-5",
            ThinkingReplayMode::Preserve,
        ),
        (
            "claude-sonnet-4-5",
            "claude-sonnet-5-5",
            ThinkingReplayMode::Preserve,
        ),
        (
            "claude-opus-5",
            "claude-sonnet-5-5",
            ThinkingReplayMode::Drop,
        ),
        (
            "claude-sonnet-5-5",
            "claude-opus-5",
            ThinkingReplayMode::Drop,
        ),
    ];
    for (source, target, expected) in cases {
        assert_eq!(
            resolve_model_bound_thinking_replay_mode(
                replay("anthropic", source),
                replay("anthropic", target)
            ),
            expected,
            "{source} -> {target}"
        );
    }
}

#[test]
fn model_bound_thinking_replay_keeps_same_route_deployments() {
    let source = replay("foundry", "company-model");
    let target = ReplayModelRef {
        canonical_model_id: Some("claude-opus-5"),
        ..replay("foundry", "company-model")
    };
    assert_eq!(
        resolve_model_bound_thinking_replay_mode(source, target),
        ThinkingReplayMode::Preserve
    );

    // A different response model proves the backing identity.
    let answered_by_sonnet = ReplayModelRef {
        response_model_id: Some("claude-sonnet-5"),
        ..source
    };
    assert_eq!(
        resolve_model_bound_thinking_replay_mode(answered_by_sonnet, target),
        ThinkingReplayMode::Drop
    );
}

#[test]
fn fable52_always_thinks_and_starts_at_high() {
    let model = id("claude-fable-5-2");
    assert!(requires_claude_mandatory_adaptive_thinking(model));
    assert!(supports_claude_1m_context(model));
    assert!(requires_claude_default_sampling(model));
    assert!(supports_claude_fast_mode(model));
    assert_eq!(
        [
            None,
            Some(ThinkingLevel::Low),
            Some(ThinkingLevel::Xhigh),
            Some(ThinkingLevel::Max),
        ]
        .map(|level| resolve_anthropic_thinking_effort(model, true, level)),
        [
            AnthropicEffort::High,
            AnthropicEffort::Low,
            AnthropicEffort::Xhigh,
            AnthropicEffort::Max,
        ]
    );
}
