use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

fn recover(chunks: &[&str]) -> Vec<RecoveredPart> {
    let mut recoverer = DsmlRecoverer::default();
    let mut parts = Vec::new();
    for chunk in chunks {
        parts.extend(recoverer.push(chunk).expect("recovers"));
    }
    parts.extend(recoverer.flush().expect("flushes"));
    parts
}

#[test]
fn a_dsml_tool_block_split_across_chunks_becomes_a_tool_call() {
    let parts = recover(&[
        "Reading. <｜DSML｜tool_ca",
        "lls><｜DSML｜invoke name=\"read\"><｜DSML｜parameter name=\"path\">a &amp; b</｜DSML｜parameter>",
        "</｜DSML｜invoke></｜DSML｜tool_calls> Done.",
    ]);
    assert_eq!(
        parts,
        vec![
            RecoveredPart::Text("Reading. ".to_string()),
            RecoveredPart::ToolCall {
                name: "read".to_string(),
                arguments: json!({ "path": "a & b" })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            },
            RecoveredPart::Text(" Done.".to_string()),
        ]
    );
}

#[test]
fn json_arguments_are_read_and_a_block_without_calls_stays_text() {
    let parts = recover(&[
        "<|DSML|tool_calls><|DSML|invoke name='run'>{\"x\": 1}</|DSML|invoke></|DSML|tool_calls>",
    ]);
    assert_eq!(
        parts,
        vec![RecoveredPart::ToolCall {
            name: "run".to_string(),
            arguments: json!({ "x": 1 }).as_object().cloned().unwrap_or_default(),
        }]
    );
    let text = "<|DSML|tool_calls>nothing</|DSML|tool_calls>";
    assert_eq!(
        recover(&[text]),
        vec![RecoveredPart::Text(text.to_string())]
    );
}

#[test]
fn a_close_tag_inside_an_invoke_body_does_not_end_the_block() {
    let parts = recover(&[
        "<|DSML|tool_calls><|DSML|invoke name=\"echo\"><|DSML|parameter name=\"t\">x</|DSML|tool_calls>y</|DSML|parameter></|DSML|invoke></|DSML|tool_calls>",
    ]);
    assert_eq!(
        parts,
        vec![RecoveredPart::ToolCall {
            name: "echo".to_string(),
            arguments: json!({ "t": "x</|DSML|tool_calls>y" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        }]
    );
}

#[test]
fn a_nested_tool_block_fails() {
    let mut recoverer = DsmlRecoverer::default();
    assert!(
        recoverer
            .push("<|DSML|tool_calls><|DSML|tool_call>")
            .is_err()
    );
}

#[test]
fn the_text_filter_drops_dsml_blocks_held_across_chunks() {
    let mut filter = DeepSeekTextFilter::default();
    let mut visible = filter.push("Hi <|DSML|tool_use_er");
    visible.extend(filter.push("ror>oops</|DSML|tool_use_error> there"));
    visible.extend(filter.flush());
    assert_eq!(visible.concat(), "Hi  there");
}
