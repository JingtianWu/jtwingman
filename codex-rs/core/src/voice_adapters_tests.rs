use codex_model_provider_info::built_in_model_providers;
use pretty_assertions::assert_eq;

use super::*;

fn provider(id: &str) -> ModelProviderInfo {
    built_in_model_providers(/*openai_base_url*/ None)
        .remove(id)
        .unwrap_or_else(|| panic!("`{id}` is built in"))
}

#[test]
fn a_provider_speaks_the_voice_adapter_of_its_service() {
    assert_eq!(
        ["openai", "qwen", "qwen-token-plan", "anthropic"]
            .map(|id| VoiceAdapterKind::of(&provider(id))),
        [
            Some(VoiceAdapterKind::OpenAiRealtime),
            Some(VoiceAdapterKind::QwenRealtime),
            None,
            None,
        ]
    );
}

#[test]
fn only_providers_that_serve_realtime_models_offer_a_choice() {
    let openrouter = provider("openrouter");
    let catalog = |info: &ModelProviderInfo| {
        voice_catalog(info).map(|catalog| (catalog.default_model, catalog.models.len()))
    };
    assert_eq!(
        [
            catalog(&provider("openai")),
            catalog(&provider("qwen")),
            catalog(&openrouter),
        ],
        [
            Some(("gpt-realtime-2.1-mini".to_string(), 3)),
            Some(("qwen3.8-omni-flash-realtime".to_string(), 5)),
            None,
        ]
    );
    let qwen = voice_catalog(&provider("qwen")).expect("Qwen's catalog");
    assert_eq!(
        (
            qwen.voices_by_model["qwen3.8-omni-flash-realtime"][0].as_str(),
            qwen.voices_by_model["qwen-omni-turbo-realtime"][0].as_str(),
        ),
        ("Tina", "Chelsie")
    );
}
