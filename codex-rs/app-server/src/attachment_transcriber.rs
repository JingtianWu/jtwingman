//! Speech-to-text for attached audio through the thread's model provider.

use codex_api::ReqwestTransport;
use codex_api::TranscriptionClient;
use codex_api::TranscriptionRequest;
use codex_attachments::AudioFile;
use codex_attachments::Transcriber;
use codex_attachments::TranscriptionError;
use codex_login::default_client::create_client;
use codex_model_provider::SharedModelProvider;

/// The speech-to-text model used when the settings name none.
const DEFAULT_TRANSCRIPTION_MODEL: &str = "gpt-transcribe";

pub(crate) struct ProviderTranscriber {
    provider: SharedModelProvider,
    model: String,
}

impl ProviderTranscriber {
    pub(crate) fn new(provider: SharedModelProvider, model: Option<String>) -> Self {
        Self {
            provider,
            model: model.unwrap_or_else(|| DEFAULT_TRANSCRIPTION_MODEL.to_string()),
        }
    }
}

impl Transcriber for ProviderTranscriber {
    async fn transcribe(&self, audio: AudioFile) -> Result<String, TranscriptionError> {
        let api_provider = self
            .provider
            .api_provider()
            .await
            .map_err(|err| TranscriptionError(err.to_string()))?;
        let auth = self
            .provider
            .api_auth()
            .await
            .map_err(|err| TranscriptionError(err.to_string()))?;
        TranscriptionClient::new(
            ReqwestTransport::from_http_client(create_client()),
            api_provider,
            auth,
        )
        .transcribe(TranscriptionRequest {
            model: &self.model,
            file_name: &audio.file_name,
            mime_type: &audio.mime_type,
            audio: &audio.bytes,
        })
        .await
        .map_err(|err| TranscriptionError(err.to_string()))
    }
}
