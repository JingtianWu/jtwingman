use std::collections::HashSet;

use pretty_assertions::assert_eq;

use super::*;
use crate::grammar::Span;
use crate::json_call::JsonCandidate;
use crate::json_call::JsonSyntax;

fn json(raw: &str) -> JsonScan {
    scan_plain_text_json_tool_call(raw, 0, None)
}

fn slice(raw: &str, span: Span) -> &str {
    &raw[span.start..span.end]
}

#[test]
fn complete_json_calls_end_before_visible_text() {
    for raw in [
        "[read]\n{\"path\":\"/tmp/file\"}[/read]visible",
        "[read]\n{\"path\":\"/tmp/file\"}[END_TOOL_REQUEST]visible",
        "<|channel|>commentary to=read code<|message|>{\"path\":\"/tmp/file\"}<|call|>visible",
    ] {
        let JsonScan::Complete { candidate, end } = json(raw) else {
            panic!("not complete: {raw}");
        };
        assert_eq!(
            (
                &raw[end..],
                slice(raw, candidate.name),
                slice(raw, candidate.payload.expect("payload"))
            ),
            ("visible", "read", "{\"path\":\"/tmp/file\"}"),
            "{raw}"
        );
    }
}

type PrefixCase<'a> = (&'a str, Option<(JsonSyntax, &'a str, bool)>);

#[test]
fn streaming_prefixes_are_classified() {
    let cases: [PrefixCase<'_>; 6] = [
        ("[tool", None),
        ("[tool:re", Some((JsonSyntax::ToolBracket, "re", false))),
        ("[read]", Some((JsonSyntax::NamedBracket, "read", true))),
        ("comment", None),
        (
            "commentary to=read co",
            Some((JsonSyntax::Harmony, "read", true)),
        ),
        (
            "[read]\n{\"path\":1}[/re",
            Some((JsonSyntax::NamedBracket, "read", true)),
        ),
    ];
    for (raw, expected) in cases {
        let JsonScan::Prefix { candidate } = json(raw) else {
            panic!("not a prefix: {raw}");
        };
        let seen = candidate.map(|candidate: JsonCandidate| {
            (
                candidate.syntax,
                slice(raw, candidate.name),
                candidate.name_complete,
            )
        });
        assert_eq!(seen, expected, "{raw}");
    }
}

#[test]
fn an_incomplete_object_carries_its_lexical_state() {
    let raw = "[tool:read]{\"value\":\"still open";
    let JsonScan::Prefix {
        candidate: Some(candidate),
    } = json(raw)
    else {
        panic!("not a prefix with a candidate");
    };
    assert_eq!(
        (
            candidate.json,
            slice(raw, candidate.payload.expect("payload"))
        ),
        (
            Some(crate::grammar::JsonObjectScanState {
                depth: 1,
                escaped: false,
                in_string: true,
            }),
            "{\"value\":\"still open"
        )
    );
}

#[test]
fn a_text_part_boundary_is_the_named_headers_line_break() {
    let raw = "[read]{\"path\":\"/tmp/file\"}[/read]";
    let boundaries: HashSet<usize> = ["[read]".len()].into();
    assert!(matches!(
        scan_plain_text_json_tool_call(raw, 0, Some(&boundaries)),
        JsonScan::Complete { .. }
    ));
    assert!(matches!(json(raw), JsonScan::Invalid { .. }));
}

#[test]
fn names_stop_at_120_characters() {
    let builds: [fn(&str) -> String; 2] = [
        |name| format!("[{name}]\n{{}}[/{name}]"),
        |name| format!("analysis to={name} code {{}}"),
    ];
    for build in builds {
        assert!(matches!(
            json(&build(&"x".repeat(120))),
            JsonScan::Complete { .. }
        ));
        let JsonScan::Invalid { at, .. } = json(&build(&"x".repeat(121))) else {
            panic!("not invalid");
        };
        assert!(at > 0);
    }
}

#[test]
fn a_wrong_named_closer_is_not_consumed() {
    let raw = "[read]\n{\"path\":\"/tmp/file\"}[/write] visible";
    let JsonScan::Invalid {
        at,
        candidate: Some(candidate),
    } = json(raw)
    else {
        panic!("not invalid with a candidate");
    };
    assert_eq!(
        (&raw[at..], slice(raw, candidate.payload.expect("payload"))),
        ("[/write] visible", "{\"path\":\"/tmp/file\"}")
    );
}

#[test]
fn every_partial_optional_closer_is_held() {
    let call = "[tool:read]{\"path\":\"/tmp/file\"}";
    for marker in ["<|call|>", "[END_TOOL_REQUEST]", "[/read]"] {
        for split in 1..marker.len() {
            let raw = format!("{call}{}", &marker[..split]);
            assert!(matches!(json(&raw), JsonScan::Prefix { .. }), "{raw}");
        }
        let JsonScan::Complete { end, .. } = json(&format!("{call}{marker}")) else {
            panic!("not complete: {marker}");
        };
        assert_eq!(end, call.len() + marker.len());
    }
    let JsonScan::Complete { end, .. } = json(&format!("{call}<|cap")) else {
        panic!("not complete");
    };
    assert_eq!(end, call.len());
}

fn strip(raw: &str) -> String {
    strip_plain_text_tool_call_blocks(raw, None)
}

#[test]
fn inline_bracket_text_is_kept() {
    for raw in [
        "Compare [x] and [y].",
        "Example [tool:read]{\"path\":\"example.txt\"}",
    ] {
        assert_eq!(strip(raw), raw);
    }
}

#[test]
fn unicode_indented_calls_are_stripped_after_any_line_break() {
    for line_break in ["\n", "\r", "\r\n"] {
        let prefix = format!("Before{line_break}");
        let suffix = format!("{line_break}After");
        let json = format!("[read]{line_break}{{\"path\":\"example.txt\"}}[/read]");
        let xml = "[tool:read]<parameter=path>example.txt</parameter>";
        let adjacent = "[tool:write]{\"path\":\"output.txt\"}";
        assert_eq!(
            [
                strip(&format!("{prefix}\u{a0}\t{json}{suffix}")),
                strip(&format!("{prefix}\u{2003}{xml} {adjacent}{suffix}")),
            ],
            [format!("{prefix}After"), format!("{prefix}After")],
            "{line_break:?}"
        );
    }
}

#[test]
fn protected_calls_are_kept_and_adjacent_ones_stripped() {
    let protected_call = "[read]\n{\"path\":\"example.txt\"}\n[/read]";
    let unprotected_call = "[read]\n{\"path\":\"secret.txt\"}\n[/read]";
    let raw = format!("{protected_call}\n{unprotected_call}");
    let end = protected_call.len();
    let first = move |_: &str| vec![Span { start: 0, end }];
    assert_eq!(
        (
            strip_plain_text_tool_call_blocks(&raw, Some(&first)),
            strip(&raw)
        ),
        (format!("{protected_call}\n"), String::new())
    );
}

#[test]
fn protection_is_checked_for_every_adjacent_call() {
    let first = "[read]\n{\"path\":\"secret.txt\"}\n[/read]";
    let second = "[server]\n{\"host\":\"example.test\"}\n[/server]";
    let raw = format!("{first}\n{second}");
    let second_start = raw.find(second).expect("second");
    let length = raw.len();
    let protected = move |_: &str| {
        vec![Span {
            start: second_start,
            end: length,
        }]
    };
    assert_eq!(
        strip_plain_text_tool_call_blocks(&raw, Some(&protected)),
        second
    );
}

#[test]
fn a_balanced_block_with_invalid_json_is_kept() {
    let raw = "[read]\n{\"path\":}\n[/read]";
    assert_eq!(strip(raw), raw);
}

#[test]
fn a_long_repeated_incomplete_candidate_is_kept() {
    let json_raw = "[tool:read] {\n".repeat(20_000);
    let JsonScan::Prefix {
        candidate: Some(candidate),
    } = json(&json_raw)
    else {
        panic!("not a JSON prefix");
    };
    assert_eq!(
        candidate.payload.map(|payload| payload.end),
        Some(json_raw.len())
    );
    assert_eq!(strip(&json_raw), json_raw);

    let xml_raw = "<function=read><parameter=x>x\n".repeat(20_000);
    let crate::grammar::XmlishScan::Prefix {
        candidate: Some(candidate),
        ..
    } = crate::grammar::scan_xmlish_tool_call(&xml_raw, 0, None)
    else {
        panic!("not an XML prefix");
    };
    assert_eq!(
        candidate.payload.map(|payload| payload.end),
        Some(xml_raw.len())
    );
    assert_eq!(strip(&xml_raw), xml_raw);
}

#[test]
fn far_invalid_candidates_are_kept() {
    let xml = "<function=read><parameter=x>x\n".repeat(256) + "</parameter>X";
    let json = "[read]\n{\n".repeat(256) + &"}".repeat(256) + "[/wrong]";
    assert_eq!((strip(&xml), strip(&json)), (xml.clone(), json.clone()));
}

#[test]
fn standalone_blocks_parse_in_every_form() {
    let raw = "[tool:read]{\"path\":\"a\"}\n<function=write>\n<parameter=content>\nhello\n</parameter>\n</function>\n";
    let blocks = parse_standalone_plain_text_tool_call_blocks(raw, &ParseOptions::default(), None)
        .expect("blocks");
    let seen: Vec<(String, String)> = blocks
        .iter()
        .map(|block| {
            (
                block.name.clone(),
                serde_json::Value::Object(block.arguments.clone()).to_string(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            ("read".to_string(), "{\"path\":\"a\"}".to_string()),
            ("write".to_string(), "{\"content\":\"hello\"}".to_string()),
        ]
    );
    assert_eq!(
        parse_standalone_plain_text_tool_call_blocks(
            "Sure. [tool:read]{\"path\":\"a\"}",
            &ParseOptions::default(),
            None
        ),
        None
    );
}
