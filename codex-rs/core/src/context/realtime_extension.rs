use super::ContextualUserFragment;
use codex_context_fragments::FragmentRole;
use codex_extension_api::PromptFragment;
use codex_protocol::models::ContentItemKind;

pub(crate) struct RealtimeExtensionContext {
    kind: ContentItemKind,
    text: String,
}

impl From<PromptFragment> for RealtimeExtensionContext {
    fn from(fragment: PromptFragment) -> Self {
        Self {
            kind: fragment.content_kind().clone(),
            text: crate::realtime_context::truncate_realtime_text_to_token_budget(
                fragment.text(),
                /*budget_tokens*/ 3_500,
            ),
        }
    }
}

impl ContextualUserFragment for RealtimeExtensionContext {
    fn content_kind(&self) -> ContentItemKind {
        self.kind.clone()
    }

    fn role(&self) -> FragmentRole {
        FragmentRole::Context
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("", "")
    }

    fn body(&self) -> String {
        self.text.clone()
    }
}
