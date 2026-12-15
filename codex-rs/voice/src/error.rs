use std::fmt;

/// How JT should treat a voice failure. The adapter chooses the class from what its provider
/// reported, so JT never reads a provider's error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceErrorClass {
    /// Reconnecting may repair it.
    Transient,
    /// Authentication, quota or billing: reconnecting cannot repair it.
    Permanent,
    /// A reply was asked for while one was in progress; the request can wait for it.
    ReplyInProgress,
    /// Nothing was playing or in progress to interrupt; nothing is wrong.
    NothingToInterrupt,
    /// The session's configuration was refused, such as an unknown voice.
    Configuration,
    /// The provider ended the session because nothing happened in it for too long. Voice rests
    /// until the user next asks for it, rather than reconnecting.
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceError {
    pub class: VoiceErrorClass,
    pub message: String,
}

impl VoiceError {
    pub fn new(class: VoiceErrorClass, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
        }
    }

    pub fn transient(message: impl Into<String>) -> Self {
        Self::new(VoiceErrorClass::Transient, message)
    }
}

impl fmt::Display for VoiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for VoiceError {}

/// The longest provider text JT logs, in characters.
const MAX_LOGGED_PROVIDER_TEXT_CHARS: usize = 300;

/// A provider's own words as JT logs them: the key removed, control characters escaped and
/// the length capped.
pub fn sanitized_provider_text(text: &str, secret: Option<&str>) -> String {
    let text = match secret.filter(|secret| !secret.is_empty()) {
        Some(secret) => text.replace(secret, "[REDACTED]"),
        None => text.to_string(),
    };
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    escaped
        .chars()
        .take(MAX_LOGGED_PROVIDER_TEXT_CHARS)
        .collect()
}
