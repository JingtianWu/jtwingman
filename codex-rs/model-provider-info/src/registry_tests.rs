use super::*;
use pretty_assertions::assert_eq;

#[test]
fn the_bundled_registry_names_its_source_and_knows_the_providers() {
    let registry = registry();
    assert!(registry.source.starts_with("OpenClaw "));
    let xai = registry_provider("xai").expect("xai");
    assert_eq!(xai.api.as_deref(), Some("openai-responses"));
    assert_eq!(xai.env_vars, vec!["XAI_API_KEY".to_string()]);
    assert!(!xai.models.is_empty());
    assert!(xai.connect.iter().any(|method| method.method == "api-key"));
    // A partner sign-in that is not one of JT's ways to connect.
    let openai = registry_provider("openai").expect("openai");
    assert!(openai.connect.iter().all(|method| method.method != "siwc"));
    assert!(
        registry
            .providers
            .iter()
            .flat_map(|provider| &provider.connect)
            .all(|method| !method.label.contains("OpenClaw")
                && !method
                    .hint
                    .as_deref()
                    .unwrap_or_default()
                    .contains("OpenClaw"))
    );
}

#[test]
fn a_base_url_names_its_endpoint_class() {
    let cases = [
        (None, "default"),
        (Some("  "), "default"),
        (Some("not a url"), "invalid"),
        (Some("https://api.x.ai/v1"), "xai-native"),
        (Some("https://eu.openrouter.ai/api/v1"), "openrouter"),
        (Some("https://openrouter.ai/api/v1"), "openrouter"),
        (Some("https://opencode.ai/zen/v1/"), "opencode-native"),
        (
            Some("https://westus.openai.azure.com/openai"),
            "azure-openai",
        ),
        (Some("api.deepseek.com/v1"), "deepseek-native"),
        (Some("http://localhost:1234/v1"), "local"),
        (Some("http://127.0.0.1:11434"), "local"),
        (Some("http://[::1]:8000/v1"), "local"),
        (Some("http://models.internal/v1"), "local"),
        (Some("http://192.168.1.20:8000/v1"), "custom"),
        (Some("https://llm.example.com/v1"), "custom"),
    ];
    for (base_url, expected) in cases {
        assert_eq!(endpoint_class(base_url), expected, "{base_url:?}");
    }
}
