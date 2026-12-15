use super::*;
use crate::test_support::model;
use crate::test_support::with_compat;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn openais_own_endpoint_takes_every_openai_field() {
    let compat = resolve_compat(&model(
        "openai",
        "gpt-5.1",
        "https://api.openai.com/v1",
        "openai-public",
    ));
    assert_eq!(
        (
            compat.supports_store,
            compat.supports_developer_role,
            compat.supports_reasoning_effort,
            compat.supports_usage_in_streaming,
            compat.supports_strict_mode,
            compat.supports_prompt_cache_key,
            compat.max_tokens_field,
            compat.thinking_format.as_str(),
        ),
        (
            true,
            true,
            true,
            true,
            true,
            true,
            MaxTokensField::MaxCompletionTokens,
            "openai"
        )
    );
}

#[test]
fn deepseeks_endpoint_replays_reasoning_content_and_takes_no_openai_extras() {
    let compat = resolve_compat(&model(
        "deepseek",
        "deepseek-v4",
        "https://api.deepseek.com",
        "deepseek-native",
    ));
    assert_eq!(
        (
            compat.thinking_format.as_str(),
            compat.requires_reasoning_content_on_assistant_messages,
            compat.supports_store,
            compat.supports_developer_role,
            compat.supports_usage_in_streaming,
            compat.supports_prompt_cache_key,
        ),
        ("deepseek", true, false, false, false, false)
    );
}

#[test]
fn a_local_server_streams_usage_but_takes_no_store_effort_or_strict_flag() {
    let compat = resolve_compat(&model("vllm", "qwen3", "http://127.0.0.1:8000/v1", "local"));
    assert_eq!(
        (
            compat.supports_usage_in_streaming,
            compat.supports_store,
            compat.supports_reasoning_effort,
            compat.supports_developer_role,
            compat.supports_strict_mode,
        ),
        (true, false, false, false, false)
    );
}

#[test]
fn a_manifest_that_says_usage_is_streamed_wins_over_the_endpoint() {
    let mut cerebras = model(
        "cerebras",
        "llama",
        "https://api.cerebras.ai/v1",
        "cerebras-native",
    );
    assert!(!resolve_compat(&cerebras).supports_usage_in_streaming);
    cerebras.endpoint.supports_streaming_usage = true;
    assert!(resolve_compat(&cerebras).supports_usage_in_streaming);
}

#[test]
fn the_models_flags_override_the_endpoint_defaults() {
    let compat = resolve_compat(&with_compat(
        model(
            "openai",
            "gpt-5.1",
            "https://api.openai.com/v1",
            "openai-public",
        ),
        json!({
            "maxTokensField": "max_tokens",
            "supportsUsageInStreaming": false,
            "thinkingFormat": "qwen",
            "requiresToolResultName": true,
        }),
    ));
    assert_eq!(
        (
            compat.max_tokens_field,
            compat.supports_usage_in_streaming,
            compat.thinking_format.as_str(),
            compat.requires_tool_result_name,
        ),
        (MaxTokensField::MaxTokens, false, "qwen", true)
    );
}

#[test]
fn openrouter_marks_anthropic_models_for_caching_and_sends_affinity_only_when_asked() {
    let claude = model(
        "openrouter",
        "anthropic/claude-sonnet-5",
        "https://openrouter.ai/api/v1",
        "openrouter",
    );
    let compat = resolve_compat(&claude);
    assert_eq!(
        (
            compat.cache_control_format.as_deref(),
            compat.thinking_format.as_str(),
            compat.visible_reasoning_detail_types.clone(),
            compat.session_affinity,
        ),
        (
            Some("anthropic"),
            "openrouter",
            vec![
                "response.output_text".to_string(),
                "response.text".to_string()
            ],
            SessionAffinity::None,
        )
    );
    let compat = resolve_compat(&with_compat(
        claude,
        json!({ "sendSessionAffinityHeaders": true }),
    ));
    assert_eq!(compat.session_affinity, SessionAffinity::OpenRouter);
}

#[test]
fn moonshot_and_zai_take_max_tokens() {
    for (provider, base_url, class) in [
        ("moonshot", "https://api.moonshot.ai/v1", "moonshot-native"),
        ("zai", "https://api.z.ai/api/paas/v4", "zai-native"),
    ] {
        assert_eq!(
            resolve_compat(&model(provider, "m", base_url, class)).max_tokens_field,
            MaxTokensField::MaxTokens,
            "{provider}"
        );
    }
}

#[test]
fn only_openais_https_hosts_are_its_native_endpoint() {
    assert!(is_native_openai_endpoint(
        "custom",
        "https://api.openai.com/v1"
    ));
    assert!(is_native_openai_endpoint(
        "custom",
        "https://us.api.openai.com/v1"
    ));
    assert!(!is_native_openai_endpoint(
        "openai",
        "http://api.openai.com/v1"
    ));
    assert!(!is_native_openai_endpoint(
        "openai",
        "https://proxy.example.com/v1"
    ));
    assert!(is_native_openai_endpoint("openai", " "));
}
