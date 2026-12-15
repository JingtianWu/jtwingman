use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn voice_event_schema_fields_match_camel_case_wire_events() {
    let schema = serde_json::to_value(schemars::schema_for!(ThreadVoiceEventNotification)).unwrap();
    for event in [
        json!({"type": "ready", "provider": "adapter", "model": "model",
            "capabilities": null,
            "inputAudio": {"encoding": "pcm16", "sampleRateHz": 24000, "channels": 1},
            "outputAudio": null}),
        json!({"type": "speechStarted", "itemId": "item"}),
        json!({"type": "speechStopped", "itemId": null}),
        json!({"type": "turnEnded", "replyRequested": true, "discarded": false}),
        json!({"type": "replyCancelled", "replyId": "reply"}),
        json!({"type": "replyDone", "replyId": null, "awaitsToolResult": true}),
        json!({"type": "itemAdded", "itemId": "item", "kind": "assistant_message"}),
        json!({"type": "toolCall", "itemId": "item", "callId": "call", "name": "tool"}),
    ] {
        let mut wire = event;
        wire["threadId"] = json!("thread");
        wire["voiceSessionId"] = json!("session");
        let notification: ThreadVoiceEventNotification =
            serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(notification).unwrap(), wire);

        let variant = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|variant| variant["properties"]["type"]["enum"][0] == wire["type"])
            .unwrap();
        let schema_fields = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .chain(variant["properties"].as_object().unwrap().keys())
            .collect::<std::collections::BTreeSet<_>>();
        let wire_fields = wire
            .as_object()
            .unwrap()
            .keys()
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(schema_fields, wire_fields, "event {}", wire["type"]);
    }
}

#[test]
fn append_text_preserves_append_only_default_and_explicit_response_request() {
    let omitted = json!({"threadId":"thread", "text":"hello"});
    let params: ThreadVoiceAppendTextParams = serde_json::from_value(omitted.clone()).unwrap();
    assert!(!params.request_response);
    let mut expected = omitted;
    expected["role"] = json!("user");
    expected["clientUserMessageId"] = json!(null);
    expected["attachments"] = json!(null);
    assert_eq!(serde_json::to_value(params).unwrap(), expected);
    expected["requestResponse"] = json!(true);
    let params: ThreadVoiceAppendTextParams = serde_json::from_value(expected.clone()).unwrap();
    assert!(params.request_response);
    assert_eq!(serde_json::to_value(params).unwrap(), expected);
}
