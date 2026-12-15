//! Which voice adapter a provider speaks, and what each offers to choose from.

use std::collections::BTreeMap;

use codex_api::OPENAI_DEFAULT_REALTIME_MODEL;
use codex_api::OPENAI_REALTIME_MODELS;
use codex_api::OpenAiRealtimeVoice;
use codex_api::QWEN_DEFAULT_REALTIME_MODEL;
use codex_api::QWEN_REALTIME_MODELS;
use codex_api::qwen_voice_names;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::WireApi;

/// The provider whose credentials Qwen's realtime models take.
const QWEN_PROVIDER_ID: &str = "qwen";

/// A voice adapter JT has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VoiceAdapterKind {
    OpenAiRealtime,
    QwenRealtime,
}

impl VoiceAdapterKind {
    /// The adapter `provider` speaks: Qwen's for Qwen Cloud, OpenAI Realtime for a provider
    /// that speaks the Responses API.
    pub(crate) fn of(provider: &ModelProviderInfo) -> Option<Self> {
        if provider.credential_provider() == QWEN_PROVIDER_ID {
            Some(Self::QwenRealtime)
        } else if provider.wire_api == WireApi::Responses {
            Some(Self::OpenAiRealtime)
        } else {
            None
        }
    }

    pub(crate) fn default_model(self) -> &'static str {
        match self {
            Self::OpenAiRealtime => OPENAI_DEFAULT_REALTIME_MODEL,
            Self::QwenRealtime => QWEN_DEFAULT_REALTIME_MODEL,
        }
    }

    /// The voices of `model`, its default first.
    pub(crate) fn voices(self, model: &str) -> Vec<String> {
        match self {
            Self::OpenAiRealtime => OpenAiRealtimeVoice::voice_names(),
            Self::QwenRealtime => qwen_voice_names(model),
        }
    }
}

/// What a provider's voice offers to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceCatalog {
    pub models: Vec<String>,
    pub default_model: String,
    /// Each model's voices, its default first.
    pub voices_by_model: BTreeMap<String, Vec<String>>,
}

/// The voice catalog of a provider that serves realtime models: OpenAI and Qwen Cloud.
/// Another provider that speaks the Responses API can still be named as voice's, for a
/// realtime endpoint of its own, but offers nothing to choose.
pub fn voice_catalog(provider: &ModelProviderInfo) -> Option<VoiceCatalog> {
    let (kind, models): (_, &[&str]) = match VoiceAdapterKind::of(provider)? {
        VoiceAdapterKind::QwenRealtime => (VoiceAdapterKind::QwenRealtime, &QWEN_REALTIME_MODELS),
        VoiceAdapterKind::OpenAiRealtime if provider.is_openai() => {
            (VoiceAdapterKind::OpenAiRealtime, &OPENAI_REALTIME_MODELS)
        }
        VoiceAdapterKind::OpenAiRealtime => return None,
    };
    Some(VoiceCatalog {
        models: models.iter().map(ToString::to_string).collect(),
        default_model: kind.default_model().to_string(),
        voices_by_model: models
            .iter()
            .map(|model| (model.to_string(), kind.voices(model)))
            .collect(),
    })
}

#[cfg(test)]
#[path = "voice_adapters_tests.rs"]
mod tests;
