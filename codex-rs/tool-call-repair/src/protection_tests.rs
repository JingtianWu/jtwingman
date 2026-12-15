use pretty_assertions::assert_eq;

use super::*;

/// Feeds earlier visible text, then asks about the next delta's first line.
fn verdict_for(prefix: &str, incoming: &str) -> Option<bool> {
    lookup(prefix, incoming).map(|lookup| lookup.is_protected(0))
}

fn lookup(prefix: &str, incoming: &str) -> Option<FenceLookup> {
    let mut state = ProtectionScanState::default();
    state.advance(prefix);
    state.fast_path(incoming)
}

#[test]
fn a_fence_closes_only_on_a_matching_run() {
    assert_eq!(
        [
            verdict_for("```\ninside\n~~~\n", "[read]\n"),
            verdict_for("````\ninside\n```\n", "[read]\n"),
            verdict_for("```\ninside\n```\n", "[read]\n"),
        ],
        [Some(true), Some(true), Some(false)]
    );
}

#[test]
fn a_backtick_in_a_backtick_info_string_is_declined() {
    assert_eq!(
        [
            verdict_for("```` ```\n", "[read]\n"),
            verdict_for("```js`\n", "[read]\n"),
        ],
        [None, None]
    );
}

#[test]
fn a_tilde_fence_with_a_backtick_in_its_info_string_is_tracked() {
    assert_eq!(verdict_for("~~~ js`\n", "[read]\n"), Some(true));
}

#[test]
fn only_spaces_and_tabs_pad_a_closing_fence() {
    assert_eq!(
        [
            verdict_for("```\nliteral\n```\u{a0}\n", "[read]\n"),
            verdict_for("```\nliteral\n```\t\n", "[read]\n"),
            verdict_for("```\nliteral\n```  \n", "[read]\n"),
        ],
        [Some(true), Some(false), Some(false)]
    );
}

#[test]
fn a_unicode_space_line_is_not_blank() {
    assert_eq!(verdict_for("a `code` b\n\u{a0}\n", "[read]\n"), None);
}

#[test]
fn unmodeled_shapes_are_declined() {
    for (prefix, incoming) in [
        ("a `code` b\n", "[read]\n"),
        ("> quoted\n", "[read]\n"),
        ("- item\n", "[read]\n"),
        ("para\n\n", "    [read]\n"),
        ("para\n\n", "\t[read]\n"),
        ("", "\t[read]\n"),
        ("para\n\n", "  \t[read]\n"),
        ("para\n\n", "    \t[read]\n"),
        ("para\n\n", "\t  [read]\n"),
        ("plain\n", "[read]"),
    ] {
        assert_eq!(
            verdict_for(prefix, incoming),
            None,
            "{prefix:?} {incoming:?}"
        );
    }
}

#[test]
fn a_bare_carriage_return_is_declined_and_crlf_is_tracked() {
    assert_eq!(
        [
            verdict_for("```\nliteral\n```\r", "[read]\n"),
            verdict_for("```\r[read]\r", "[read]\n"),
            verdict_for("```\nliteral\n", "```\r[read]\n"),
            verdict_for("```toml\r\n", "[read]\r\n"),
        ],
        [None, None, None, Some(true)]
    );
}

#[test]
fn a_blank_line_clears_paragraph_doubt_but_not_fence_doubt() {
    assert_eq!(
        [
            verdict_for("a `code` b\n\nplain\n", "[read]\n"),
            verdict_for("- item\n```\n\nplain\n", "[read]\n"),
        ],
        [Some(false), None]
    );
}

#[test]
fn each_line_start_has_its_verdict() {
    let incoming = ["plain", "```toml", "[a]", "[b]", "```", "plain2"].join("\n") + "\n";
    let lookup = lookup("", &incoming).expect("tracked");
    let plain = "plain\n".len();
    let a = plain + "```toml\n".len();
    let b = a + "[a]\n".len();
    let close = b + "[b]\n".len();
    let plain2 = close + "```\n".len();
    assert_eq!(
        [0, plain, a, b, close, plain2].map(|offset| lookup.is_protected(offset)),
        [false, true, true, true, true, false]
    );
}

#[test]
fn a_long_newline_free_stream_is_carried_whole() {
    let mut state = ProtectionScanState::default();
    for _ in 0..40_000 {
        state.advance("abcdefghij");
    }
    assert_eq!(state.partial_line.len(), 400_000);
}
