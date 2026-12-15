//! Images and audio: HEIC photos converted for models that read JPEG, and speech turned into
//! text by a transcriber.

use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

/// Audio smaller than this holds no speech worth sending.
pub(crate) const MIN_AUDIO_BYTES: usize = 1024;
/// The largest audio the transcription service takes.
pub(crate) const MAX_TRANSCRIPTION_BYTES: usize = 25 * 1024 * 1024;
/// How long one transcription may take.
pub(crate) const TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(60);
const CONVERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// An audio file to transcribe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFile {
    pub bytes: Vec<u8>,
    /// The name it is sent under; its extension tells the service the format.
    pub file_name: String,
    pub mime_type: String,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct TranscriptionError(pub String);

/// Turns the speech in an audio file into text.
///
/// JT understands attached audio through its transcript, whichever model reads the message
/// afterwards. Implementations call one speech-to-text service and return its text; they do not
/// retry beyond what their client already does.
pub trait Transcriber: Send + Sync {
    fn transcribe(
        &self,
        audio: AudioFile,
    ) -> impl Future<Output = Result<String, TranscriptionError>> + Send;
}

pub(crate) fn is_heic(mime: Option<&str>, name: &str) -> bool {
    let mime_matches = mime.is_some_and(|mime| {
        matches!(
            mime,
            "image/heic" | "image/heif" | "image/heic-sequence" | "image/heif-sequence"
        )
    });
    let lower = name.to_ascii_lowercase();
    mime_matches || lower.ends_with(".heic") || lower.ends_with(".heif")
}

/// A JPEG copy of a HEIC or HEIF photo beside it, made with macOS `sips`.
pub(crate) async fn heic_to_jpeg(path: &Path) -> Option<PathBuf> {
    let output_path = crate::store::beside(path, "jpg");
    let child = tokio::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg"])
        .arg(path)
        .arg("--out")
        .arg(&output_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let output = tokio::time::timeout(CONVERSION_TIMEOUT, child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    let converted = tokio::fs::metadata(&output_path)
        .await
        .is_ok_and(|metadata| metadata.len() > 0);
    (output.status.success() && converted).then_some(output_path)
}
