use pretty_assertions::assert_eq;

use super::*;

pub(crate) fn model(id: &str, name: &str) -> BedrockModel {
    BedrockModel {
        provider: "amazon-bedrock".to_string(),
        api: crate::BEDROCK_CONVERSE_API.to_string(),
        id: id.to_string(),
        name: name.to_string(),
        canonical_model_id: None,
        reasoning: true,
        input: vec![InputModality::Text, InputModality::Image],
        max_tokens: 64_000,
        thinking_level_map: BTreeMap::new(),
        region: "us-east-1".to_string(),
        base_url: "https://bedrock-runtime.us-east-1.amazonaws.com".to_string(),
    }
}

#[test]
fn a_profile_name_can_name_its_claude_model() {
    assert_eq!(
        claude_id_from_profile_name("Team Claude Opus 4.7 profile"),
        Some("claude-opus-4-7".to_string())
    );
    assert_eq!(
        claude_id_from_profile_name("US Anthropic Claude Sonnet 5"),
        Some("claude-sonnet-5".to_string())
    );
    assert_eq!(claude_id_from_profile_name("Nova Pro"), None);
}

#[test]
fn claude_contracts_follow_the_id_or_the_profile_name() {
    assert!(uses_opus5_contract(&model(
        "us.anthropic.claude-opus-5-v1:0",
        ""
    )));
    assert!(uses_streaming_refusal_contract(&model(
        "global.anthropic.claude-sonnet-5",
        ""
    )));
    assert!(!uses_streaming_refusal_contract(&model(
        "anthropic.claude-opus-4-8",
        ""
    )));
    let profile = model(
        "arn:aws:bedrock:us-east-1:123:application-inference-profile/abc",
        "Claude Sonnet 4.6 for the team",
    );
    assert!(supports_adaptive_thinking(&profile));
    assert!(is_anthropic_claude(&profile));
    assert!(requires_mandatory_adaptive_thinking(&model(
        "anthropic.claude-mythos-preview",
        ""
    )));
    assert!(!is_anthropic_claude(&model(
        "amazon.nova-pro-v1:0",
        "Nova Pro"
    )));
}

#[test]
fn regions_come_from_arns_and_gov_cloud_from_region_or_id() {
    assert_eq!(
        arn_region("arn:aws:bedrock:eu-west-1:123:application-inference-profile/abc"),
        Some("eu-west-1")
    );
    assert_eq!(
        arn_region("arn:aws-us-gov:bedrock:us-gov-west-1:123:inference-profile/x"),
        Some("us-gov-west-1")
    );
    assert_eq!(arn_region("anthropic.claude-opus-5"), None);
    assert!(is_gov_cloud(&model(
        "us-gov.anthropic.claude-sonnet-4-6",
        ""
    )));
    assert!(!is_gov_cloud(&model("us.anthropic.claude-sonnet-4-6", "")));
}

#[test]
fn prompt_caching_is_for_nova_and_claude_routes() {
    assert_eq!(
        cache_policy(&model("us.amazon.nova-pro-v1:0", "")),
        Some(CachePolicy::Nova)
    );
    assert_eq!(
        cache_policy(&model(
            "arn:aws:bedrock:us-east-1::foundation-model/amazon.nova-lite-v1:0",
            ""
        )),
        Some(CachePolicy::Nova)
    );
    assert_eq!(
        cache_policy(&model("anthropic.claude-haiku-4-5-20251001-v1:0", "")),
        Some(CachePolicy::Claude)
    );
    assert_eq!(
        cache_policy(&model("anthropic.claude-3-5-haiku-20241022-v1:0", "")),
        Some(CachePolicy::Claude)
    );
    assert_eq!(
        cache_policy(&model("anthropic.claude-3-haiku-20240307-v1:0", "")),
        None
    );
    assert_eq!(
        cache_policy(&model("meta.llama4-maverick-17b-instruct-v1:0", "")),
        None
    );
    // An application profile stays opaque unless its name says Claude.
    assert_eq!(
        cache_policy(&model(
            "arn:aws:bedrock:us-east-1:123:application-inference-profile/nova",
            ""
        )),
        None
    );
}
