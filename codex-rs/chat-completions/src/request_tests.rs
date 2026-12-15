use super::*;
use crate::test_support::assistant;
use crate::test_support::input_text;
use crate::test_support::model;
use crate::test_support::tool_call;
use crate::test_support::tool_result;
use crate::test_support::user;
use crate::test_support::with_compat;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::Tool;
use pretty_assertions::assert_eq;

fn build(
    model: &CompletionsModel,
    context: &codex_protocol::conversation::Context,
    options: &RequestOptions,
) -> CompletionsRequest {
    build_request(model, context, options).expect("the request builds")
}

fn read_tool() -> Tool {
    Tool {
        name: "read".to_string(),
        description: "Reads a file".to_string(),
        parameters: json!({ "type": "object", "properties": {} }),
    }
}

fn context(messages: Vec<Message>, tools: Option<Vec<Tool>>) -> Context {
    Context {
        system_prompt: Some("Be brief.".to_string()),
        messages,
        tools,
    }
}

fn reasoning(model: CompletionsModel) -> CompletionsModel {
    CompletionsModel {
        reasoning: true,
        ..model
    }
}

fn options(level: Option<&str>) -> RequestOptions {
    RequestOptions {
        reasoning: level.map(str::to_string),
        thinking_level: level.map(str::to_string),
        session_id: Some("session-1".to_string()),
        ..RequestOptions::default()
    }
}

#[test]
fn an_openai_request_streams_usage_stores_nothing_and_keys_the_prompt_cache() {
    let model = reasoning(model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    ));
    let request = build(
        &model,
        &context(vec![user("hi")], Some(vec![read_tool()])),
        &options(Some("medium")),
    );
    assert_eq!(
        Value::Object(request.payload),
        json!({
            "model": "gpt-5.1",
            "messages": [
                { "role": "developer", "content": "Be brief." },
                { "role": "user", "content": "hi" },
            ],
            "stream": true,
            "stream_options": { "include_usage": true },
            "store": false,
            "prompt_cache_key": "session-1",
            "tools": [{ "type": "function", "function": {
                "name": "read",
                "description": "Reads a file",
                "parameters": {
                    "type": "object",
                    "properties": {},
                    "required": [],
                    "additionalProperties": false,
                },
                "strict": true,
            }}],
            "reasoning_effort": "medium",
        })
    );
    assert!(request.emit_reasoning);
}

#[test]
fn schema_map_names_are_not_dynamic_keywords_but_nested_keywords_are_rejected() {
    let model = model("custom", "m", "https://example.com/v1", "custom");
    for container in [
        "$defs",
        "definitions",
        "dependentSchemas",
        "dependencies",
        "patternProperties",
        "properties",
    ] {
        let parameters = json!({
            "type": "object",
            (container): {
                "$dynamicRef": { "type": "string" },
                "$dynamicAnchor": { "type": "string" },
            },
        });
        let valid = Tool {
            parameters,
            ..read_tool()
        };
        let invalid = Tool {
            name: "invalid".to_string(),
            parameters: json!({
                "type": "object",
                (container): { "nested": { "$dynamicRef": "#x" } },
            }),
            ..read_tool()
        };
        let request = build(
            &model,
            &context(vec![user("hi")], Some(vec![valid, invalid])),
            &options(None),
        );
        // The valid tool survives projection; the nested keyword drops the other.
        let names: Vec<&Value> = request.payload["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|tool| &tool["function"]["name"])
            .collect();
        assert_eq!(names, vec![&json!("read")], "{container}");
    }
}

#[test]
fn reasoning_off_sends_none_and_emits_no_reasoning() {
    let model = reasoning(model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    ));
    let request = build(
        &model,
        &context(vec![user("hi")], None),
        &options(Some("off")),
    );
    assert_eq!(request.payload["reasoning_effort"], json!("none"));
    assert!(!request.emit_reasoning);
}

#[test]
fn an_effort_is_sent_only_where_the_model_takes_one() {
    let proxied = reasoning(model("custom", "m", "https://example.com/v1", "custom"));
    let without = build(
        &proxied,
        &context(vec![user("hi")], None),
        &options(Some("high")),
    );
    assert_eq!(without.payload.get("reasoning_effort"), None);
    let declared = with_compat(proxied, json!({ "supportsReasoningEffort": true }));
    let with = build(
        &declared,
        &context(vec![user("hi")], None),
        &options(Some("high")),
    );
    assert_eq!(with.payload["reasoning_effort"], json!("high"));
    // Without a level asked for, the managed transport reasons at high.
    let unset = build(&declared, &context(vec![user("hi")], None), &options(None));
    assert_eq!(unset.payload["reasoning_effort"], json!("high"));
    assert!(unset.emit_reasoning);
}

#[test]
fn provider_wrappers_disable_native_thinking_when_asked() {
    for (provider, id, url, class) in [
        (
            "deepseek",
            "deepseek-v4-pro",
            "https://api.deepseek.com",
            "deepseek-native",
        ),
        (
            "xiaomi",
            "mimo-v2.5",
            "https://api.xiaomimimo.com/v1",
            "xiaomi-native",
        ),
        (
            "zai",
            "glm-5.1",
            "https://api.z.ai/api/paas/v4",
            "zai-native",
        ),
    ] {
        let model = reasoning(model(provider, id, url, class));
        let request = build(
            &model,
            &context(vec![user("hi")], None),
            &options(Some("off")),
        );
        assert_eq!(
            (
                request.payload.get("thinking"),
                request.payload.get("reasoning_effort"),
                request.emit_reasoning,
            ),
            (Some(&json!({ "type": "disabled" })), None, false),
            "{provider}",
        );
    }
}

#[test]
fn qwen_and_together_switch_thinking_on_and_off() {
    let local = |format: &str| {
        with_compat(
            reasoning(model("vllm", "qwen3", "http://127.0.0.1:8000/v1", "local")),
            json!({ "thinkingFormat": format }),
        )
    };
    let chat_template = build(
        &local("qwen-chat-template"),
        &context(vec![user("hi")], None),
        &options(Some("off")),
    );
    assert_eq!(
        chat_template.payload["chat_template_kwargs"],
        json!({ "enable_thinking": false })
    );
    let top_level = build(
        &local("qwen"),
        &context(vec![user("hi")], None),
        &options(Some("high")),
    );
    assert_eq!(top_level.payload["enable_thinking"], json!(true));
    let together = build(
        &local("together"),
        &context(vec![user("hi")], None),
        &options(Some("high")),
    );
    assert_eq!(together.payload["reasoning"], json!({ "enabled": true }));
}

#[test]
fn the_models_output_limit_is_sent_and_a_proxy_keeps_it_within_the_context() {
    let mut moonshot = model(
        "moonshot",
        "kimi",
        "https://api.moonshot.ai/v1",
        "moonshot-native",
    );
    moonshot.max_tokens = Some(8_000);
    let context = context(vec![user("hi")], None);
    assert_eq!(
        build(&moonshot, &context, &options(None)).payload["max_tokens"],
        json!(8_000)
    );
    let asked = RequestOptions {
        max_tokens: Some(32_000),
        ..options(None)
    };
    assert_eq!(
        build(&moonshot, &context, &asked).payload["max_tokens"],
        json!(8_000)
    );
    moonshot.context_window = Some(1_000);
    assert_eq!(
        build(&moonshot, &context, &options(None)).payload["max_tokens"],
        json!(995)
    );
    // A reasoning model with no room left fails before the request is sent.
    let mut full = reasoning(moonshot);
    full.context_window = Some(10);
    assert!(matches!(
        build_request(&full, &context, &options(Some("high"))),
        Err(BuildError::ContextWindowExceeded(_))
    ));
}

#[test]
fn tool_history_without_tools_sends_an_empty_tools_list_except_to_proxies() {
    let openai = model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    );
    let messages = |model: &CompletionsModel| {
        vec![
            user("go"),
            Message::Assistant(assistant(
                model,
                vec![tool_call("call_1", "read", json!({}))],
            )),
            tool_result("call_1", "read", vec![input_text("ok")]),
        ]
    };
    let native = build(&openai, &context(messages(&openai), None), &options(None));
    assert_eq!(native.payload["tools"], json!([]));
    let groq = model(
        "groq",
        "llama",
        "https://api.groq.com/openai/v1",
        "groq-native",
    );
    let proxy = build(
        &groq,
        &context(messages(&groq), Some(vec![read_tool()])),
        &options(None),
    );
    assert_eq!(proxy.payload["tool_choice"], json!("auto"));
    let proxy = build(&groq, &context(messages(&groq), None), &options(None));
    assert_eq!(proxy.payload.get("tools"), None);
}

#[test]
fn openrouter_marks_cache_breakpoints_and_sends_its_reasoning_object() {
    let model = reasoning(model(
        "openrouter",
        "anthropic/claude-sonnet-5",
        "https://openrouter.ai/api/v1",
        "openrouter",
    ));
    let request = build(
        &model,
        &context(vec![user("first"), user("second")], Some(vec![read_tool()])),
        &options(Some("high")),
    );
    let marker = json!({ "type": "ephemeral" });
    assert_eq!(request.payload["tools"][0]["cache_control"], marker);
    assert_eq!(
        request.payload["messages"],
        json!([
            { "role": "system", "content": [{ "type": "text", "text": "Be brief.", "cache_control": marker }] },
            { "role": "user", "content": "first" },
            { "role": "user", "content": [{ "type": "text", "text": "second", "cache_control": marker }] },
        ])
    );
    assert_eq!(request.payload["reasoning"], json!({ "effort": "high" }));
    assert_eq!(request.payload.get("reasoning_effort"), None);
}

#[test]
fn gpt_55_tools_drop_the_effort_field_on_openais_endpoint() {
    let model = reasoning(model(
        "openai",
        "gpt-5.5",
        "https://api.openai.com/v1",
        "openai-public",
    ));
    let with_tools = build(
        &model,
        &context(vec![user("hi")], Some(vec![read_tool()])),
        &options(Some("high")),
    );
    assert_eq!(with_tools.payload.get("reasoning_effort"), None);
    let without = build(
        &model,
        &context(vec![user("hi")], None),
        &options(Some("high")),
    );
    assert_eq!(without.payload["reasoning_effort"], json!("high"));
}

#[test]
fn long_retention_asks_for_the_documented_cache_lifetime() {
    let long = RequestOptions {
        cache_retention: CacheRetention::Long,
        ..options(None)
    };
    let context = context(vec![user("hi")], None);
    let gpt_51 = model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    );
    assert_eq!(
        build(&gpt_51, &context, &long).payload["prompt_cache_retention"],
        json!("24h")
    );
    let gpt_56 = model(
        "openai",
        "gpt-5.6",
        "https://api.openai.com/v1",
        "openai-public",
    );
    assert_eq!(
        build(&gpt_56, &context, &long).payload["prompt_cache_options"],
        json!({ "ttl": "30m" })
    );
    let none = RequestOptions {
        cache_retention: CacheRetention::None,
        ..options(None)
    };
    assert_eq!(
        build(&gpt_51, &context, &none)
            .payload
            .get("prompt_cache_key"),
        None
    );
}

#[test]
fn a_reply_without_calls_asks_for_tool_choice_none() {
    let openai = model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    );
    let request = build(
        &openai,
        &context(vec![user("go")], Some(vec![read_tool()])),
        &RequestOptions {
            tool_choice: Some("none".to_string()),
            ..options(None)
        },
    );
    assert_eq!(request.payload["tool_choice"], json!("none"));
    let without_tools = build(
        &openai,
        &context(vec![user("go")], None),
        &RequestOptions {
            tool_choice: Some("none".to_string()),
            ..options(None)
        },
    );
    assert_eq!(without_tools.payload.get("tool_choice"), None);
}
