use super::ContextualUserFragment;
use codex_context_fragments::FragmentRole;
use codex_history::PendingReasoningRequest;
use codex_protocol::models::ContentItemKind;
use codex_utils_output_truncation::TruncationPolicy;
use codex_utils_output_truncation::truncate_text;

pub(crate) struct PendingReasoning<'a>(pub(crate) &'a [PendingReasoningRequest]);

impl ContextualUserFragment for PendingReasoning<'_> {
    fn role(&self) -> FragmentRole {
        FragmentRole::Context
    }

    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("reasoning.pending_requests".into())
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        (
            "<pending_reasoning_requests>\n",
            "\n</pending_reasoning_requests>",
        )
    }

    fn body(&self) -> String {
        let requests = self
            .0
            .iter()
            .map(|request| format!("- “{}”", request.text))
            .collect::<Vec<_>>()
            .join("\n");
        // Originals remain in retained context; only the model projection is bounded.
        let requests = truncate_text(&requests, TruncationPolicy::Bytes(3_000));
        format!(
            "Earlier reasoning was interrupted before a response or tool call\nwas accepted. Consider these requests together, using the\nconversation to interpret additions, corrections, or cancellations:\n{requests}"
        )
    }
}
