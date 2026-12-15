use pretty_assertions::assert_eq;

use super::*;

fn scan(text: &str) -> XmlishScan {
    scan_xmlish_tool_call(text, 0, None)
}

fn kind(scan: &XmlishScan) -> &'static str {
    match scan {
        XmlishScan::Invalid { .. } => "invalid",
        XmlishScan::Prefix { .. } => "prefix",
        XmlishScan::Complete { .. } => "complete",
    }
}

#[test]
fn incomplete_syntax_is_a_prefix() {
    for raw in [
        "[tool:read]<parameter=path>/tmp/file",
        "[read]\n<parameter=path>/tmp/file",
    ] {
        assert_eq!(kind(&scan(raw)), "prefix", "{raw}");
    }
}

#[test]
fn the_supported_complete_forms_end_before_visible_text() {
    for raw in [
        "[tool:read]<parameter=path>/tmp/file</parameter>",
        "[read]\n<parameter=path>/tmp/file</parameter></function>",
    ] {
        let XmlishScan::Complete { end, .. } = scan(&format!("{raw}\nvisible")) else {
            panic!("not complete: {raw}");
        };
        assert_eq!(end, raw.len());
    }
}

#[test]
fn names_of_120_characters_are_accepted_at_both_tags() {
    let name = "x".repeat(120);
    let raw = format!("<function={name}><parameter={name}>value</parameter></function>");
    assert_eq!(kind(&scan(&raw)), "complete");
}

#[test]
fn tags_match_any_case_and_names_keep_theirs() {
    let raw = "<FuNcTiOn=Read><PaRaMeTeR=Path>value</pArAmEtEr></fUnCtIoN>";
    let XmlishScan::Complete { candidate, .. } = scan(raw) else {
        panic!("not complete");
    };
    let parameter = candidate.parameters[0];
    assert_eq!(
        (
            &raw[candidate.name.start..candidate.name.end],
            &raw[parameter.name.start..parameter.name.end]
        ),
        ("Read", "Path")
    );
}

#[test]
fn names_past_120_characters_are_invalid() {
    let long = "x".repeat(121);
    for raw in [
        format!("<function={long}"),
        format!("<function=read><parameter={long}"),
    ] {
        assert_eq!(kind(&scan(&raw)), "invalid");
    }
}

#[test]
fn spans_are_absolute() {
    let call = [
        "<function=write>",
        "<parameter=content>",
        "  hello",
        "</parameter>",
        "</function>",
    ]
    .join("\n");
    let raw = format!("  {call}\nvisible");
    let XmlishScan::Complete { candidate, end } = scan_xmlish_tool_call(&raw, 2, None) else {
        panic!("not complete");
    };
    let payload = candidate.payload.expect("payload");
    let parameter = candidate.parameters[0];
    assert_eq!(
        (
            &raw[candidate.name.start..candidate.name.end],
            &raw[payload.start..payload.end],
            candidate.parameters.len(),
            &raw[parameter.name.start..parameter.name.end],
            &raw[parameter.value.start..parameter.value.end],
            end,
        ),
        (
            "write",
            "\n<parameter=content>\n  hello\n</parameter>\n",
            1,
            "content",
            "\n  hello\n",
            2 + call.len(),
        )
    );
}

#[test]
fn an_incomplete_body_span_is_measured_in_utf8_bytes() {
    let raw = format!("<function=read>{}", "\u{a0}".repeat(128_001));
    let XmlishScan::Prefix {
        candidate: Some(candidate),
        ..
    } = scan(&raw)
    else {
        panic!("not a prefix with a candidate");
    };
    assert_eq!(
        byte_length_within_limit(candidate.payload.expect("payload"), 256_000),
        None
    );
}

#[test]
fn a_partial_function_close_is_outside_the_payload_cap() {
    let prefix = format!("<function=read>{}</func", " ".repeat(255_999));
    let XmlishScan::Prefix {
        candidate: Some(candidate),
        ..
    } = scan(&prefix)
    else {
        panic!("not a prefix with a candidate");
    };
    assert_eq!(
        byte_length_within_limit(candidate.payload.expect("payload"), 256_000),
        Some(255_999)
    );
    assert_eq!(kind(&scan(&format!("{prefix}tion>"))), "complete");
}

#[test]
fn whitespace_is_javascripts() {
    assert_eq!(
        (
            skip_whitespace("\u{feff}\u{3000} x", 0),
            skip_whitespace("\u{85}x", 0),
            skip_line_indentation("\u{2003}\t\nx", 0),
        ),
        (7, 0, 4)
    );
}
