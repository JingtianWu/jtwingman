use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;

fn chunk(value: Value) -> String {
    format!("data: {value}\n\n")
}

/// Qwen's search runs in a request of its own: its search on, the search instructions, and no
/// tools, which Qwen does not take beside its search.
#[test]
fn the_search_request_turns_qwens_search_on_and_offers_no_tools() {
    let body = request_body("qwen3.8-plus", "weather in Paris");
    assert_eq!(body["enable_search"], json!(true));
    assert_eq!(body.get("tools"), None);
    assert_eq!(body["model"], json!("qwen3.8-plus"));
    assert_eq!(body["messages"][0]["role"], json!("system"));
    assert!(
        body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("You are a read-only search helper.")
    );
    assert_eq!(
        body["messages"][1],
        json!({ "role": "user", "content": "weather in Paris" })
    );
}

#[test]
fn the_answer_and_whether_qwen_searched_come_from_the_stream() {
    let body = [
        chunk(json!({ "choices": [{ "delta": { "reasoning_content": "thinking" } }] })),
        chunk(json!({ "choices": [{ "delta": { "content": "Sunny, " } }] })),
        chunk(json!({ "choices": [{ "delta": { "content": "22°C." } }] })),
        chunk(json!({ "choices": [], "usage": { "plugins": { "search": { "count": 1 } } } })),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();
    assert_eq!(
        parse_stream(&body),
        Ok(Found {
            answer: "Sunny, 22°C.".to_string(),
            search_status: "performed",
        })
    );
    let unreported = chunk(
        json!({ "choices": [{ "delta": { "content": "Maybe." }, "finish_reason": "stop" }] }),
    );
    assert_eq!(
        parse_stream(&unreported).map(|found| found.search_status),
        Ok("unknown")
    );
    let not_searched = [
        chunk(json!({ "choices": [{ "delta": { "content": "No." } }] })),
        chunk(json!({ "choices": [], "usage": { "plugins": { "search": { "count": 0 } } } })),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();
    assert_eq!(
        parse_stream(&not_searched).map(|found| found.search_status),
        Ok("not_performed")
    );
}

#[test]
fn a_reply_that_calls_a_tool_runs_too_long_or_says_nothing_fails() {
    let calls = chunk(
        json!({ "choices": [{ "delta": { "content": "Answer", "tool_calls": [{ "index": 0 }] }, "finish_reason": "stop" }] }),
    );
    assert!(parse_stream(&calls).is_err());
    let long = chunk(
        json!({ "choices": [{ "delta": { "content": "x".repeat(16_001) }, "finish_reason": "stop" }] }),
    );
    assert!(parse_stream(&long).is_err());
    assert!(parse_stream("data: [DONE]\n\n").is_err());
}

#[test]
fn queries_are_admitted_within_their_limits() {
    assert_eq!(
        query(r#"{"query":"  weather  "}"#),
        Ok("weather".to_string())
    );
    for arguments in [
        r#"{"query":"   "}"#,
        r#"{"query":"bell\u0007"}"#,
        r#"{"query":"weather","extra":true}"#,
        r#"{}"#,
    ] {
        let error = query(arguments).expect_err(arguments);
        assert_eq!(
            error.to_string(),
            codex_core::invalid_tool_arguments(INVALID_QUERY).to_string()
        );
    }
    assert!(query(&json!({ "query": "x".repeat(4_097) }).to_string()).is_err());
    assert!(query(&json!({ "query": "line\nbreak\ttab" }).to_string()).is_ok());
}

#[tokio::test]
async fn the_search_asks_qwen_with_the_key_and_returns_its_answer() {
    let server = MockServer::start().await;
    let reply = [
        chunk(json!({ "choices": [{ "delta": { "content": "It is sunny." } }] })),
        chunk(json!({ "choices": [], "usage": { "plugins": { "search": { "count": 2 } } } })),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();
    Mock::given(method("POST"))
        .and(path("/compatible-mode/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-qwen"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(reply),
        )
        .expect(1)
        .mount(&server)
        .await;

    let found = post_search(
        format!("{}/compatible-mode/v1/chat/completions", server.uri()),
        http::HeaderMap::new(),
        "sk-qwen",
        "qwen3.8-plus",
        "weather",
    )
    .await;

    assert_eq!(
        found,
        Ok(Found {
            answer: "It is sunny.".to_string(),
            search_status: "performed",
        })
    );
    let request = &server.received_requests().await.expect("requests")[0];
    let body: Value = serde_json::from_slice(&request.body).expect("json body");
    assert_eq!(body["enable_search"], json!(true));
    assert_eq!(body.get("tools"), None);
}

#[tokio::test]
async fn incomplete_or_failed_search_streams_do_not_return_partial_answers() {
    for ending in [
        String::new(),
        format!(
            "{}data: [DONE]\n\n",
            chunk(json!({ "error": { "message": "Search failed", "type": "server_error" } }))
        ),
        format!(
            "{}data: [DONE]\n\n",
            chunk(json!({ "choices": [{ "delta": {}, "finish_reason": "length" }] }))
        ),
        format!(
            "{}data: [DONE]\n\n",
            chunk(json!({ "choices": [{ "delta": {}, "finish_reason": "content_filter" }] }))
        ),
    ] {
        let server = MockServer::start().await;
        let reply = format!(
            "{}{ending}",
            chunk(json!({ "choices": [{ "delta": { "content": "Partial answer" } }] }))
        );
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(reply),
            )
            .expect(1)
            .mount(&server)
            .await;

        let result = post_search(
            server.uri(),
            http::HeaderMap::new(),
            "dummy",
            "qwen3.8-plus",
            "weather",
        )
        .await;
        assert!(
            result.is_err(),
            "accepted failed ending {ending:?}: {result:?}"
        );
    }
}
