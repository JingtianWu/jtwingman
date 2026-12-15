//! Registry providers through JT's production client, against local HTTP servers.

use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::responses;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registry_provider_turns_use_their_request_contracts() {
    for (provider_id, model, selected_effort, expected_effort) in [
        ("kimi", "k3", None, Some("high")),
        ("kimi", "kimi-for-coding", None, None),
        ("xai", "grok-4.7", None, Some("high")),
        ("xai", "grok-build-0.1", None, None),
        (
            "xai",
            "grok-4.3",
            Some(ReasoningEffort::Minimal),
            Some("low"),
        ),
        ("meta", "muse-spark-1.3", None, Some("high")),
        (
            "meta",
            "muse-spark-1.3",
            Some(ReasoningEffort::None),
            Some("minimal"),
        ),
    ] {
        let server = MockServer::start().await;
        let kimi = provider_id == "kimi";
        let body = if kimi {
            [
                json!({"type":"message_start", "message":{"id":"msg_1", "model":model,"usage":{"input_tokens":10,"output_tokens":0}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Consider the greeting."}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"Hello"}}),
                json!({"type":"content_block_stop","index":1}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}),
                json!({"type":"message_stop"}),
            ].into_iter().map(|frame| format!("event: {}\ndata: {frame}\n\n", frame["type"].as_str().unwrap())).collect::<String>()
        } else {
            responses::sse(vec![
                responses::ev_assistant_message("msg_1", "Hello"),
                responses::ev_completed("resp_1"),
            ])
        };
        Mock::given(method("POST"))
            .and(path(if kimi { "/v1/messages" } else { "/responses" }))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .expect(2)
            .mount(&server)
            .await;
        let base_url = server.uri();
        let codex = test_codex()
            .with_config(move |config| {
                let mut provider = built_in_model_providers(None).remove(provider_id).unwrap();
                provider.base_url = Some(base_url);
                provider.request_max_retries = Some(0);
                provider.stream_max_retries = Some(0);
                config.model_provider_id = provider_id.to_string();
                config.model_provider = provider;
                config.model = Some(model.to_string());
                config.model_reasoning_effort = selected_effort;
                config.model_catalog = None;
                ProfileStore::new(&config.codex_home)
                    .upsert(
                        &format!("{provider_id}:default"),
                        ProfileCredential::ApiKey {
                            provider: provider_id.to_string(),
                            key: "local-test-key".to_string(),
                            email: None,
                            display_name: None,
                            metadata: Default::default(),
                        },
                    )
                    .unwrap();
            })
            .build(&server)
            .await
            .unwrap();
        for message in ["hello", "continue"] {
            codex
                .codex
                .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
                    text: message.to_string(),
                    text_elements: Vec::new(),
                }]))
                .await
                .unwrap();
            let event = wait_for_event(&codex.codex, |event| {
                matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
            })
            .await;
            let EventMsg::TurnComplete(completed) = event else {
                panic!("{provider_id}/{model}: {event:?}")
            };
            assert_eq!(completed.error, None);
            assert_eq!(completed.last_agent_message.as_deref(), Some("Hello"));
        }
        let requests = server.received_requests().await.unwrap();
        let bodies: Vec<Value> = requests
            .iter()
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect();
        for body in &bodies {
            assert_eq!(body["model"], json!(model));
            if kimi {
                assert_eq!(
                    body["thinking"],
                    if expected_effort.is_some() {
                        json!({"type":"adaptive","display":"summarized"})
                    } else {
                        json!({"type":"disabled"})
                    }
                );
                assert_eq!(
                    body.get("output_config"),
                    expected_effort
                        .map(|effort| json!({"effort": effort}))
                        .as_ref()
                );
                assert_eq!(
                    requests[0].headers.get("user-agent").unwrap(),
                    "JTWingman/0.1.0"
                );
            } else {
                assert_eq!(
                    body.get("reasoning"),
                    expected_effort
                        .map(|effort| json!({"effort": effort}))
                        .as_ref()
                );
            }
        }
        if model == "k3" {
            assert!(bodies[1]["messages"].as_array().unwrap().iter().any(|message| message["content"].as_array().is_some_and(|blocks| blocks.iter().any(|block| block == &json!({"type":"thinking","thinking":"Consider the greeting.","signature":""})))));
        }
    }
}
