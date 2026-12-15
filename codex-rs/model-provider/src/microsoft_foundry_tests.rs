use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn deployment(name: &str, model: Option<&str>, api: Option<&str>) -> Deployment {
    Deployment {
        name: name.to_string(),
        model_name: model.map(str::to_string),
        api: api.map(str::to_string),
    }
}

#[test]
fn each_deployment_takes_its_models_api() {
    assert_eq!(
        resolve_api("my-claude", Some("claude-fable-5"), None),
        ANTHROPIC_MESSAGES_API
    );
    assert_eq!(resolve_api("gpt-5.4", None, None), RESPONSES_API);
    assert_eq!(resolve_api("chat", Some("o3-mini"), None), RESPONSES_API);
    assert_eq!(resolve_api("deepseek-v4-pro", None, None), RESPONSES_API);
    assert_eq!(resolve_api("phi-5", None, None), CHAT_COMPLETIONS_API);
    // The API chosen for it comes first.
    assert_eq!(
        resolve_api("gpt-5.4", None, Some(CHAT_COMPLETIONS_API)),
        CHAT_COMPLETIONS_API
    );
}

#[test]
fn endpoints_lose_their_api_paths_and_take_the_deployments() {
    assert_eq!(
        normalize_endpoint("https://res.openai.azure.com/openai/v1/?api-version=x"),
        "https://res.openai.azure.com"
    );
    assert_eq!(
        normalize_endpoint("https://res.services.ai.azure.com/Anthropic/v1/messages"),
        "https://res.services.ai.azure.com"
    );
    assert_eq!(
        normalize_endpoint("https://proxy.example.com/team/openaiish/"),
        "https://proxy.example.com/team/openaiish"
    );
    assert_eq!(
        base_url("https://res.services.ai.azure.com/", ANTHROPIC_MESSAGES_API),
        "https://res.services.ai.azure.com/anthropic"
    );
    assert_eq!(
        base_url("https://res.openai.azure.com/openai/v1", RESPONSES_API),
        "https://res.openai.azure.com/openai/v1"
    );
    assert_eq!(extract_endpoint("ftp://res.example.com"), None);
}

#[test]
fn a_gpt_deployment_is_a_responses_model_with_its_efforts() {
    let model = deployment_model(
        "https://res.openai.azure.com",
        &deployment("prod-gpt", Some("gpt-5.4"), None),
    );
    assert_eq!(model.id, "prod-gpt");
    assert_eq!(model.name, "gpt-5.4");
    assert_eq!(model.api.as_deref(), Some(RESPONSES_API));
    assert_eq!(
        model.base_url.as_deref(),
        Some("https://res.openai.azure.com/openai/v1")
    );
    assert!(model.reasoning);
    assert_eq!(model.input, vec!["text", "image"]);
    assert_eq!(
        (model.context_window, model.max_tokens),
        (Some(1_050_000), Some(128_000))
    );
    assert_eq!(
        json!(model.compat),
        json!({
            "supportsStore": false,
            "supportsReasoningEffort": true,
            "supportedReasoningEfforts": ["none", "low", "medium", "high"],
            "maxTokensField": "max_completion_tokens",
        })
    );
    assert_eq!(
        model.thinking_level_map.get("off"),
        Some(&Some("none".to_string()))
    );
    assert_eq!(model.thinking_level_map.get("minimal"), Some(&None));
}

#[test]
fn reasoning_efforts_follow_the_models_family() {
    let efforts = |name: &str| reasoning_efforts(name);
    assert_eq!(
        efforts("gpt-5"),
        Some(vec!["minimal", "low", "medium", "high"])
    );
    assert_eq!(efforts("gpt-5-codex"), Some(vec!["low", "medium", "high"]));
    assert_eq!(
        efforts("gpt-5.1-codex-max"),
        Some(vec!["none", "medium", "high", "xhigh"])
    );
    assert_eq!(
        efforts("gpt-5.1-mini"),
        Some(vec!["none", "low", "medium", "high"])
    );
    assert_eq!(
        efforts("gpt-5.3.1"),
        Some(vec!["none", "low", "medium", "high"])
    );
    assert_eq!(efforts("gpt-5.10"), Some(vec!["low", "medium", "high"]));
    assert_eq!(efforts("gpt-5-pro"), Some(vec!["high"]));
    assert_eq!(efforts("o3"), Some(vec!["low", "medium", "high"]));
    assert_eq!(efforts("gpt-5-chat-latest"), None);
    assert_eq!(efforts("o1-mini"), None);
    assert_eq!(efforts("gpt-4o"), None);
}

#[test]
fn a_chat_deployment_keeps_its_token_field_and_no_reasoning() {
    let model = deployment_model(
        "https://res.services.ai.azure.com",
        &deployment("gpt-4o", None, Some(CHAT_COMPLETIONS_API)),
    );
    assert!(!model.reasoning);
    assert_eq!(
        json!(model.compat),
        json!({ "supportsReasoningEffort": false, "maxTokensField": "max_tokens" })
    );
    assert_eq!(
        (model.context_window, model.max_tokens),
        (Some(128_000), Some(16_384))
    );
    let r1 = deployment_model(
        "https://res.services.ai.azure.com",
        &deployment("MAI-DS-R1", None, None),
    );
    assert!(r1.reasoning);
    assert_eq!(r1.input, vec!["text"]);
    assert_eq!(
        (r1.context_window, r1.max_tokens),
        (Some(163_840), Some(163_840))
    );
}

#[test]
fn a_claude_deployment_speaks_messages_at_the_anthropic_path() {
    let fable = deployment_model(
        "https://res.services.ai.azure.com",
        &deployment("team-claude", Some("claude-fable-5"), None),
    );
    assert_eq!(fable.api.as_deref(), Some(ANTHROPIC_MESSAGES_API));
    assert_eq!(
        fable.base_url.as_deref(),
        Some("https://res.services.ai.azure.com/anthropic")
    );
    assert!(fable.reasoning);
    assert!(fable.compat.is_empty());
    assert_eq!(
        (fable.context_window, fable.max_tokens),
        (Some(1_000_000), Some(128_000))
    );
    assert_eq!(
        fable.thinking_level_map.get("xhigh"),
        Some(&Some("xhigh".to_string()))
    );
    let sonnet = deployment_model(
        "https://res.services.ai.azure.com",
        &deployment("claude-sonnet-4.5", None, None),
    );
    assert!(sonnet.reasoning);
    assert_eq!(
        (sonnet.context_window, sonnet.max_tokens),
        (Some(200_000), Some(64_000))
    );
    assert!(requires_entra_id_claude_auth("claude-mythos-preview"));
    assert!(!requires_entra_id_claude_auth("claude-fable-5"));
}

#[test]
fn manual_claude_thinking_is_matched_as_a_whole_family_name() {
    assert!(supports_manual_claude_thinking("claude-opus-4-1"));
    assert!(supports_manual_claude_thinking("us.claude-haiku-4.5"));
    assert!(supports_manual_claude_thinking(
        "team-claude-sonnet-4-5-20250929"
    ));
    assert!(!supports_manual_claude_thinking("claude-opus-4-10"));
    assert!(!supports_manual_claude_thinking("myclaude-opus-4-1"));
}

#[test]
fn a_credentials_deployments_leave_out_image_models() {
    let raw = json!([
        { "name": "gpt-5.4" },
        { "name": "image", "modelName": "MAI-Image-2" },
        { "name": "team-claude", "modelName": "claude-fable-5", "api": "anthropic-messages" },
    ])
    .to_string();
    assert_eq!(
        deployments(Some(&raw)),
        vec![
            deployment("gpt-5.4", None, None),
            deployment(
                "team-claude",
                Some("claude-fable-5"),
                Some(ANTHROPIC_MESSAGES_API)
            ),
        ]
    );
    assert_eq!(deployments(Some("not json")), Vec::new());
    assert_eq!(deployments(None), Vec::new());
}
