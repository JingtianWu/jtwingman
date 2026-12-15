use pretty_assertions::assert_eq;

use super::*;

#[test]
fn frames_split_on_any_blank_line_and_join_data_lines() {
    let mut frames = Frames::default();
    let data = frames
        .push(
            b"event: x\ndata: {\"a\":\ndata: 1}\n\ndata: two\r\n\r\ndata: [DONE]\r\rdata: tail",
            false,
        )
        .expect("frames");
    assert_eq!(data, vec!["{\"a\":\n1}".to_string(), "two".to_string()]);
    // The last frame closes at the end of the stream.
    assert_eq!(
        frames.push(b"", true).expect("frames"),
        vec!["tail".to_string()]
    );
}

#[test]
fn a_character_split_across_chunks_is_kept_whole() {
    let mut frames = Frames::default();
    let text = "data: é\n\n".as_bytes();
    assert_eq!(
        frames.push(&text[..7], false).expect("frames"),
        Vec::<String>::new()
    );
    assert_eq!(
        frames.push(&text[7..], false).expect("frames"),
        vec!["é".to_string()]
    );
}

#[test]
fn an_oversized_event_is_an_error() {
    let mut frames = Frames::default();
    let big = vec![b'a'; MAX_SSE_EVENT_BYTES + 1];
    assert!(frames.push(&big, false).is_err());
}

#[test]
fn the_request_carries_the_bearer_and_asks_for_events() {
    let model = RadiusModel {
        provider: "radius".to_string(),
        id: "balanced".to_string(),
        base_url: "https://api.radius.test/v1/".to_string(),
    };
    let request = messages_http_request(&model, "tok", &HeaderMap::new(), &serde_json::json!({}))
        .expect("request");
    assert_eq!(
        (
            request.url.as_str(),
            request
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            request.headers.get("accept").and_then(|v| v.to_str().ok()),
        ),
        (
            "https://api.radius.test/v1/messages",
            Some("Bearer tok"),
            Some("text/event-stream")
        )
    );
}
