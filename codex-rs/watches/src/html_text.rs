//! A page's HTML as the text a person reads: one line for each block, whitespace collapsed.

use ego_tree::NodeId;
use ego_tree::iter::Edge;
use scraper::Html;
use scraper::Node;

/// Elements whose content is not page text: the head, code, drawings, embedded documents and
/// templates.
const DROPPED: [&str; 9] = [
    "head", "script", "style", "noscript", "svg", "math", "canvas", "iframe", "template",
];

/// Elements that start and end a line.
const BLOCKS: [&str; 42] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "dd",
    "details",
    "dialog",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "main",
    "nav",
    "ol",
    "option",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tr",
    "ul",
    "listing",
    "xmp",
];

/// Elements whose line breaks are the page's own.
const PREFORMATTED: [&str; 3] = ["pre", "listing", "xmp"];

/// Table cells, kept apart by a space.
const CELLS: [&str; 2] = ["td", "th"];

/// The text of `html`.
pub(crate) fn html_to_text(html: &str) -> String {
    let page = Html::parse_document(html);
    let mut text = Lines::default();
    let mut preformatted = 0usize;
    // The dropped element whose content is being passed over, if any.
    let mut skipping: Option<NodeId> = None;
    // The tree is walked by its edges, so a deeply nested page cannot exhaust the stack.
    for edge in page.tree.root().traverse() {
        match edge {
            Edge::Open(node) => {
                if skipping.is_some() {
                    continue;
                }
                match node.value() {
                    Node::Text(contents) => text.push(contents, preformatted > 0),
                    Node::Element(element) => match element.name() {
                        tag if DROPPED.contains(&tag) => skipping = Some(node.id()),
                        "br" => text.end_line(),
                        tag => Layout::of(tag).apply(&mut text, &mut preformatted, Side::Start),
                    },
                    Node::Document
                    | Node::Fragment
                    | Node::Doctype(_)
                    | Node::Comment(_)
                    | Node::ProcessingInstruction(_) => {}
                }
            }
            Edge::Close(node) => {
                if skipping.is_some() {
                    if skipping == Some(node.id()) {
                        skipping = None;
                    }
                    continue;
                }
                if let Node::Element(element) = node.value()
                    && element.name() != "br"
                {
                    Layout::of(element.name()).apply(&mut text, &mut preformatted, Side::End);
                }
            }
        }
    }
    text.end_line();
    text.lines.join("\n")
}

/// What an element does to the text where it starts and ends.
#[derive(Clone, Copy)]
struct Layout {
    block: bool,
    preformatted: bool,
    cell: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Start,
    End,
}

impl Layout {
    fn of(tag: &str) -> Self {
        Self {
            block: BLOCKS.contains(&tag),
            preformatted: PREFORMATTED.contains(&tag),
            cell: CELLS.contains(&tag),
        }
    }

    fn apply(self, text: &mut Lines, preformatted: &mut usize, side: Side) {
        if self.block {
            text.end_line();
        }
        if self.cell {
            text.push(" ", false);
        }
        if self.preformatted {
            match side {
                Side::Start => *preformatted += 1,
                Side::End => *preformatted = preformatted.saturating_sub(1),
            }
        }
    }
}

/// The text so far: finished lines and the line being written.
#[derive(Default)]
struct Lines {
    lines: Vec<String>,
    current: String,
}

impl Lines {
    /// Adds `text` to the current line; in preformatted text its line breaks end lines.
    fn push(&mut self, text: &str, preformatted: bool) {
        if !preformatted {
            self.current.push_str(text);
            return;
        }
        let mut parts = text.split('\n');
        if let Some(first) = parts.next() {
            self.current.push_str(first);
        }
        for part in parts {
            self.end_line();
            self.current.push_str(part);
        }
    }

    /// Ends the current line, whitespace collapsed; a blank line is left out.
    fn end_line(&mut self) {
        let line = self
            .current
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        self.current.clear();
        if !line.is_empty() {
            self.lines.push(line);
        }
    }
}
