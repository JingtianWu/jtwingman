use crate::AnnotatedContent;
use codex_history::entry::ContextEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::ItemMetadata;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_protocol::models::ContentItemKind;

/// Where a fragment goes: the context JT gives the model, or a user message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FragmentRole {
    Context,
    User,
}

/// A rendered contextual fragment and the role that owns its annotated content.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedFragment {
    role: FragmentRole,
    content: AnnotatedContent,
}

impl RenderedFragment {
    /// Creates a rendered fragment without separating its role and annotated content.
    pub fn new(role: FragmentRole, content: AnnotatedContent) -> Self {
        Self { role, content }
    }

    /// Returns the role associated with this fragment.
    pub fn role(&self) -> FragmentRole {
        self.role
    }

    /// Returns this fragment's model-visible content and classification.
    pub fn annotated_content(&self) -> &AnnotatedContent {
        &self.content
    }

    /// Separates the role and annotated content at an API boundary.
    pub fn into_parts(self) -> (FragmentRole, AnnotatedContent) {
        (self.role, self.content)
    }
}

impl From<RenderedFragment> for NewEntry {
    fn from(fragment: RenderedFragment) -> Self {
        let role = fragment.role();
        rendered_entry(role, vec![fragment])
    }
}

/// One entry holding `fragments`, which share `role`, in order.
pub fn rendered_entry(role: FragmentRole, fragments: Vec<RenderedFragment>) -> NewEntry {
    debug_assert!(fragments.iter().all(|fragment| fragment.role() == role));
    let (content, content_kinds): (Vec<_>, Vec<_>) = fragments
        .into_iter()
        .map(|fragment| fragment.into_parts().1.into_parts())
        .unzip();
    let body = match role {
        FragmentRole::Context => EntryBody::Context(ContextEntry { content }),
        FragmentRole::User => EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content,
            phase: None,
            signature: None,
        }),
    };
    NewEntry {
        metadata: Some(ItemMetadata {
            content_item_kinds: Some(content_kinds),
            ..Default::default()
        }),
        ..NewEntry::new(body)
    }
}

/// Context payload that is injected as a message fragment.
///
/// Implementations own the response role and provide the exact fragment body.
/// Marked fragments also provide start/end markers used to recognize injected
/// context later. `render()` concatenates markers and body without adding
/// separators, so implementations should include any whitespace they need
/// between tags in `body()`. Unmarked fragments should leave both markers empty,
/// in which case the default helpers render only the body and never match
/// arbitrary text.
pub trait ContextualUserFragment {
    fn role(&self) -> FragmentRole;

    /// Returns a stable `<feature>.<name>` classification, using `generic` for shared fragments.
    fn content_kind(&self) -> ContentItemKind;

    /// Whether this fragment must be recorded as its own entry.
    fn requires_separate_message(&self) -> bool {
        false
    }

    fn markers(&self) -> (&'static str, &'static str);

    fn body(&self) -> String;

    fn type_markers() -> (&'static str, &'static str)
    where
        Self: Sized;

    fn matches_text(text: &str) -> bool
    where
        Self: Sized,
    {
        let (start_marker, end_marker) = Self::type_markers();
        matches_marked_text(start_marker, end_marker, text)
    }

    fn render(&self) -> String {
        let (start_marker, end_marker) = self.markers();
        let body = self.body();
        if start_marker.is_empty() && end_marker.is_empty() {
            return body;
        }

        format!("{start_marker}{body}{end_marker}")
    }

    /// Renders the role, model-visible content, and classification together.
    fn render_fragment(&self) -> RenderedFragment {
        RenderedFragment::new(
            self.role(),
            AnnotatedContent::input_text(self.render(), self.content_kind()),
        )
    }

    fn into(self) -> NewEntry
    where
        Self: Sized,
    {
        NewEntry::from(self.render_fragment())
    }

    fn into_boxed_entry(self: Box<Self>) -> NewEntry {
        NewEntry::from(self.render_fragment())
    }
}

/// Recognizes a recorded fragment by its opening and closing markers.
pub fn matches_marked_text(start_marker: &str, end_marker: &str, text: &str) -> bool {
    if start_marker.is_empty() || end_marker.is_empty() {
        return false;
    }

    let trimmed = text.trim_start();
    let starts_with_marker = trimmed
        .get(..start_marker.len())
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(start_marker));
    let trimmed = trimmed.trim_end();
    let ends_with_marker = trimmed
        .get(trimmed.len().saturating_sub(end_marker.len())..)
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(end_marker));
    starts_with_marker && ends_with_marker
}
