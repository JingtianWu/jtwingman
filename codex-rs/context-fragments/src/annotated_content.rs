use codex_history::entry::ContextEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryParts;
use codex_history::entry::MessageEntry;
use codex_protocol::models::ContentItemKind;

/// Model-visible content paired with its harness-owned classification.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotatedContent {
    content: EntryContent,
    kind: ContentItemKind,
}

impl AnnotatedContent {
    /// Creates content and its classification together.
    pub fn new(content: EntryContent, kind: ContentItemKind) -> Self {
        Self { content, kind }
    }

    /// Creates model-visible text and its classification together.
    pub fn input_text(text: impl Into<String>, kind: ContentItemKind) -> Self {
        Self::new(EntryContent::Text { text: text.into() }, kind)
    }

    /// Returns the model-visible content.
    pub fn content(&self) -> &EntryContent {
        &self.content
    }

    /// Returns the model-visible content for an in-place update.
    pub fn content_mut(&mut self) -> &mut EntryContent {
        &mut self.content
    }

    /// Returns the classification associated with the content.
    pub fn kind(&self) -> &ContentItemKind {
        &self.kind
    }

    /// Separates the content from its classification at an API boundary.
    pub fn into_parts(self) -> (EntryContent, ContentItemKind) {
        (self.content, self.kind)
    }
}

/// Takes a message's or context's content together with its positional classifications.
///
/// Older entries, including stored conversations, may not have classifications. Missing ones
/// are classified as unknown so the content remains usable.
pub fn to_annotated_content(entry: &mut impl EntryParts) -> Option<Vec<AnnotatedContent>> {
    let (body, metadata) = entry.body_and_metadata_mut();
    let content = match body {
        EntryBody::Message(MessageEntry { content, .. })
        | EntryBody::Context(ContextEntry { content }) => content,
        _ => return None,
    };

    let kinds = metadata
        .as_mut()
        .and_then(|metadata| metadata.content_item_kinds.take())
        .unwrap_or_default();

    Some(
        std::mem::take(content)
            .into_iter()
            .zip(kinds.into_iter().chain(std::iter::repeat_with(|| {
                ContentItemKind("unknown".to_string())
            })))
            .map(|(content, kind)| AnnotatedContent::new(content, kind))
            .collect(),
    )
}

/// Replaces a message's or context's content and positional classifications together.
pub fn set_annotated_content(
    entry: &mut impl EntryParts,
    annotated_content: Vec<AnnotatedContent>,
) -> Option<()> {
    let (body, metadata) = entry.body_and_metadata_mut();
    let content = match body {
        EntryBody::Message(MessageEntry { content, .. })
        | EntryBody::Context(ContextEntry { content }) => content,
        _ => return None,
    };

    let (updated_content, content_item_kinds): (Vec<_>, Vec<_>) = annotated_content
        .into_iter()
        .map(AnnotatedContent::into_parts)
        .unzip();
    *content = updated_content;
    metadata.get_or_insert_default().content_item_kinds = Some(content_item_kinds);

    Some(())
}
