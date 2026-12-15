//! Model-owned recovery guidance after a content-filter block.

use codex_protocol::openai_models::ModelMessages;

const CONTENT_FILTER_GUIDANCE: &str = "Your previous response was blocked by a content filter. Do not treat this as a transient failure or try to reproduce or work around the blocked content through repeated attempts, altered formatting, splitting, encoding, or tools. Briefly explain the limitation and offer a permitted alternative. Continue unrelated authorized work.";
const MAX_CONTENT_FILTER_GUIDANCE_BYTES: usize = 512;

/// Resolves bounded recovery guidance from a model's catalog messages, falling back to the
/// bundled guidance without truncating instructions.
pub fn content_filter_guidance(messages: Option<&ModelMessages>) -> &str {
    messages
        .and_then(|messages| messages.content_filter_guidance.as_deref())
        .filter(|text| !text.trim().is_empty() && text.len() <= MAX_CONTENT_FILTER_GUIDANCE_BYTES)
        .unwrap_or(CONTENT_FILTER_GUIDANCE)
}

#[cfg(test)]
#[path = "content_filter_guidance_tests.rs"]
mod tests;
