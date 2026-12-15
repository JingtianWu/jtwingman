// How a Messages request is built from the contract's context.

use super::*;
use crate::test_messages::assistant;
use crate::test_messages::text;
use crate::test_messages::thinking;
use crate::test_messages::tool_call;
use crate::test_messages::tool_result;
use crate::test_messages::user;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::Tool;
use pretty_assertions::assert_eq;

fn model(id: &str) -> AnthropicModel {
    AnthropicModel {
        provider: "anthropic".to_string(),
        id: id.to_string(),
        canonical_model_id: None,
        reasoning: true,
        input: vec![InputModality::Text],
        max_tokens: 4096,
        base_url: "https://api.anthropic.com".to_string(),
    }
}

/// Adaptive thinking as a direct API-key request sends it.
fn adaptive_summarized() -> Value {
    json!({
        "type": "adaptive",
        "display": "summarized",
        "block_binding": { "prefix_mismatch_behavior": "drop_block" },
    })
}

fn cached_text(text: &str) -> Value {
    json!([{ "type": "text", "text": text, "cache_control": { "type": "ephemeral" } }])
}

fn deployment(id: &str, canonical_model_id: &str) -> AnthropicModel {
    AnthropicModel {
        canonical_model_id: Some(canonical_model_id.to_string()),
        reasoning: false,
        ..model(id)
    }
}

fn hello() -> Context {
    Context {
        system_prompt: None,
        messages: vec![user("hello")],
        tools: None,
    }
}

fn simple_payload(model: &AnthropicModel, options: SimpleOptions, context: &Context) -> Value {
    raw_payload(model, resolve_simple_options(model, options), context)
}

fn raw_payload(model: &AnthropicModel, options: AnthropicOptions, context: &Context) -> Value {
    Value::Object(
        build_request(model, context, options)
            .expect("builds")
            .payload,
    )
}

fn reasoning(level: ThinkingLevel) -> SimpleOptions {
    SimpleOptions {
        reasoning: Some(level),
        ..SimpleOptions::default()
    }
}

fn previous_turn_with_thinking(model_id: &str) -> Context {
    let mut previous = assistant(vec![
        thinking(&"private reasoning ".repeat(1_000), Some("sig_old")),
        text("Visible answer."),
    ]);
    previous.model = model_id.to_string();
    Context {
        system_prompt: None,
        messages: vec![Message::Assistant(previous), user("again")],
        tools: None,
    }
}

fn tool(name: &str, parameters: Value) -> Tool {
    Tool {
        name: name.to_string(),
        description: format!("{name} description"),
        parameters,
    }
}

#[test]
fn forwards_the_system_prompt_without_changing_the_context() {
    let context = Context {
        system_prompt: Some("You are JT.\nRespond in 中文.\n".to_string()),
        ..hello()
    };
    let original = context.clone();
    let payload = raw_payload(
        &model("claude-sonnet-4-6"),
        AnthropicOptions::default(),
        &context,
    );
    assert_eq!(
        payload,
        json!({
            "model": "claude-sonnet-4-6",
            "system": cached_text("You are JT.\nRespond in 中文.\n"),
            "messages": [{ "role": "user", "content": cached_text("hello") }],
            "max_tokens": 4096,
            "stream": true,
        })
    );
    assert_eq!(context, original);
}

#[test]
fn omits_absent_or_empty_system_prompts() {
    for system_prompt in [None, Some(String::new())] {
        let context = Context {
            system_prompt,
            ..hello()
        };
        assert_eq!(
            raw_payload(
                &model("claude-sonnet-4-6"),
                AnthropicOptions::default(),
                &context,
            ),
            json!({
                "model": "claude-sonnet-4-6",
                "messages": [{ "role": "user", "content": cached_text("hello") }],
                "max_tokens": 4096,
                "stream": true,
            })
        );
    }
}

#[test]
fn omits_completed_turn_thinking_by_thinking_mode() {
    let context = Context {
        system_prompt: None,
        messages: vec![
            user("hello"),
            Message::Assistant(assistant(vec![
                thinking("private reasoning", Some("sig_1")),
                text("Visible answer."),
            ])),
            user("again"),
        ],
        tools: None,
    };
    let unset = raw_payload(
        &model("claude-sonnet-4-6"),
        AnthropicOptions::default(),
        &context,
    );
    assert_eq!(unset.get("thinking"), None);
    assert_eq!(
        unset["messages"][1]["content"],
        json!([{ "type": "text", "text": "Visible answer." }])
    );

    let disabled = raw_payload(
        &model("claude-sonnet-4-6"),
        AnthropicOptions {
            thinking_enabled: Some(false),
            ..AnthropicOptions::default()
        },
        &context,
    );
    assert_eq!(disabled["thinking"], json!({ "type": "disabled" }));
}

#[test]
fn does_not_infer_prompt_tokens_when_clamping_the_output_limit() {
    let haiku = AnthropicModel {
        max_tokens: 512,
        ..model("claude-haiku-4-5")
    };
    let payload = simple_payload(
        &haiku,
        SimpleOptions {
            max_tokens: Some(512),
            reasoning: Some(ThinkingLevel::Off),
            ..SimpleOptions::default()
        },
        &previous_turn_with_thinking("claude-haiku-4-5"),
    );
    assert_eq!(payload["max_tokens"], json!(512));
}

#[test]
fn clamps_explicit_output_requests_to_the_model_limit() {
    let opus = AnthropicModel {
        max_tokens: 512,
        ..model("claude-opus-4-5")
    };
    let payload = simple_payload(
        &opus,
        SimpleOptions {
            max_tokens: Some(5_000),
            reasoning: Some(ThinkingLevel::Off),
            ..SimpleOptions::default()
        },
        &previous_turn_with_thinking("claude-opus-4-5"),
    );
    assert_eq!(payload["max_tokens"], json!(512));
}

#[test]
fn restores_the_caller_output_cap_when_thinking_cannot_fit() {
    let haiku = AnthropicModel {
        max_tokens: 500,
        ..model("claude-haiku-4-5")
    };
    let mut tool_turn = assistant(vec![
        thinking(&"private reasoning ".repeat(1_000), Some("sig_tool")),
        tool_call("call_1", "lookup"),
    ]);
    tool_turn.model = haiku.id.clone();
    tool_turn.stop_reason = StopReason::ToolUse;
    let context = Context {
        system_prompt: None,
        messages: vec![
            Message::Assistant(tool_turn),
            tool_result(
                "call_1",
                "lookup",
                vec![crate::test_messages::input_text("42")],
                false,
            ),
        ],
        tools: None,
    };
    let payload = simple_payload(
        &haiku,
        SimpleOptions {
            max_tokens: Some(32),
            reasoning: Some(ThinkingLevel::Low),
            ..SimpleOptions::default()
        },
        &context,
    );
    assert_eq!(payload["max_tokens"], json!(32));
    assert_eq!(payload["thinking"], json!({ "type": "disabled" }));
}

#[test]
fn strips_fable_thinking_when_replay_targets_another_claude_model() {
    let mut fable_turn = assistant(vec![
        thinking("model-bound thought", Some("sig_model_bound")),
        text("visible answer"),
    ]);
    fable_turn.model = "claude-fable-5".to_string();
    let context = Context {
        system_prompt: None,
        messages: vec![
            user("hello"),
            Message::Assistant(fable_turn),
            user("continue"),
        ],
        tools: None,
    };
    let payload = raw_payload(
        &model("claude-opus-4-8"),
        AnthropicOptions {
            thinking_enabled: Some(true),
            ..AnthropicOptions::default()
        },
        &context,
    );
    assert_eq!(
        payload["messages"][1]["content"],
        json!([{ "type": "text", "text": "visible answer" }])
    );
}

#[test]
fn maps_claude_4_6_efforts() {
    for (level, effort) in [(ThinkingLevel::Xhigh, "high"), (ThinkingLevel::Max, "max")] {
        let payload = simple_payload(&model("claude-sonnet-4-6"), reasoning(level), &hello());
        assert_eq!(
            payload["output_config"],
            json!({ "effort": effort }),
            "{level:?}"
        );
    }
}

#[test]
fn sends_pooled_fable_effort_and_keeps_its_routed_model_id() {
    let id = "Claude Gateway/claude-fable-5-1";
    for (level, effort) in [
        (None, "medium"),
        (Some(ThinkingLevel::Low), "low"),
        (Some(ThinkingLevel::Medium), "medium"),
        (Some(ThinkingLevel::High), "high"),
        (Some(ThinkingLevel::Xhigh), "xhigh"),
        (Some(ThinkingLevel::Max), "max"),
    ] {
        let payload = simple_payload(
            &AnthropicModel {
                provider: "proxy".to_string(),
                ..model(id)
            },
            SimpleOptions {
                reasoning: level,
                ..SimpleOptions::default()
            },
            &hello(),
        );
        assert_eq!(payload["model"], json!(id));
        assert_eq!(payload["thinking"]["type"], json!("adaptive"));
        assert_eq!(
            payload["output_config"],
            json!({ "effort": effort }),
            "{level:?}"
        );
    }
}

#[test]
fn uses_the_claude_opus_5_adaptive_thinking_contract() {
    let opus = AnthropicModel {
        max_tokens: 128_000,
        ..deployment("prod-opus", "claude-opus-5")
    };
    let context = Context {
        system_prompt: None,
        messages: vec![
            user("hello"),
            Message::Assistant(assistant(vec![text("prefill")])),
        ],
        tools: None,
    };
    let payload = simple_payload(&opus, SimpleOptions::default(), &context);
    assert_eq!(
        payload["messages"],
        json!([{ "role": "user", "content": cached_text("hello") }])
    );
    assert_eq!(payload["thinking"], adaptive_summarized());
    assert_eq!(payload["output_config"], json!({ "effort": "high" }));
}

#[test]
fn uses_mandatory_adaptive_thinking_for_canonical_deployments() {
    let cases = [
        (deployment("prod-primary", "claude-fable-5"), None, "medium"),
        (
            AnthropicModel {
                max_tokens: 128_000,
                ..deployment("prod-mythos", "claude-mythos-5")
            },
            Some(ThinkingLevel::Off),
            "low",
        ),
        (
            deployment("prod-mythos-preview", "claude-mythos-preview"),
            None,
            "high",
        ),
        (
            AnthropicModel {
                reasoning: true,
                ..deployment("prod-mythos-preview", "claude-mythos-preview")
            },
            Some(ThinkingLevel::Max),
            "high",
        ),
    ];
    for (deployment, level, effort) in cases {
        let payload = simple_payload(
            &deployment,
            SimpleOptions {
                reasoning: level,
                ..SimpleOptions::default()
            },
            &hello(),
        );
        assert_eq!(payload["thinking"], adaptive_summarized(), "{deployment:?}");
        assert_eq!(
            payload["output_config"],
            json!({ "effort": effort }),
            "{deployment:?}"
        );
    }
}

#[test]
fn resolves_thinking_as_disabled_when_the_legacy_budget_is_below_the_minimum() {
    for (max_tokens, level) in [(1024, ThinkingLevel::Minimal), (1500, ThinkingLevel::Low)] {
        let haiku = AnthropicModel {
            max_tokens,
            ..model("claude-haiku-4-5")
        };
        let payload = simple_payload(&haiku, reasoning(level), &hello());
        assert_eq!(
            payload["thinking"],
            json!({ "type": "disabled" }),
            "{level:?}"
        );
    }
}

#[test]
fn uses_budget_thinking_on_older_models() {
    let haiku = AnthropicModel {
        max_tokens: 64_000,
        ..model("claude-haiku-4-5")
    };
    let payload = simple_payload(
        &haiku,
        SimpleOptions {
            max_tokens: Some(4_096),
            reasoning: Some(ThinkingLevel::Medium),
            ..SimpleOptions::default()
        },
        &hello(),
    );
    assert_eq!(payload["max_tokens"], json!(4_096 + 8_192));
    assert_eq!(
        payload["thinking"],
        json!({ "type": "enabled", "budget_tokens": 8_192, "display": "summarized" })
    );
}

#[test]
fn normalizes_raw_manual_thinking_budgets_that_cannot_fit() {
    let haiku = AnthropicModel {
        max_tokens: 8192,
        ..model("claude-haiku-4-5")
    };
    let context = Context {
        system_prompt: None,
        messages: vec![user("hello")],
        tools: Some(vec![tool("lookup", json!({ "type": "object" }))]),
    };
    for (budget_tokens, max_tokens) in [(512, 8192), (1024, 1024)] {
        let payload = raw_payload(
            &haiku,
            AnthropicOptions {
                max_tokens: Some(max_tokens),
                thinking_enabled: Some(true),
                thinking_budget_tokens: Some(budget_tokens),
                tool_choice: Some(ToolChoice::Any),
                ..AnthropicOptions::default()
            },
            &context,
        );
        assert_eq!(payload["thinking"], json!({ "type": "disabled" }));
        assert_eq!(payload["tool_choice"], json!({ "type": "any" }));
    }
}

#[test]
fn does_not_infer_the_fable_contract_from_noncanonical_metadata() {
    let payload = simple_payload(
        &AnthropicModel {
            reasoning: false,
            ..model("prod-primary")
        },
        SimpleOptions::default(),
        &hello(),
    );
    assert_eq!(payload.get("thinking"), None);
}

#[test]
fn uses_canonical_claude_policy_for_deployment_aliases() {
    let payload = simple_payload(
        &deployment("production-claude", "claude-opus-4-8"),
        reasoning(ThinkingLevel::Xhigh),
        &hello(),
    );
    assert_eq!(payload["model"], json!("production-claude"));
    assert_eq!(payload["thinking"]["type"], json!("adaptive"));
    assert_eq!(payload["output_config"], json!({ "effort": "xhigh" }));
}

#[test]
fn normalizes_forced_fable_tool_choice_to_auto() {
    let payload = raw_payload(
        &model("claude-fable-5"),
        AnthropicOptions {
            thinking_enabled: Some(true),
            effort: Some(AnthropicEffort::High),
            tool_choice: Some(ToolChoice::Any),
            ..AnthropicOptions::default()
        },
        &hello(),
    );
    assert_eq!(payload["thinking"], adaptive_summarized());
    assert_eq!(payload["tool_choice"], json!({ "type": "auto" }));
}

#[test]
fn keeps_claude_fable_5_effort_when_catalog_reasoning_is_false() {
    let fable = AnthropicModel {
        reasoning: false,
        ..model("claude-fable-5")
    };
    for (level, effort) in [
        (ThinkingLevel::Off, "low"),
        (ThinkingLevel::High, "high"),
        (ThinkingLevel::Xhigh, "xhigh"),
    ] {
        let payload = simple_payload(&fable, reasoning(level), &hello());
        assert_eq!(payload["thinking"], adaptive_summarized());
        assert_eq!(
            payload["output_config"],
            json!({ "effort": effort }),
            "{level:?}"
        );
    }
}

#[test]
fn sonnet_5_5_replaces_disabled_thinking_with_between_tools_updates() {
    let payload = raw_payload(
        &model("claude-sonnet-5-5"),
        AnthropicOptions {
            thinking_enabled: Some(false),
            ..AnthropicOptions::default()
        },
        &hello(),
    );
    assert_eq!(payload["thinking"], json!({ "type": "between_tools" }));
}

#[test]
fn skips_unreadable_tools_while_keeping_healthy_siblings() {
    let context = Context {
        system_prompt: None,
        messages: vec![user("hello")],
        tools: Some(vec![
            tool(
                "invalid_required_tool",
                json!({
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": "query",
                }),
            ),
            tool(
                "healthy_tool",
                json!({
                    "type": "object",
                    "properties": { "query": { "$ref": "#/$defs/Query" } },
                    "$defs": { "Query": { "type": "string", "minLength": 1 } },
                    "required": ["query"],
                    "additionalProperties": false,
                }),
            ),
        ]),
    };
    let payload = raw_payload(
        &model("claude-sonnet-4-6"),
        AnthropicOptions::default(),
        &context,
    );
    assert_eq!(
        payload["tools"],
        json!([{
            "name": "healthy_tool",
            "description": "healthy_tool description",
            "input_schema": {
                "type": "object",
                "properties": { "query": { "$ref": "#/$defs/Query" } },
                "$defs": { "Query": { "type": "string", "minLength": 1 } },
                "required": ["query"],
                "additionalProperties": false,
            },
            "eager_input_streaming": true,
            "cache_control": { "type": "ephemeral" },
        }])
    );
}

#[test]
fn fails_locally_when_a_pinned_tool_is_skipped() {
    let context = Context {
        system_prompt: None,
        messages: vec![user("hello")],
        tools: Some(vec![
            tool("unreadable_tool", json!("not a schema")),
            tool(
                "healthy_tool",
                json!({ "type": "object", "properties": {} }),
            ),
        ]),
    };
    let result = build_request(
        &model("claude-sonnet-4-6"),
        &context,
        AnthropicOptions {
            tool_choice: Some(ToolChoice::Tool {
                name: "unreadable_tool".to_string(),
            }),
            ..AnthropicOptions::default()
        },
    );
    assert_eq!(
        result.map(|request| request.payload),
        Err(
            "Anthropic tool_choice requested unavailable tool \"unreadable_tool\" after schema conversion"
                .to_string()
        )
    );
}

#[test]
fn keeps_tool_bytes_stable_across_discovery_orders() {
    let tools = vec![
        tool(
            "zeta_lookup",
            json!({ "type": "object", "properties": { "value": { "type": "string" } } }),
        ),
        tool(
            "alpha_lookup",
            json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
        ),
    ];
    let payload_tools = |tools: Vec<Tool>| {
        let context = Context {
            system_prompt: None,
            messages: vec![user("hello")],
            tools: Some(tools),
        };
        raw_payload(
            &model("claude-sonnet-4-6"),
            AnthropicOptions::default(),
            &context,
        )["tools"]
            .clone()
    };
    let first = payload_tools(tools.clone());
    let reversed = payload_tools(tools.into_iter().rev().collect());
    assert_eq!(reversed, first);
    assert_eq!(first[0]["name"], json!("alpha_lookup"));
    assert_eq!(first[1]["name"], json!("zeta_lookup"));
}

#[test]
fn normalizes_tool_call_ids_for_anthropic() {
    let mut foreign = assistant(vec![tool_call("fc|item.7", "lookup")]);
    foreign.provider = "openai".to_string();
    foreign.api = "openai-responses".to_string();
    foreign.model = "gpt-6".to_string();
    let context = Context {
        system_prompt: None,
        messages: vec![
            user("look"),
            Message::Assistant(foreign),
            tool_result(
                "fc|item.7",
                "lookup",
                vec![crate::test_messages::input_text("42")],
                false,
            ),
        ],
        tools: None,
    };
    let payload = raw_payload(
        &model("claude-sonnet-4-6"),
        AnthropicOptions::default(),
        &context,
    );
    assert_eq!(
        payload["messages"][1]["content"][0]["id"],
        json!("fc_item_7")
    );
    assert_eq!(
        payload["messages"][2]["content"][0]["tool_use_id"],
        json!("fc_item_7")
    );
}

#[test]
fn one_call_at_most_and_a_reply_without_calls() {
    let context = Context {
        system_prompt: None,
        messages: vec![user("hello")],
        tools: Some(vec![tool("lookup", json!({ "type": "object" }))]),
    };
    let one_call = simple_payload(
        &model("claude-opus-5-5"),
        SimpleOptions {
            disable_parallel_tool_use: true,
            ..SimpleOptions::default()
        },
        &context,
    );
    assert_eq!(
        one_call["tool_choice"],
        json!({ "type": "auto", "disable_parallel_tool_use": true })
    );
    let no_call = simple_payload(
        &model("claude-opus-5-5"),
        SimpleOptions {
            tool_choice: Some(ToolChoice::None),
            disable_parallel_tool_use: true,
            ..SimpleOptions::default()
        },
        &context,
    );
    assert_eq!(no_call["tool_choice"], json!({ "type": "none" }));
    // Without tools nothing is asked for.
    let no_tools = simple_payload(
        &model("claude-opus-5-5"),
        SimpleOptions {
            disable_parallel_tool_use: true,
            ..SimpleOptions::default()
        },
        &hello(),
    );
    assert_eq!(no_tools.get("tool_choice"), None);
}

/// Anthropic searches the web with its own server tool, ahead of the client's tools.
#[test]
fn offers_anthropics_own_web_search_when_asked() {
    let context = Context {
        system_prompt: None,
        messages: vec![user("hello")],
        tools: Some(vec![tool(
            "lookup",
            json!({ "type": "object", "properties": {} }),
        )]),
    };
    let searching = SimpleOptions {
        web_search: true,
        ..SimpleOptions::default()
    };
    let payload = simple_payload(&model("claude-sonnet-4-6"), searching.clone(), &context);
    assert_eq!(
        payload["tools"][0],
        json!({ "type": "web_search_20250305", "name": "web_search" })
    );
    assert_eq!(payload["tools"][1]["name"], json!("lookup"));

    let alone = simple_payload(&model("claude-sonnet-4-6"), searching, &hello());
    assert_eq!(alone["tools"][0]["type"], json!("web_search_20250305"));

    let without = simple_payload(
        &model("claude-sonnet-4-6"),
        SimpleOptions::default(),
        &hello(),
    );
    assert_eq!(without.get("tools"), None);
}
