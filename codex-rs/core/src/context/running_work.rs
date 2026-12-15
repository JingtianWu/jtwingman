//! One unfinished task of the conversation's background work, as slow thinking reads it in each
//! step: user-role data that lasts for that step's request only.

use super::ContextualUserFragment;
use codex_context_fragments::FragmentRole;
use codex_protocol::models::ContentItemKind;

pub(crate) struct RunningWorkTask<'a>(pub(crate) &'a str);

impl ContextualUserFragment for RunningWorkTask<'_> {
    fn role(&self) -> FragmentRole {
        FragmentRole::User
    }

    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("background_work.running_task".into())
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("<running_work>\n", "\n</running_work>")
    }

    fn body(&self) -> String {
        self.0.to_string()
    }
}
