//! Background work's news that arrives while slow thinking answers a request voice handed it
//! waits: slow thinking's answer is spoken first, then one report tells the news, asking voice
//! to stay silent about what it already said.

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use super::realtime_conversation::wait_for_matching_websocket_request;
use anyhow::Result;
use codex_features::Feature;
use core_test_support::responses::WebSocketRequest;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::on_request;
use core_test_support::responses::sse;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::streaming_sse::StreamingSseChunk;
use core_test_support::streaming_sse::start_streaming_sse_server;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::sync::oneshot;

/// The index of JT's first message after its reply request, whose batch the server answers with
/// the reply (as in `realtime_steps`).
const REPLY_REQUEST: usize = 2;

const ANSWER: &str = "I stopped the chess task.";

/// A reply request: the report and the user's reply carry no input of their own; the words
/// voice speaks word for word carry an empty one.
fn reply_request(request: &WebSocketRequest) -> Option<Value> {
    let body = request.body_json();
    (body["type"] == "response.create").then(|| body["response"].clone())
}

fn is_report(response: &Value) -> bool {
    response["tool_choice"] == "none" && response.get("input").is_none()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn news_during_a_hand_over_is_reported_once_after_the_answer() -> Result<()> {
    skip_if_no_network!(Ok(()));
    // Slow thinking answers only once the test lets it.
    let (answer_now, answer_gate) = oneshot::channel();
    let (api, _completions) = start_streaming_sse_server(vec![vec![
        StreamingSseChunk {
            gate: None,
            body: sse(vec![ev_response_created("reasoning")]),
        },
        StreamingSseChunk {
            gate: Some(answer_gate),
            body: sse(vec![
                ev_assistant_message("answer", ANSWER),
                ev_completed("reasoning"),
            ]),
        },
    ]])
    .await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_news_hold"}}),
        json!({"type":"input_audio_buffer.committed", "item_id":"user_1", "previous_item_id":null}),
        json!({"type":"conversation.item.input_audio_transcription.completed", "item_id":"user_1", "content_index":0, "transcript":"Stop."}),
    ]);
    // Voice hands the user's words to slow thinking.
    connection[REPLY_REQUEST] = vec![
        json!({"type":"response.created", "response":{"id":"r_deeper"}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call", "status":"completed", "id":"item_deeper", "call_id":"deeper", "name":"think_deeper", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":"r_deeper"}}),
    ];
    // Voice speaks slow thinking's answer, and that reply ends. Realtime echoes the request's
    // metadata, which marks the reply as reasoning's answer: one without it would be a reply the
    // server made itself, to the input owed.
    connection[REPLY_REQUEST + 1] = on_request(
        json!({"type":"response.create", "response":{"input":[]}}),
        vec![
            json!({"type":"response.created", "response":{"id":"r_answer",
                "metadata":{"request_id":"jt-0-answer:answer"}}}),
            json!({"type":"response.done", "response":{"id":"r_answer", "status":"completed", "output":[]}}),
        ],
    );
    let ws = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_model("gpt-5.6-terra").with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
            // Voice thinks in JT's modes, whose report step carries the instruction.
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_streaming_server(&api).await?;
    start(&test.codex).await?;
    api.wait_for_request_count(1).await;

    // Background work finishes while slow thinking still works.
    codex_core::executor_manager(test.codex_home_path(), Some(adapters.path()))
        .delegate(codex_executor::DelegateRequest {
            executor: "codex".to_string(),
            conversation_id: Some(test.session_configured.thread_id.to_string()),
            call_id: Some("call_news_hold_1".to_string()),
            call_arguments: Some("{}".to_string()),
            cwd: test.cwd_path().to_path_buf(),
            instruction: "Fix the build".to_string(),
            attachments: Vec::new(),
            strategy: codex_executor::Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: codex_executor::Authority::FullAccess,
            env: std::env::vars().collect(),
            agent: None,
        })
        .await?;
    let news = wait_for_matching_websocket_request(&ws, "the news in voice's context", |request| {
        request.body_json()["item"]["type"] == "function_call_output"
            && request.body_json()["item"]["output"]
                .as_str()
                .is_some_and(|text| text.contains("Background work's news"))
    })
    .await;
    let news_call_id = news.body_json()["item"]["call_id"]
        .as_str()
        .expect("the news's call id on the wire")
        .to_string();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let replies = ws
        .single_connection()
        .iter()
        .filter_map(reply_request)
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 1, "only the reply to the user: {replies:?}");

    answer_now.send(()).expect("slow thinking answers");
    let report = wait_for_matching_websocket_request(&ws, "the news's report", |request| {
        reply_request(request).is_some_and(|response| is_report(&response))
    })
    .await;
    let requests = ws.single_connection();
    let order = requests
        .iter()
        .filter_map(reply_request)
        .map(|response| {
            if is_report(&response) {
                "report"
            } else if response.get("input").is_some() {
                "answer"
            } else {
                "reply"
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(order, vec!["reply", "answer", "report"]);
    let answer = requests
        .iter()
        .filter_map(reply_request)
        .find(|response| response.get("input").is_some())
        .expect("the spoken answer");
    assert!(
        answer["instructions"]
            .as_str()
            .is_some_and(|text| text.contains(ANSWER)),
        "{answer}"
    );
    // The instruction names the news by the call id voice's context holds.
    let instructions = report.body_json()["response"]["instructions"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        instructions.contains(&format!(
            "New results arrived from background tool calls (call_ids: {news_call_id})."
        )),
        "{instructions}"
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}
