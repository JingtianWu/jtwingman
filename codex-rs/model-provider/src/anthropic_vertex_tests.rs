use pretty_assertions::assert_eq;

use super::*;

#[tokio::test]
async fn a_configured_vertex_endpoint_controls_the_catalog_region() {
    for (endpoint, has_claude_5) in [
        ("https://us-east5-aiplatform.googleapis.com", false),
        ("https://aiplatform.eu.rep.googleapis.com", true),
    ] {
        let mut info =
            codex_model_provider_info::built_in_model_providers(/*openai_base_url*/ None)
                .remove(ANTHROPIC_VERTEX_PROVIDER_ID)
                .expect("Vertex provider");
        info.base_url = Some(endpoint.to_string());
        let provider = crate::create_model_provider(info, /*auth_manager*/ None);
        let models = provider
            .models_manager_without_cache(/*config_model_catalog*/ None)
            .get_remote_models()
            .await;
        for model in ["claude-opus-5", "claude-sonnet-5"] {
            assert_eq!(
                models.iter().any(|info| info.slug == model),
                has_claude_5,
                "{endpoint}/{model}"
            );
        }
        assert!(models.iter().any(|info| info.slug == "claude-sonnet-4-6"));
        assert_eq!(
            provider
                .api_provider_for_auth(/*auth*/ None, /*model*/ None)
                .await
                .expect("API provider")
                .base_url,
            endpoint
        );
    }
}

#[tokio::test]
async fn a_vertex_models_own_endpoint_is_preserved() {
    let info = codex_model_provider_info::built_in_model_providers(/*openai_base_url*/ None)
        .remove(ANTHROPIC_VERTEX_PROVIDER_ID)
        .expect("Vertex provider");
    let provider = crate::create_model_provider(info, /*auth_manager*/ None);
    let mut model = provider
        .models_manager_without_cache(/*config_model_catalog*/ None)
        .get_remote_models()
        .await
        .into_iter()
        .find(|model| model.slug == "claude-sonnet-4-6")
        .expect("Sonnet 4.6");
    model.base_url = Some("https://aiplatform.eu.rep.googleapis.com".to_string());
    assert_eq!(
        provider
            .api_provider_for_auth(/*auth*/ None, Some(&model))
            .await
            .expect("API provider")
            .base_url,
        "https://aiplatform.eu.rep.googleapis.com"
    );
}

#[test]
fn each_region_has_its_endpoint_and_claude_5_serves_only_global_and_multi_regions() {
    assert_eq!(base_url("global"), "https://aiplatform.googleapis.com");
    assert_eq!(base_url("eu"), "https://aiplatform.eu.rep.googleapis.com");
    assert_eq!(
        base_url("us-east5"),
        "https://us-east5-aiplatform.googleapis.com"
    );
    for region in ["global", "eu", "us-east5"] {
        assert_eq!(
            region_from_base_url(&base_url(region)).as_deref(),
            Some(region)
        );
    }
    assert_eq!(region_from_base_url("http://127.0.0.1:9"), None);
    assert!(region_serves("us", "claude-opus-5"));
    assert!(!region_serves("us-east5", "claude-sonnet-5"));
    assert!(region_serves("us-east5", "claude-sonnet-4-6"));
}

#[test]
fn claude_4_6_offers_adaptive_and_max_and_starts_adaptive() {
    use ReasoningEffort::*;
    let (levels, default) = claude_thinking_levels("claude-sonnet-4-6");
    assert_eq!(
        (levels, default),
        (
            vec![
                None,
                Minimal,
                Low,
                Medium,
                High,
                Custom("adaptive".to_string()),
                Max
            ],
            Custom("adaptive".to_string())
        )
    );
}
