//! Repair of tool calls a model writes as plain text: a reply that is only calls in a known text
//! form becomes real tool calls; calls mixed into visible text are removed from it, and never run;
//! while a reply streams, text that may be a call is held back until it is decided.

use std::collections::HashSet;

mod grammar;
mod json_call;
mod promote;
mod protection;
mod scan;
mod sequences;
mod stream;
mod stream_end;
#[cfg(test)]
mod test_support;

pub use grammar::Span;
pub use promote::Normalization;
pub use promote::normalize_terminal_message;
pub use promote::project_standalone_plain_text_tool_call_message;
pub use scan::MAX_PAYLOAD_BYTES;
pub use scan::ParseOptions;
pub use scan::PlainTextToolCallBlock;
pub use scan::parse_standalone_plain_text_tool_call_blocks;
pub use scan::strip_plain_text_tool_call_blocks;
pub use sequences::Projection;
pub use sequences::ScrubOptions;
pub use sequences::project_scrubbed_plain_text_tool_call_message;
pub use stream::PlainTextToolCallStream;

/// Which names a request's tools have, exactly and by prefix.
pub trait NameMatcher {
    fn has_exact_name(&self, name: &str) -> bool;
    fn has_name_prefix(&self, prefix: &str) -> bool;
}

/// The tool names of one request.
#[derive(Debug, Clone, Default)]
pub struct ToolNames(pub HashSet<String>);

impl NameMatcher for ToolNames {
    fn has_exact_name(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    fn has_name_prefix(&self, prefix: &str) -> bool {
        self.0.iter().any(|name| name.starts_with(prefix))
    }
}

/// The ranges of a text that must stay literal: Markdown code.
pub type ProtectedRanges = dyn Fn(&str) -> Vec<Span> + Send + Sync;

pub(crate) fn is_protected(offset: usize, ranges: &[Span]) -> bool {
    ranges
        .iter()
        .any(|range| offset >= range.start && offset < range.end)
}

/// Whether text is empty once JavaScript's `trim` has run.
pub(crate) fn is_blank(text: &str) -> bool {
    text.chars().all(grammar::is_js_whitespace)
}
