use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn references_decode_once_and_unknown_ones_stay() {
    assert_eq!(decode_html_entities("a &lt; b &amp;&amp; c"), "a < b && c");
    // A decoded ampersand does not start another reference.
    assert_eq!(decode_html_entities("&amp;lt;"), "&lt;");
    assert_eq!(
        decode_html_entities("&AMP; &Quot; &eacute; &#x41;&#66;"),
        "& \" é AB"
    );
    assert_eq!(
        decode_html_entities("&nosuch; &amp &#xD800; &#1114112;"),
        "&nosuch; &amp &#xD800; &#1114112;"
    );
}

#[test]
fn every_string_in_the_arguments_is_decoded() {
    let mut arguments =
        json!({ "cmd": "echo &quot;hi&quot;", "args": ["&gt;", { "x": "&#39;" }], "n": 1 })
            .as_object()
            .cloned()
            .unwrap_or_default();
    decode_arguments(&mut arguments);
    assert_eq!(
        Value::Object(arguments),
        json!({ "cmd": "echo \"hi\"", "args": [">", { "x": "'" }], "n": 1 })
    );
}

#[test]
fn a_flagged_models_finished_tool_call_arguments_are_decoded() {
    use crate::request::RequestOptions;
    use crate::request::build_request;
    use crate::stream::reduce_stream;
    use crate::test_support::model;
    use crate::test_support::user;
    use crate::test_support::with_compat;
    use codex_protocol::conversation::AssistantMessageEvent;
    use codex_protocol::conversation::Context;
    let grok = with_compat(
        model(
            "venice",
            "grok-5",
            "https://api.venice.ai/api/v1",
            "default",
        ),
        json!({ "toolCallArgumentsEncoding": "html-entities" }),
    );
    let context = Context {
        system_prompt: None,
        messages: vec![user("go")],
        tools: None,
    };
    let request =
        build_request(&grok, &context, &RequestOptions::default()).expect("the request builds");
    let events = reduce_stream(
        &grok,
        &request,
        [
            json!({ "id": "c", "choices": [{ "index": 0, "delta": { "tool_calls": [{ "index": 0, "id": "call_1", "type": "function", "function": { "name": "run", "arguments": "{\"cmd\":\"a &amp;&amp; b\"}" } }] } }] }),
            json!({ "id": "c", "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
        ],
    );
    let arguments: Vec<Value> = events
        .iter()
        .filter_map(|event| match event {
            AssistantMessageEvent::ToolCallEnd { tool_call, .. } => {
                Some(Value::Object(tool_call.arguments.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(arguments, vec![json!({ "cmd": "a && b" })]);
}
