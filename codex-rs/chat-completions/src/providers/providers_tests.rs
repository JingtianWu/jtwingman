use super::*;
use crate::request::CacheRetention;
use crate::request::build_request;
use crate::test_support::assistant;
use crate::test_support::input_text;
use crate::test_support::model;
use crate::test_support::tool_call;
use crate::test_support::tool_result;
use crate::test_support::user;
use crate::test_support::with_compat;
use codex_protocol::conversation::Context;
use codex_protocol::conversation::Message;
use pretty_assertions::assert_eq;

fn reasoning_model(provider: &str, id: &str, base_url: &str, class: &str) -> CompletionsModel {
    CompletionsModel {
        reasoning: true,
        ..model(provider, id, base_url, class)
    }
}

fn options(conversation: &str, transport: Option<&str>) -> RequestOptions {
    RequestOptions {
        thinking_level: Some(conversation.to_string()),
        reasoning: transport.map(str::to_string),
        ..RequestOptions::default()
    }
}

/// A turn that called a tool, its result, and a follow-up.
fn tool_history(model: &CompletionsModel) -> Context {
    Context {
        system_prompt: None,
        messages: vec![
            user("go"),
            Message::Assistant(assistant(
                model,
                vec![tool_call("call_1", "read", serde_json::json!({}))],
            )),
            tool_result("call_1", "read", vec![input_text("ok")]),
            user("next"),
        ],
        tools: None,
    }
}

fn build(
    model: &CompletionsModel,
    context: &Context,
    options: &RequestOptions,
) -> Map<String, Value> {
    build_request(model, context, options)
        .expect("the request builds")
        .payload
}

fn assistant_message(payload: &Map<String, Value>) -> &Value {
    payload["messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message["role"] == "assistant")
        })
        .expect("an assistant message")
}

#[test]
fn deepseek_v4_switches_thinking_and_replays_reasoning_to_match() {
    let deepseek = reasoning_model(
        "deepseek",
        "deepseek-v4-pro",
        "https://api.deepseek.com",
        "deepseek-native",
    );
    let context = tool_history(&deepseek);
    let on = build(&deepseek, &context, &options("max", Some("max")));
    assert_eq!(
        (&on["thinking"], &on["reasoning_effort"]),
        (&json!({ "type": "enabled" }), &json!("max"))
    );
    assert_eq!(assistant_message(&on)["reasoning_content"], json!(""));
    let off = build(&deepseek, &context, &options("off", Some("off")));
    assert_eq!(
        (&off["thinking"], off.get("reasoning_effort")),
        (&json!({ "type": "disabled" }), None)
    );
    assert_eq!(assistant_message(&off).get("reasoning_content"), None);
}

#[test]
fn zai_streams_tools_and_maps_glm_efforts() {
    let glm_53 = reasoning_model(
        "zai",
        "glm-5.3",
        "https://api.z.ai/api/paas/v4",
        "zai-native",
    );
    let context = tool_history(&glm_53);
    let request = build(&glm_53, &context, &options("medium", Some("medium")));
    assert_eq!(
        (
            &request["tool_stream"],
            &request["reasoning_effort"],
            request.get("thinking")
        ),
        (&json!(true), &json!("high"), None)
    );
    let glm_51 = reasoning_model(
        "zai",
        "glm-5.1",
        "https://api.z.ai/api/paas/v4",
        "zai-native",
    );
    let off = build(&glm_51, &context, &options("off", Some("off")));
    assert_eq!(off["thinking"], json!({ "type": "disabled" }));
    let on = build(&glm_51, &context, &options("low", Some("low")));
    assert_eq!(
        (on.get("thinking"), on.get("reasoning_effort")),
        (None, None)
    );
}

#[test]
fn moonshots_always_thinking_models_send_their_own_effort_and_replay_tool_turns() {
    let k3 = model(
        "moonshot",
        "kimi-k3",
        "https://api.moonshot.ai/v1",
        "moonshot-native",
    );
    let request = build(&k3, &tool_history(&k3), &options("max", Some("max")));
    assert_eq!(
        (request.get("thinking"), &request["reasoning_effort"]),
        (None, &json!("max"))
    );
    assert_eq!(assistant_message(&request)["reasoning_content"], json!(""));
    let code = reasoning_model(
        "moonshot",
        "kimi-k2.7-code",
        "https://api.moonshot.ai/v1",
        "moonshot-native",
    );
    let request = build(&code, &tool_history(&code), &options("low", Some("low")));
    assert_eq!(
        (request.get("thinking"), request.get("reasoning_effort")),
        (None, None)
    );
}

#[test]
fn fireworks_kimi_and_longcat_set_anthropic_style_thinking() {
    let kimi = model(
        "fireworks",
        "accounts/fireworks/models/kimi-k2p6",
        "https://api.fireworks.ai/inference/v1",
        "default",
    );
    let request = build(&kimi, &tool_history(&kimi), &options("off", Some("off")));
    assert_eq!(request["thinking"], json!({ "type": "disabled" }));
    let longcat = reasoning_model(
        "longcat",
        "LongCat-Flash",
        "https://api.longcat.chat/openai/v1",
        "default",
    );
    let request = build(
        &longcat,
        &tool_history(&longcat),
        &options("high", Some("high")),
    );
    assert_eq!(
        (&request["thinking"], request.get("reasoning_effort")),
        (&json!({ "type": "enabled" }), None)
    );
}

#[test]
fn baseten_opt_in_models_switch_their_chat_template_and_start_off() {
    let glm = reasoning_model(
        "baseten",
        "zai-org/GLM-4.7",
        "https://inference.baseten.co/v1",
        "default",
    );
    let context = tool_history(&glm);
    let unset = build(&glm, &context, &RequestOptions::default());
    assert_eq!(
        unset["chat_template_args"],
        json!({ "enable_thinking": false })
    );
    let on = build(&glm, &context, &options("low", Some("low")));
    assert_eq!(on["chat_template_args"], json!({ "enable_thinking": true }));
}

#[test]
fn opencode_go_strips_kimi_reasoning_and_sends_its_session_header() {
    let kimi = with_compat(
        reasoning_model(
            "opencode-go",
            "kimi-k2.6",
            "https://opencode.ai/zen/go/v1",
            "default",
        ),
        json!({ "supportsReasoningEffort": true }),
    );
    let request = build(&kimi, &tool_history(&kimi), &options("high", Some("high")));
    assert_eq!(request.get("reasoning_effort"), None);
    assert_eq!(
        headers(&kimi, Some("session-1")),
        vec![("x-opencode-session", "session-1".to_string())]
    );
    let elsewhere = CompletionsModel {
        base_url: "https://proxy.example.com/v1".to_string(),
        ..kimi
    };
    assert_eq!(headers(&elsewhere, Some("session-1")), Vec::new());
    let flash = reasoning_model(
        "opencode-go",
        "deepseek-v4-flash",
        "https://opencode.ai/zen/go/v1",
        "default",
    );
    let request = build(&flash, &tool_history(&flash), &options("low", Some("low")));
    assert_eq!(request["reasoning_effort"], json!("low"));
}

#[test]
fn tencent_hy3_takes_two_effort_rungs() {
    let hy3 = with_compat(
        reasoning_model(
            "tencent-tokenhub",
            "hy3",
            "https://tokenhub.tencentmaas.com/v1",
            "default",
        ),
        json!({ "supportsReasoningEffort": true }),
    );
    let request = build(
        &hy3,
        &tool_history(&hy3),
        &options("medium", Some("medium")),
    );
    assert_eq!(request["reasoning_effort"], json!("high"));
    let off = build(&hy3, &tool_history(&hy3), &options("off", Some("off")));
    assert_eq!(off["reasoning_effort"], json!("none"));
}

#[test]
fn qwen_token_plan_glm_and_qwen_38_take_their_own_efforts() {
    let glm = reasoning_model(
        "qwen-token-plan",
        "glm-5",
        "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
        "default",
    );
    let request = build(&glm, &tool_history(&glm), &options("max", Some("max")));
    assert_eq!(
        (
            &request["enable_thinking"],
            &request["reasoning_effort"],
            request.get("thinking")
        ),
        (&json!(true), &json!("xhigh"), None)
    );
    let qwen = reasoning_model(
        "qwen",
        "qwen3.8-max",
        "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        "modelstudio-native",
    );
    let request = build(
        &qwen,
        &tool_history(&qwen),
        &options("medium", Some("medium")),
    );
    assert_eq!(
        (&request["enable_thinking"], &request["reasoning_effort"]),
        (&json!(true), &json!("medium"))
    );
    let qwen_4 = reasoning_model(
        "qwen",
        "qwen4-max",
        "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        "modelstudio-native",
    );
    let request = build(
        &qwen_4,
        &tool_history(&qwen_4),
        &options("medium", Some("medium")),
    );
    assert_eq!(
        (&request["enable_thinking"], &request["reasoning_effort"]),
        (&json!(true), &json!("high"))
    );
    let off = build(&qwen, &tool_history(&qwen), &options("off", Some("off")));
    assert_eq!(
        (&off["enable_thinking"], off.get("reasoning_effort")),
        (&json!(false), None)
    );
}

#[test]
fn qwen_token_plan_kimi_backfills_reasoning_on_tool_calling_turns_only() {
    let kimi = model(
        "qwen-token-plan",
        "kimi-k2.7-code",
        "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
        "default",
    );
    let mut context = tool_history(&kimi);
    context.messages.push(Message::Assistant(assistant(
        &kimi,
        vec![codex_protocol::conversation::AssistantBlock::Text(
            codex_protocol::conversation::TextContent {
                text: "done".to_string(),
                text_signature: None,
            },
        )],
    )));
    // Kimi K2.7 Code always reasons, even when the conversation asks for off.
    let request = build(&kimi, &context, &options("off", Some("off")));
    assert_eq!(request["enable_thinking"], json!(true));
    let assistants: Vec<Option<&Value>> = request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["role"] == "assistant")
        .map(|message| message.get("reasoning_content"))
        .collect();
    assert_eq!(assistants, vec![Some(&json!("")), None]);
}

#[test]
fn venice_replays_gemini_3_tool_history_without_signatures_as_text() {
    let gemini = reasoning_model(
        "venice",
        "gemini-3-pro",
        "https://api.venice.ai/api/v1",
        "default",
    );
    let request = build(
        &gemini,
        &tool_history(&gemini),
        &options("high", Some("high")),
    );
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        messages,
        vec![
            json!({ "role": "user", "content": "go" }),
            json!({ "role": "assistant", "content": "[Historical tool call: read({})]" }),
            json!({ "role": "user", "content": "[Historical tool result for read:\nok]" }),
            json!({ "role": "user", "content": "next" }),
        ]
    );
}

#[test]
fn deepinfra_and_kilocode_send_an_openrouter_style_reasoning_object() {
    let claude = with_compat(
        reasoning_model(
            "deepinfra",
            "anthropic/claude-sonnet-5",
            "https://api.deepinfra.com/v1/openai",
            "default",
        ),
        json!({ "supportsReasoningEffort": true }),
    );
    let request = build(
        &claude,
        &tool_history(&claude),
        &options("max", Some("max")),
    );
    assert_eq!(
        (request.get("reasoning_effort"), &request["reasoning"]),
        (None, &json!({ "effort": "xhigh" }))
    );
    let grok = reasoning_model(
        "kilocode",
        "x-ai/grok-5",
        "https://api.kilo.ai/api/gateway",
        "default",
    );
    let request = build(&grok, &tool_history(&grok), &options("high", Some("high")));
    assert_eq!(
        (request.get("reasoning"), request.get("reasoning_effort")),
        (None, None)
    );
}

#[test]
fn deepinfra_preserves_managed_cache_lifetime_and_context_exclusions() {
    let claude = with_compat(
        model(
            "deepinfra",
            "anthropic/claude-sonnet-5",
            "https://api.deepinfra.com/v1/openai",
            "default",
        ),
        json!({ "supportsLongCacheRetention": true }),
    );
    let mut carrier = user("runtime context");
    if let Message::User(message) = &mut carrier {
        message.runtime_context_carrier = Some(true);
    }
    let context = Context {
        system_prompt: Some("Be brief.".to_string()),
        messages: vec![user("question"), carrier],
        tools: None,
    };
    for (retention, marker) in [
        (CacheRetention::Short, json!({ "type": "ephemeral" })),
        (
            CacheRetention::Long,
            json!({ "type": "ephemeral", "ttl": "1h" }),
        ),
    ] {
        let request = build(
            &claude,
            &context,
            &RequestOptions {
                cache_retention: retention,
                ..RequestOptions::default()
            },
        );
        assert_eq!(
            request["messages"],
            json!([
                { "role": "system", "content": [{ "type": "text", "text": "Be brief.", "cache_control": marker }] },
                { "role": "user", "content": [{ "type": "text", "text": "question", "cache_control": marker }] },
                { "role": "user", "content": "runtime context" },
            ])
        );
    }
}

#[test]
fn cohere_takes_instructions_as_developer() {
    let command = model(
        "cohere",
        "command-a",
        "https://api.cohere.ai/compatibility/v1",
        "default",
    );
    let mut context = tool_history(&command);
    context.system_prompt = Some("Be brief.".to_string());
    let request = build(&command, &context, &options("off", None));
    assert_eq!(request["messages"][0]["role"], json!("developer"));
    assert_eq!(request.get("tool_choice"), None);
}

#[test]
fn deepseek_v4_through_a_provider_without_a_wrapper_gets_the_generic_one() {
    let routed = reasoning_model(
        "novita",
        "deepseek/deepseek-v4-pro",
        "https://api.novita.ai/openai",
        "default",
    );
    let request = build(
        &routed,
        &tool_history(&routed),
        &options("high", Some("high")),
    );
    assert_eq!(
        (&request["thinking"], &request["reasoning_effort"]),
        (&json!({ "type": "enabled" }), &json!("high"))
    );
    // An OpenRouter-format route takes none of DeepSeek's own fields.
    let together = with_compat(routed, json!({ "thinkingFormat": "together" }));
    let request = build(
        &together,
        &tool_history(&together),
        &options("high", Some("high")),
    );
    assert_eq!(request.get("thinking"), None);
    assert_eq!(assistant_message(&request).get("reasoning_content"), None);
}

#[test]
fn store_is_sent_only_on_openais_own_routes() {
    let groq = with_compat(
        model("groq", "llama", "https://api.groq.com/openai/v1", "default"),
        json!({ "supportsStore": true }),
    );
    let request = build(&groq, &tool_history(&groq), &options("off", None));
    assert_eq!(request.get("store"), None);
}

#[test]
fn a_mimo_v2_reply_given_only_as_reasoning_becomes_the_answer() {
    use crate::stream::reduce_stream;
    use codex_protocol::conversation::AssistantMessageEvent;
    let mimo = reasoning_model(
        "xiaomi-proxy",
        "mimo-v2-pro",
        "https://example.com/v1",
        "custom",
    );
    let request = build_request(&mimo, &tool_history(&mimo), &options("high", Some("high")))
        .expect("the request builds");
    assert!(request.promote_thinking_only_answer);
    let events = reduce_stream(
        &mimo,
        &request,
        [
            json!({ "id": "c", "choices": [{ "index": 0, "delta": { "reasoning_content": "The answer is 4." } }] }),
            json!({ "id": "c", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }),
        ],
    );
    let text_ends: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AssistantMessageEvent::TextEnd { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text_ends, vec!["The answer is 4."]);
}
