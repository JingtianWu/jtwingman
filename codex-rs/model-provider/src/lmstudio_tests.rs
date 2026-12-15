use super::*;
use pretty_assertions::assert_eq;

#[test]
fn the_server_base_drops_api_paths_and_gains_a_scheme() {
    assert_eq!(server_base(""), "http://localhost:1234");
    assert_eq!(
        server_base("http://localhost:1234/v1"),
        "http://localhost:1234"
    );
    assert_eq!(
        server_base("192.168.1.9:1234/api/v1/"),
        "http://192.168.1.9:1234"
    );
    assert_eq!(
        server_base("https://lm.example.com/base/v1?x=1"),
        "https://lm.example.com/base"
    );
}

#[test]
fn listed_models_carry_their_state_reasoning_and_context() {
    let models = map_wire_models(&[
        json!({
            "type": "llm",
            "key": "qwen/qwen3.5-9b",
            "display_name": "Qwen 3.5 9B",
            "format": "gguf",
            "max_context_length": 262144,
            "capabilities": { "vision": true, "trained_for_tool_use": true, "reasoning": { "allowed_options": ["off", "on"] } },
            "loaded_instances": [{ "id": "qwen-1", "config": { "context_length": 32768 } }],
        }),
        json!({ "type": "llm", "key": "plain", "max_context_length": 8000 }),
        json!({ "type": "embedding", "key": "nomic" }),
    ]);
    assert_eq!(models.len(), 2);
    let qwen = &models[0];
    assert_eq!(
        (
            qwen.name.as_deref(),
            qwen.reasoning,
            qwen.context_window,
            qwen.context_tokens,
            qwen.max_tokens
        ),
        (
            Some("Qwen 3.5 9B (GGUF, vision, tool-use, loaded)"),
            true,
            262144,
            Some(32768),
            8192
        )
    );
    let compat = qwen.compat.clone().unwrap_or_default();
    assert_eq!(
        (
            &compat["supportedReasoningEfforts"],
            &compat["reasoningEffortMap"]["max"],
            &compat["supportsTools"]
        ),
        (
            &json!(["none", "minimal", "low", "medium", "high", "xhigh"]),
            &json!("xhigh"),
            &json!(true)
        )
    );
    let plain = &models[1];
    assert_eq!(
        (
            plain.reasoning,
            plain.context_tokens,
            plain.max_tokens,
            plain
                .compat
                .clone()
                .unwrap_or_default()
                .get("supportsReasoningEffort")
        ),
        (false, Some(8000), 8000, None)
    );
}
