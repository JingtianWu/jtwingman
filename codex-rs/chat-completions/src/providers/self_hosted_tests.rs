use super::*;
use crate::request::CompletionsRequest;
use crate::request::RequestOptions;
use crate::request::build_request;
use crate::test_support::model;
use codex_protocol::conversation::Context;
use pretty_assertions::assert_eq;

fn build(
    model: &CompletionsModel,
    context: &codex_protocol::conversation::Context,
    options: &RequestOptions,
) -> CompletionsRequest {
    build_request(model, context, options).expect("the request builds")
}

fn patched(provider: &str, id: &str, reasoning: Option<&str>, params: Value) -> Value {
    let mut params = params.as_object().cloned().unwrap_or_default();
    let model = model(provider, id, "http://127.0.0.1:8000/v1", "local");
    apply(&mut params, &model, reasoning.unwrap_or("high"));
    Value::Object(params)
}

#[test]
fn llama_server_turns_chat_template_thinking_off_when_asked() {
    assert_eq!(
        patched(
            "llama-cpp",
            "qwen3",
            Some("off"),
            json!({ "chat_template_kwargs": { "x": 1 } })
        ),
        json!({ "chat_template_kwargs": { "x": 1, "enable_thinking": false, "preserve_thinking": true } })
    );
    assert_eq!(
        patched("llama-cpp", "qwen3", Some("high"), json!({})),
        json!({})
    );
}

#[test]
fn vllm_nemotron_with_thinking_off_forces_visible_content() {
    assert_eq!(
        patched(
            "vllm",
            "nvidia/NVIDIA-Nemotron-3-Nano-30B",
            Some("off"),
            json!({ "chat_template_kwargs": { "enable_thinking": true } })
        ),
        json!({ "chat_template_kwargs": { "enable_thinking": true, "force_nonempty_content": true } })
    );
    assert_eq!(
        patched("vllm", "meta-llama/Llama-3", Some("off"), json!({})),
        json!({})
    );
    assert!(is_vllm_nemotron_thinking_model("nemotron-3_super"));
    assert!(!is_vllm_nemotron_thinking_model("nemotron-30"));
}

#[test]
fn provider_patches_follow_the_resolved_thinking_level() {
    let context = Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    };
    for (provider, id) in [("llama-cpp", "qwen3"), ("vllm", "nvidia/Nemotron-3-Nano")] {
        let model = model(provider, id, "http://127.0.0.1:8000/v1", "local");
        for reasoning in [None, Some("medium")] {
            let request = build(
                &model,
                &context,
                &RequestOptions {
                    reasoning: reasoning.map(str::to_string),
                    ..Default::default()
                },
            );
            assert_eq!(
                request.payload["chat_template_kwargs"]["enable_thinking"],
                json!(false)
            );
            assert!(!request.emit_reasoning);
        }
    }
}
