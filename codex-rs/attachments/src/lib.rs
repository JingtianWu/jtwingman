//! What the user attaches to a message, turned into inputs every model reads the same way.
//!
//! Each file is checked, stored under the thread's folder and understood by kind: images stay
//! images, audio becomes its transcript, documents become their text in a `<file>` block, and
//! anything else becomes a marker naming where the file is. The record holds the whole picture;
//! a runtime with tighter limits shortens it with [`shorten_attachment_texts`].
//!
//! Files read on disk share the same document readers through [`read_document`] and the same
//! boundaries through [`untrusted::wrap`].

mod classify;
mod extract;
mod media;
mod presentation;
mod preview;
mod render;
mod store;
pub mod untrusted;
mod workbook_bounds;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use classify::Class;
use codex_protocol::user_input::ByteRange;
use codex_protocol::user_input::TextElement;
use codex_protocol::user_input::UserInput;
use futures::StreamExt;
use render::Cut;
use render::DocumentPartial;
use render::Outcome;
use render::TextExtent;
use std::path::Path;
use std::path::PathBuf;

pub use extract::Document;
pub use extract::DocumentError;
pub use extract::DocumentFormat;
pub use extract::EXTRACTION_TIMEOUT;
pub use extract::PageImage;
pub use extract::PagesRead;
pub use extract::read_document;
pub use media::AudioFile;
pub use media::Transcriber;
pub use media::TranscriptionError;
pub use preview::block_path;
pub use preview::shorten_attachment_texts;
pub use store::ATTACHMENTS_DIR;
pub use store::remove_thread;
pub use store::save;
pub use store::save_keyed;
pub use store::stored_name;
pub use store::thread_dir;

/// Content kind of an attachment's text within a recorded user message.
pub const ATTACHMENT_CONTENT_KIND: &str = "user.attachment";

/// Files one message may carry.
pub const MAX_FILES: usize = 20;
/// Size of one file that is not an image.
pub const MAX_FILE_BYTES: usize = 50 * 1024 * 1024;
/// Size of one image.
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
/// Characters of a document's text the record holds; the whole text is saved beside the copy.
const MAX_TEXT_CHARS: usize = 60_000;
/// Attachments understood at the same time.
const CONCURRENCY: usize = 2;

/// A file sent with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// The file's name as the user sees it.
    pub name: String,
    /// The type the client reported; the bytes decide.
    pub mime_type: String,
    /// The contents, base64-encoded, optionally as a `data:` URL.
    pub data: String,
}

#[derive(Debug, thiserror::Error)]
pub enum IntakeError {
    /// The request itself is wrong; nothing was stored.
    #[error("{0}")]
    Invalid(String),
    /// The files could not be stored; nothing was kept.
    #[error("failed to save attachment: {0}")]
    Storage(String),
}

struct Received {
    name: String,
    declared_mime: String,
    bytes: Vec<u8>,
    classification: classify::Classification,
}

struct Stored {
    received: Received,
    path: PathBuf,
}

/// What one attachment became.
enum Understood {
    Image(PathBuf),
    Block {
        outcome: Outcome,
        full_text: Option<PathBuf>,
        images: Vec<PathBuf>,
    },
}

fn base64_payload(data: &str) -> &str {
    let data = data.trim();
    // Only the metadata is inspected; the payload may be many megabytes.
    match data.split_once(',') {
        Some((metadata, payload))
            if metadata.starts_with("data:")
                && metadata.ends_with(";base64")
                && !metadata[5..metadata.len() - 7].contains([';', ',']) =>
        {
            payload
        }
        _ => data,
    }
}

fn estimated_decoded_bytes(payload: &str) -> usize {
    let padding = payload
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'=')
        .count();
    (payload.len() / 4 * 3).saturating_sub(padding)
}

fn receive(index: usize, attachment: Attachment) -> Result<Received, IntakeError> {
    let label = if attachment.name.is_empty() {
        format!("attachment-{}", index + 1)
    } else {
        attachment.name.clone()
    };
    let payload = base64_payload(&attachment.data);
    if payload.is_empty() {
        return Err(IntakeError::Invalid(format!(
            "attachment {label}: empty payload"
        )));
    }
    let estimated = estimated_decoded_bytes(payload);
    if estimated > MAX_FILE_BYTES {
        return Err(IntakeError::Invalid(format!(
            "attachment {label}: exceeds size limit ({estimated} > {MAX_FILE_BYTES} bytes)"
        )));
    }
    let bytes = BASE64_STANDARD
        .decode(payload)
        .map_err(|_| IntakeError::Invalid(format!("attachment {label}: invalid base64 content")))?;
    let classification = classify::classify(&bytes, &[&attachment.mime_type], &label);
    if let Some(mime) = classify::normalize_mime(&attachment.mime_type)
        && mime != "application/octet-stream"
        && classification.mime.as_deref() != Some(mime.as_str())
    {
        tracing::warn!(
            "attachment {label}: mime mismatch ({mime} -> {})",
            classification.mime.as_deref().unwrap_or("unknown")
        );
    }
    if classification.class == Class::Image && bytes.len() > MAX_IMAGE_BYTES {
        return Err(IntakeError::Invalid(format!(
            "attachment {label}: image exceeds size limit ({} > {MAX_IMAGE_BYTES} bytes)",
            bytes.len()
        )));
    }
    Ok(Received {
        name: render::display_name(&attachment.name, &format!("file-{}", index + 1)),
        declared_mime: attachment.mime_type,
        bytes,
        classification,
    })
}

/// Attachments checked and stored, waiting to be understood.
pub struct StoredAttachments {
    stored: Vec<Stored>,
}

/// Checks and stores every attachment under `dir`. Only a malformed request or a storage
/// failure is an error, and then nothing is kept.
pub async fn store(
    dir: &Path,
    attachments: Vec<Attachment>,
) -> Result<StoredAttachments, IntakeError> {
    if attachments.len() > MAX_FILES {
        return Err(IntakeError::Invalid(format!(
            "too many attachments ({} > {MAX_FILES})",
            attachments.len()
        )));
    }
    let received = attachments
        .into_iter()
        .enumerate()
        .map(|(index, attachment)| receive(index, attachment))
        .collect::<Result<Vec<_>, _>>()?;
    let mut stored = Vec::with_capacity(received.len());
    for received in received {
        let name = store::stored_name(&received.name, received.classification.mime.as_deref());
        match store::save(dir, &name, &received.bytes).await {
            Ok(path) => stored.push(Stored { received, path }),
            Err(err) => {
                for stored in &stored {
                    if let Some(folder) = stored.path.parent() {
                        let _ = tokio::fs::remove_dir_all(folder).await;
                    }
                }
                return Err(IntakeError::Storage(err.to_string()));
            }
        }
    }
    Ok(StoredAttachments { stored })
}

impl StoredAttachments {
    /// The inputs to record after the message text, in order. An attachment that cannot be
    /// understood still yields a marker.
    pub async fn understand<T: Transcriber>(self, transcriber: &T) -> Vec<UserInput> {
        let stored = self.stored;
        let pending = stored
            .iter()
            .map(|stored| understand(stored, transcriber))
            .collect::<Vec<_>>();
        let understood = futures::stream::iter(pending)
            .buffered(CONCURRENCY)
            .collect::<Vec<_>>()
            .await;
        let transcripts = understood
            .iter()
            .filter(|understood| {
                matches!(
                    understood,
                    Understood::Block {
                        outcome: Outcome::Transcript { .. },
                        ..
                    }
                )
            })
            .count();
        let mut transcript_number = 0;
        let mut inputs = Vec::new();
        for (stored, understood) in stored.iter().zip(understood) {
            match understood {
                Understood::Image(path) => {
                    inputs.push(UserInput::LocalImage { path, detail: None });
                }
                Understood::Block {
                    mut outcome,
                    full_text,
                    images,
                } => {
                    if let Outcome::Transcript { text, .. } = &mut outcome {
                        transcript_number += 1;
                        let number = (transcripts > 1).then_some((transcript_number, transcripts));
                        *text = render::transcript_section(text, number);
                    }
                    let text = render::file_block(&render::FileBlock {
                        name: &stored.received.name,
                        mime: stored
                            .received
                            .classification
                            .mime
                            .as_deref()
                            .or(Some(stored.received.declared_mime.as_str())),
                        path: &stored.path,
                        full_text: full_text.as_deref(),
                        outcome: &outcome,
                    });
                    let end = text.len();
                    inputs.push(UserInput::Text {
                        text,
                        text_elements: vec![TextElement::new(
                            ByteRange { start: 0, end },
                            Some(codex_protocol::user_input::attachment_placeholder(
                                &stored.received.name,
                            )),
                        )],
                    });
                    inputs.extend(
                        images
                            .into_iter()
                            .map(|path| UserInput::LocalImage { path, detail: None }),
                    );
                }
            }
        }
        inputs
    }
}

/// The record's text: at most [`MAX_TEXT_CHARS`], saying where the rest is when cut.
fn text_outcome(text: &str, extent: TextExtent) -> Outcome {
    let text = text.trim();
    if text.is_empty() {
        return Outcome::NoExtractableText {
            partial: DocumentPartial::default(),
        };
    }
    let total_chars = text.chars().count();
    let shown = text
        .char_indices()
        .nth(MAX_TEXT_CHARS)
        .map_or(text, |(index, _)| &text[..index]);
    let cut = (total_chars > MAX_TEXT_CHARS).then_some(Cut {
        shown_chars: MAX_TEXT_CHARS,
        total_chars,
        extent,
    });
    Outcome::Extracted {
        text: shown.to_string(),
        cut,
        partial: DocumentPartial::default(),
    }
}

/// Saves the whole of a text read from a stored copy beside it.
async fn save_full_text(path: &Path, text: &str) -> Option<PathBuf> {
    let full_text = store::beside(path, "txt");
    tokio::fs::write(&full_text, text.as_bytes())
        .await
        .ok()
        .map(|()| full_text)
}

fn block(outcome: Outcome) -> Understood {
    Understood::Block {
        outcome,
        full_text: None,
        images: Vec::new(),
    }
}

async fn understand<T: Transcriber>(stored: &Stored, transcriber: &T) -> Understood {
    let received = &stored.received;
    let classification = &received.classification;
    let mime = classification.mime.as_deref();
    // Only bytes that show a word-processor format are read as one.
    if let Some(format) =
        classify::sniff_mime(&received.bytes).and_then(|sniffed| extract::textutil_format(&sniffed))
    {
        return match extract::textutil(&stored.path, format).await {
            Ok(text) => Understood::Block {
                full_text: save_full_text(&stored.path, &text).await,
                outcome: text_outcome(&text, TextExtent::Whole),
                images: Vec::new(),
            },
            Err(_) => block(Outcome::ReadFailure),
        };
    }
    match classification.class {
        Class::Image => {
            if !media::is_heic(mime, &received.name) {
                return Understood::Image(stored.path.clone());
            }
            match media::heic_to_jpeg(&stored.path).await {
                Some(path) => Understood::Image(path),
                None => block(Outcome::MediaFailed {
                    capability: "image",
                }),
            }
        }
        Class::Audio => transcribe(stored, transcriber).await,
        Class::Video => block(Outcome::NoModel {
            capability: "video",
        }),
        Class::Text => block(text_outcome(
            &classify::decode(&received.bytes, classification.charset),
            TextExtent::Whole,
        )),
        Class::Document if mime == Some("application/pdf") => pdf(stored).await,
        Class::Document | Class::Archive | Class::Binary => block(Outcome::UnsupportedFormat {
            mime: mime
                .map(str::to_string)
                .or_else(|| classify::normalize_mime(&received.declared_mime)),
            path: stored.path.to_string_lossy().into_owned(),
        }),
    }
}

async fn transcribe<T: Transcriber>(stored: &Stored, transcriber: &T) -> Understood {
    let received = &stored.received;
    if received.bytes.len() > media::MAX_TRANSCRIPTION_BYTES {
        return block(Outcome::MediaFailed {
            capability: "audio",
        });
    }
    if received.bytes.len() < media::MIN_AUDIO_BYTES {
        return block(Outcome::Transcript {
            text: render::TOO_SMALL_AUDIO_TRANSCRIPT.to_string(),
            cut: None,
        });
    }
    let audio = AudioFile {
        bytes: received.bytes.clone(),
        file_name: stored
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        mime_type: received
            .classification
            .mime
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_string()),
    };
    let text = tokio::time::timeout(media::TRANSCRIPTION_TIMEOUT, transcriber.transcribe(audio))
        .await
        .ok()
        .and_then(|result| {
            result
                .inspect_err(|err| tracing::warn!("audio transcription failed: {err}"))
                .ok()
        })
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    match text {
        Some(text) => Understood::Block {
            full_text: save_full_text(&stored.path, &text).await,
            outcome: Outcome::Transcript { text, cut: None },
            images: Vec::new(),
        },
        None => block(Outcome::MediaFailed {
            capability: "audio",
        }),
    }
}

async fn pdf(stored: &Stored) -> Understood {
    let content = match extract::pdf(stored.received.bytes.clone()).await {
        Ok(Ok(content)) => content,
        Ok(Err(err)) => {
            tracing::warn!("PDF attachment could not be read: {err}");
            return block(Outcome::ReadFailure);
        }
        Err(err) => {
            tracing::warn!("PDF attachment could not be read: {err:?}");
            return block(Outcome::ReadFailure);
        }
    };
    let mut images = Vec::with_capacity(content.images.len());
    for (index, image) in content.images.iter().enumerate() {
        let path = store::beside(&stored.path, &format!("page-{}.png", index + 1));
        if tokio::fs::write(&path, &image.png).await.is_ok() {
            images.push(path);
        }
    }
    let text = content.text.trim();
    let partial = DocumentPartial {
        pages: (content.pages.len() < content.page_count)
            .then_some((content.pages.len(), content.page_count)),
        text_truncated: content.text_truncated,
        images_truncated: content.images_truncated,
    };
    let outcome = if !text.is_empty() {
        let extent = if content.text_truncated {
            TextExtent::ExtractionCapped
        } else {
            TextExtent::Whole
        };
        let mut outcome = text_outcome(text, extent);
        if let Outcome::Extracted { partial: slot, .. } = &mut outcome {
            *slot = partial;
        }
        outcome
    } else if !images.is_empty() {
        Outcome::RenderedToImages { partial }
    } else {
        Outcome::NoExtractableText { partial }
    };
    let full_text = if text.is_empty() {
        None
    } else {
        save_full_text(&stored.path, text).await
    };
    Understood::Block {
        outcome,
        full_text,
        images,
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
