use super::*;
use pretty_assertions::assert_eq;

/// Everything the partitioner shows, after streaming `chunks` and flushing.
fn visible(chunks: &[&str]) -> String {
    let mut partitioner = ReasoningTagPartitioner::default();
    let mut deltas = Vec::new();
    for chunk in chunks {
        deltas.extend(partitioner.push_visible(chunk));
    }
    deltas.extend(partitioner.flush());
    deltas
        .into_iter()
        .filter_map(|delta| match delta {
            TagDelta::Text(text) => Some(text),
            TagDelta::Thinking(_) => None,
        })
        .collect()
}

#[test]
fn tagged_reasoning_is_split_from_visible_text_across_chunks() {
    assert_eq!(
        visible(&["<thi", "nk>plan</th", "ink>\n\nAnswer."]),
        "\n\nAnswer."
    );
    assert_eq!(visible(&["<thinking a=\"x>y\">plan</thinking>Hi"]), "Hi");
}

#[test]
fn text_without_tags_streams_at_once() {
    let mut partitioner = ReasoningTagPartitioner::default();
    assert_eq!(
        partitioner.push_visible("Hello, world"),
        vec![TagDelta::Text("Hello, world".to_string())]
    );
    assert!(!partitioner.has_pending());
    // A tag that could still complete waits.
    assert_eq!(
        partitioner.push_visible(" and <th"),
        vec![TagDelta::Text(" and ".to_string())]
    );
    assert!(partitioner.has_pending_syntax());
}

#[test]
fn tags_inside_markdown_code_are_text() {
    assert_eq!(
        visible(&["Use `<think>` like this.", "\n"]),
        "Use `<think>` like this.\n"
    );
    assert_eq!(
        visible(&["```\n<think>x</think>\n", "```\nDone."]),
        "```\n<think>x</think>\n```\nDone."
    );
    // The closing backtick arrives later; the tag waits for it.
    let mut partitioner = ReasoningTagPartitioner::default();
    assert_eq!(
        partitioner.push_visible("Say `<think>"),
        vec![TagDelta::Text("Say ".to_string())]
    );
    assert_eq!(
        partitioner.push_visible("` now"),
        vec![TagDelta::Text("`<think>` now".to_string())]
    );
}

#[test]
fn unclosed_reasoning_becomes_text_again_unless_strict() {
    assert_eq!(visible(&["<think>never closed"]), "never closed");
    assert_eq!(
        visible(&["Before <think>never closed"]),
        "Before <think>never closed"
    );
    let mut strict = ReasoningTagPartitioner::default();
    strict.mark_strict();
    assert_eq!(strict.push_visible("<think>hidden"), Vec::new());
    assert_eq!(
        strict.flush(),
        vec![TagDelta::Thinking("hidden".to_string())]
    );
}

#[test]
fn private_reasoning_is_never_emitted() {
    let mut partitioner = ReasoningTagPartitioner::default();
    let mut deltas = partitioner.push_visible("<internal>secret</internal>Shown");
    deltas.extend(partitioner.flush());
    assert_eq!(deltas, vec![TagDelta::Text("Shown".to_string())]);
}

#[test]
fn a_stray_close_tag_is_text_in_visible_mode() {
    assert_eq!(visible(&["a </think> b"]), "a </think> b");
}

#[test]
fn other_angle_brackets_stream_as_text() {
    assert_eq!(visible(&["1 < 2 and <div>"]), "1 < 2 and <div>");
}

#[test]
fn blank_lines_retain_list_continuation_context() {
    assert_eq!(
        visible(&["- item\n\n", "    <think>private</think>\n"]),
        "- item\n\n    \n"
    );
}

#[test]
fn table_separator_can_change_header_code_ownership() {
    assert_eq!(
        visible(&["| `x | <think>private</think> | y` |\n", "| - | - | - |\n"]),
        "| `x |  | y` |\n| - | - | - |\n"
    );
}

#[test]
fn autolinks_do_not_create_code_spans() {
    assert_eq!(
        partition(&["<https://example.org/`> <think>secret</think> ` after"]),
        (
            "<https://example.org/`>  ` after".to_string(),
            "secret".to_string()
        )
    );
}

#[test]
fn unfinished_code_delimiter_reports_pending_syntax() {
    let mut partitioner = ReasoningTagPartitioner::default();
    partitioner.push_visible("Use `");
    assert!(partitioner.has_pending());
    assert!(partitioner.has_pending_syntax());
}

#[test]
fn markdown_partition_is_invariant_at_chunk_boundaries() {
    let cases = [
        (
            "self-closing tags are depth-neutral",
            "Before<thinking/>After",
            "BeforeAfter",
            "",
        ),
        (
            "adjacent orphan closes keep prior valid output",
            "Before<think>x</think></think>After",
            "Before</think>After",
            "x",
        ),
        (
            "quoted greater-than delimiters do not end tags",
            "Before <think data-x=\">\">hidden</think> After",
            "Before  After",
            "hidden",
        ),
        (
            "provider tags retain the previous Unicode whitespace grammar",
            "<think >hidden</think>After",
            "After",
            "hidden",
        ),
        (
            "unequal backtick runs do not own reasoning",
            "before ```<think>private</think>`` after",
            "before ````` after",
            "private",
        ),
        (
            "a closing backtick run is not stable before its following byte",
            "`<think>x</think> ```a```",
            "` ```a```",
            "x",
        ),
        (
            "a stable code span does not release a later unresolved delimiter",
            "    `|\n``<think>x</think>\n``",
            "    `|\n``<think>x</think>\n``",
            "",
        ),
        (
            "a stable inline span does not carry code certainty across a new block",
            "`x`\n>     ~~~<think>x</think>- <thinking/>\n\n",
            "`x`\n>     ~~~<think>x</think>- <thinking/>\n\n",
            "",
        ),
        (
            "tag release retains a partial indentation prefix for the next chunk",
            "\na<thinking/>\n\n\n    ~~~<thinking/>- \n",
            "\na\n\n\n    ~~~<thinking/>- \n",
            "",
        ),
        (
            "a lone carriage return invalidates same-line code certainty",
            "a<thinking/>\r\r    <think>x</think>",
            "a\r\r    <think>x</think>",
            "",
        ),
        (
            "one CRLF is not mistaken for a blank block boundary",
            "a\r\n    <think>x</think>",
            "a\r\n    ",
            "x",
        ),
        (
            "a whitespace-only CRLF blank line starts a new indented code block",
            "a\r\n \t\r\n    <think>x</think>",
            "a\r\n \t\r\n    <think>x</think>",
            "",
        ),
        (
            "indented code after an empty list item stays literal",
            "    `\n\n-\n      <think>x</think>",
            "    `\n\n-\n      <think>x</think>",
            "",
        ),
        (
            "paragraph-to-list transitions end inline code",
            "Paragraph `literal\n- <think>private</think> `visible",
            "Paragraph `literal\n-  `visible",
            "private",
        ),
        (
            "soft line breaks retain inline-code ownership",
            "Paragraph `literal\ncontinued <think>example</think>` after",
            "Paragraph `literal\ncontinued <think>example</think>` after",
            "",
        ),
        (
            "fast-path tags stop before later inline code",
            "<thinking/> text `<think>literal</think>`",
            " text `<think>literal</think>`",
            "",
        ),
        (
            "fast-path tags stop before newline-owned code",
            "- aa <thinking/>\n\n1.       <think>literal</think>",
            "- aa \n\n1.       <think>literal</think>",
            "",
        ),
        (
            "blockquote inline code retains its container context",
            "> Before `<think>literal</think>\n> after` tail",
            "> Before `<think>literal</think>\n> after` tail",
            "",
        ),
        (
            "list-item inline code retains its container context",
            "- Before `\n  <think>literal</think>\n  after` tail",
            "- Before `\n  <think>literal</think>\n  after` tail",
            "",
        ),
        (
            "list continuation indentation retains its container context",
            "- item\n\n    <think>private</think>\n",
            "- item\n\n    \n",
            "private",
        ),
        (
            "blockquote fences preserve literal tags",
            "> ```xml\n> <think>literal</think>\n> ```\n> tail",
            "> ```xml\n> <think>literal</think>\n> ```\n> tail",
            "",
        ),
        (
            "blockquote-relative indented code preserves literal tags",
            ">     <think>literal</think>",
            ">     <think>literal</think>",
            "",
        ),
        (
            "list-owned tilde fences preserve literal tags",
            "- ~~~xml\n  <think>literal</think>\n  ~~~\n",
            "- ~~~xml\n  <think>literal</think>\n  ~~~\n",
            "",
        ),
        (
            "indented code preserves literal tags",
            "    <think>literal</think>",
            "    <think>literal</think>",
            "",
        ),
        (
            "late indented-code events do not replay the next paragraph",
            "    code\n<think>private</think>\n",
            "    code\n\n",
            "private",
        ),
        (
            "a closing fence is not reused as context for the next block",
            " ```\ncode\n```\n\n<think>private</think>",
            " ```\ncode\n```\n\n",
            "private",
        ),
        (
            "GFM table code spans preserve literal tags",
            "| a | b |\n| - | - |\n| `<think>literal</think>` | y |",
            "| a | b |\n| - | - |\n| `<think>literal</think>` | y |",
            "",
        ),
        (
            "escaped backticks do not own reasoning",
            "before \\`<think>private</think>\\` after",
            "before \\`\\` after",
            "private",
        ),
        (
            "link destinations do not create code spans",
            "[label](url`x) <think>private</think> (y`) after",
            "[label](url`x)  (y`) after",
            "private",
        ),
        (
            "table cells do not share inline-code ownership",
            "| A | B |\n| - | - |\n| `x | <think>private</think> |\n| y` | z |",
            "| A | B |\n| - | - |\n| `x |  |\n| y` | z |",
            "private",
        ),
    ];
    for (name, input, text, thinking) in cases {
        let expected = (text.to_string(), thinking.to_string());
        let boundaries: Vec<_> = input
            .char_indices()
            .map(|(index, _)| index)
            .chain([input.len()])
            .collect();
        for split in &boundaries {
            assert_eq!(
                partition(&[&input[..*split], &input[*split..]]),
                expected,
                "{name}, split {split}"
            );
        }
        let chunks: Vec<_> = boundaries
            .windows(2)
            .map(|pair| &input[pair[0]..pair[1]])
            .collect();
        assert_eq!(partition(&chunks), expected, "{name}, character chunks");
    }
}

fn partition(chunks: &[&str]) -> (String, String) {
    let mut partitioner = ReasoningTagPartitioner::default();
    let mut deltas = Vec::new();
    for chunk in chunks {
        deltas.extend(partitioner.push_visible(chunk));
    }
    deltas.extend(partitioner.flush());
    let mut result = (String::new(), String::new());
    for delta in deltas {
        match delta {
            TagDelta::Text(text) => result.0.push_str(&text),
            TagDelta::Thinking(text) => result.1.push_str(&text),
        }
    }
    result
}

#[test]
fn code_regions_are_markdown_code_only() {
    let text = "Run `ls` then\n```\n[tool:read]{}\n```\nplain [x]";
    let regions: Vec<&str> = code_regions(text)
        .into_iter()
        .map(|(start, end)| &text[start..end])
        .collect();
    assert_eq!(
        (regions, code_regions("no code [here]")),
        (vec!["`ls`", "```\n[tool:read]{}\n```"], Vec::new())
    );
}
