use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::model::tests::model;

#[test]
fn the_model_id_is_one_encoded_path_segment() {
    let profile = model(
        "arn:aws:bedrock:us-east-1:123:application-inference-profile/abc",
        "",
    );
    let request = converse_stream_request(&profile, &Map::new());
    assert_eq!(
        request.url,
        "https://bedrock-runtime.us-east-1.amazonaws.com/model/arn%3Aaws%3Abedrock%3Aus-east-1%3A123%3Aapplication-inference-profile%2Fabc/converse-stream"
    );
    assert_eq!(
        request
            .headers
            .get("accept")
            .and_then(|value| value.to_str().ok()),
        Some("application/vnd.amazon.eventstream")
    );
}

#[test]
fn standard_runtime_endpoints_name_their_region() {
    assert_eq!(
        endpoint_region("https://bedrock-runtime.eu-west-1.amazonaws.com"),
        Some("eu-west-1".to_string())
    );
    assert_eq!(
        endpoint_region("https://bedrock-runtime-fips.us-gov-west-1.amazonaws.com"),
        Some("us-gov-west-1".to_string())
    );
    assert_eq!(endpoint_region("https://proxy.example.com"), None);
    assert_eq!(
        runtime_endpoint("ap-south-1"),
        "https://bedrock-runtime.ap-south-1.amazonaws.com"
    );
}

fn event(name: &str, payload: &[u8]) -> Vec<u8> {
    use aws_smithy_eventstream::frame::write_message_to;
    use aws_smithy_types::event_stream::Header;
    use aws_smithy_types::event_stream::HeaderValue;
    use aws_smithy_types::event_stream::Message;

    let message = Message::new(payload.to_vec())
        .add_header(Header::new(
            ":message-type",
            HeaderValue::String("event".into()),
        ))
        .add_header(Header::new(
            ":event-type",
            HeaderValue::String(name.to_string().into()),
        ));
    let mut bytes = Vec::new();
    write_message_to(&message, &mut bytes).expect("frame");
    bytes
}

#[tokio::test]
async fn valid_events_before_a_decode_error_survive_any_chunk_boundary() {
    let text = event(
        "contentBlockDelta",
        br#"{"contentBlockIndex":0,"delta":{"text":"Hello"}}"#,
    );
    let mut corrupt = event("metadata", br#"{}"#);
    *corrupt.last_mut().expect("checksum") ^= 1;
    for broken in [event("metadata", b"not json"), corrupt] {
        for chunks in [
            vec![[text.clone(), broken.clone()].concat()],
            vec![text.clone(), broken.clone()],
        ] {
            let bytes =
                futures::stream::iter(chunks.into_iter().map(|chunk| Ok(chunk.into()))).boxed();
            let (tx, mut rx) = mpsc::channel(20);
            read_frames(
                bytes,
                StreamReducer::new(&model("amazon.nova-pro-v1:0", "")),
                Duration::from_secs(1),
                tx,
            )
            .await;
            let mut deltas = String::new();
            let mut failed = None;
            while let Some(event) = rx.recv().await {
                match event {
                    AssistantMessageEvent::TextDelta { delta, .. } => deltas.push_str(&delta),
                    AssistantMessageEvent::Error { error, .. } => failed = Some(error),
                    AssistantMessageEvent::Done { .. } => panic!("malformed stream succeeded"),
                    _ => {}
                }
            }
            assert_eq!(deltas, "Hello");
            assert_eq!(
                json!(failed.expect("error").content),
                json!([{ "type": "text", "text": "Hello" }])
            );
        }
    }
}

#[tokio::test]
async fn a_truncated_frame_after_message_stop_cannot_complete_tool_calls() {
    let prefix = [
        event(
            "contentBlockStart",
            br#"{"contentBlockIndex":0,"start":{"toolUse":{"toolUseId":"t","name":"read"}}}"#,
        ),
        event(
            "contentBlockDelta",
            br#"{"contentBlockIndex":0,"delta":{"toolUse":{"input":"{}"}}}"#,
        ),
        event("contentBlockStop", br#"{"contentBlockIndex":0}"#),
        event("messageStop", br#"{"stopReason":"tool_use"}"#),
    ]
    .concat();
    let metadata = event(
        "metadata",
        br#"{"usage":{"inputTokens":10,"outputTokens":1}}"#,
    );
    // Both an incomplete prelude and a consumed prelude must remain unfinished at EOF.
    for length in [5, 12, metadata.len() - 1] {
        let bytes = futures::stream::iter(vec![
            Ok(prefix.clone().into()),
            Ok(metadata[..length].to_vec().into()),
        ])
        .boxed();
        let (tx, mut rx) = mpsc::channel(20);
        read_frames(
            bytes,
            StreamReducer::new(&model("anthropic.claude-sonnet-5", "")),
            Duration::from_secs(1),
            tx,
        )
        .await;
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        assert!(
            matches!(&events[..], [AssistantMessageEvent::Error { error, .. }] if error.content.is_empty()),
            "{events:?}"
        );
    }
}
