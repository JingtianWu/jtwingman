use super::*;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::shell_environment::populate_env;
use pretty_assertions::assert_eq;
use std::collections::BTreeSet;

fn inherited(passthrough: &[&str]) -> BTreeSet<String> {
    let mut model_providers = built_in_model_providers(/*openai_base_url*/ None);
    model_providers.insert(
        "local".to_string(),
        ModelProviderInfo {
            env_key: Some("LOCAL_LLM_API_KEY".to_string()),
            env_http_headers: Some(HashMap::from([(
                "X-Org".to_string(),
                "LOCAL_LLM_ORG".to_string(),
            )])),
            ..Default::default()
        },
    );
    let mut policy = ShellEnvironmentPolicy::default();
    let passthrough = passthrough
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    withhold_provider_keys(&mut policy, &model_providers, &passthrough);
    let vars = [
        "OPENAI_API_KEY",
        "codex_api_key",
        "LOCAL_LLM_API_KEY",
        "LOCAL_LLM_ORG",
        // Keys the registry names, whether or not their provider is in the settings.
        "DEEPSEEK_API_KEY",
        "ANTHROPIC_API_KEY",
        "AZURE_SPEECH_REGION",
        "SPEECH_REGION",
        "VOLCENGINE_TTS_APPID",
        "GITHUB_TOKEN",
        "PATH",
    ]
    .map(|name| (name.to_string(), "value".to_string()));
    populate_env(vars, &policy, /*thread_id*/ None)
        .into_keys()
        .collect()
}

#[test]
fn known_provider_keys_are_withheld_and_other_variables_inherited() {
    assert_eq!(
        inherited(&[]),
        BTreeSet::from([
            "AZURE_SPEECH_REGION".to_string(),
            "GITHUB_TOKEN".to_string(),
            "PATH".to_string(),
            "SPEECH_REGION".to_string(),
            "VOLCENGINE_TTS_APPID".to_string(),
        ])
    );
}

#[test]
fn named_passthrough_keys_are_inherited() {
    assert_eq!(
        inherited(&["openai_api_key", "LOCAL_LLM_ORG"]),
        BTreeSet::from([
            "AZURE_SPEECH_REGION".to_string(),
            "GITHUB_TOKEN".to_string(),
            "LOCAL_LLM_ORG".to_string(),
            "OPENAI_API_KEY".to_string(),
            "PATH".to_string(),
            "SPEECH_REGION".to_string(),
            "VOLCENGINE_TTS_APPID".to_string(),
        ])
    );
}
