#![allow(clippy::unwrap_used)]
//! An Amazon Bedrock Converse turn through JT's production client against a local server
//! standing in for the runtime endpoint: the reply is an AWS event stream, the request is signed
//! with AWS access keys for the `bedrock` service.

use std::collections::BTreeMap;

use aws_smithy_eventstream::frame::write_message_to;
use aws_smithy_types::event_stream::Header;
use aws_smithy_types::event_stream::HeaderValue;
use aws_smithy_types::event_stream::Message as FrameMessage;
use codex_core::TurnInputRequest;
use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;

fn event(name: &str, payload: Value) -> Vec<u8> {
    let message = FrameMessage::new(payload.to_string().into_bytes())
        .add_header(Header::new(
            ":message-type",
            HeaderValue::String("event".into()),
        ))
        .add_header(Header::new(
            ":event-type",
            HeaderValue::String(name.to_string().into()),
        ));
    let mut bytes = Vec::new();
    write_message_to(&message, &mut bytes).unwrap();
    bytes
}

fn reply() -> ResponseTemplate {
    let body = [
        event("messageStart", json!({ "role": "assistant" })),
        event(
            "contentBlockDelta",
            json!({ "contentBlockIndex": 0, "delta": { "text": "Hel" } }),
        ),
        event(
            "contentBlockDelta",
            json!({ "contentBlockIndex": 0, "delta": { "text": "lo" } }),
        ),
        event("contentBlockStop", json!({ "contentBlockIndex": 0 })),
        event("messageStop", json!({ "stopReason": "end_turn" })),
        event(
            "metadata",
            json!({ "usage": { "inputTokens": 10, "outputTokens": 2, "totalTokens": 12 } }),
        ),
    ]
    .concat();
    ResponseTemplate::new(200)
        .insert_header("content-type", "application/vnd.amazon.eventstream")
        .set_body_bytes(body)
}

/// The catalog the provider would list: Sonnet 4.6 through its US profile.
fn catalog(model: &str) -> ModelsResponse {
    let mut base = codex_models_manager::bundled_anthropic_models_response()
        .unwrap()
        .models
        .into_iter()
        .next()
        .unwrap();
    base.slug = model.to_string();
    base.display_name = "Production".to_string();
    base.max_output_tokens = Some(64_000);
    base.wire_api = None;
    base.base_url = None;
    base.supported_reasoning_levels = vec![codex_protocol::openai_models::ReasoningEffortPreset {
        effort: codex_protocol::openai_models::ReasoningEffort::Medium,
        description: "medium".to_string(),
    }];
    base.default_reasoning_level = Some(codex_protocol::openai_models::ReasoningEffort::Medium);
    let mut base = serde_json::to_value(base).unwrap();
    base["canonical_model_id"] = json!("claude-sonnet-4-6");
    ModelsResponse {
        models: vec![serde_json::from_value(base).unwrap()],
    }
}

async fn run_turn(model: &str, response: ResponseTemplate) -> (EventMsg, Vec<wiremock::Request>) {
    let model = model.to_string();
    let runtime = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(response)
        .expect(1)
        .mount(&runtime)
        .await;
    let base_url = runtime.uri();
    let codex = test_codex()
        .with_config(move |config| {
            let mut provider = built_in_model_providers(None)
                .remove("amazon-bedrock")
                .unwrap();
            provider.base_url = Some(base_url);
            provider.request_max_retries = Some(0);
            provider.stream_max_retries = Some(0);
            config.model_provider_id = "amazon-bedrock".to_string();
            config.model_provider = provider;
            config.model = Some(model.clone());
            config.model_catalog = Some(catalog(&model));
            ProfileStore::new(&config.codex_home)
                .upsert(
                    "amazon-bedrock:access-keys",
                    ProfileCredential::ApiKey {
                        provider: "amazon-bedrock".to_string(),
                        key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string(),
                        email: None,
                        display_name: None,
                        metadata: BTreeMap::from([
                            ("authMethod".to_string(), "access-keys".to_string()),
                            ("accessKeyId".to_string(), "AKIDEXAMPLE".to_string()),
                            ("region".to_string(), "eu-west-1".to_string()),
                        ]),
                    },
                )
                .unwrap();
        })
        .build(&runtime)
        .await
        .unwrap();
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "hello".to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();
    let event = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    (event, runtime.received_requests().await.unwrap_or_default())
}

async fn assert_converse_turn(model: &str, signing_region: &str) {
    let (event, requests) = run_turn(model, reply()).await;
    let EventMsg::TurnComplete(completed) = event else {
        panic!("{event:?}")
    };
    assert_eq!(completed.last_agent_message.as_deref(), Some("Hello"));

    let turn = &requests[0];
    let model_path = if model.starts_with("arn:") {
        "/model/arn%3Aaws%3Abedrock%3Aus-east-1%3A123456789012%3Aapplication-inference-profile%2Fa1b2c3/converse-stream".to_string()
    } else {
        format!("/model/{model}/converse-stream")
    };
    assert_eq!(turn.url.path(), model_path);
    let authorization = turn
        .headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/")
            && authorization.contains(&format!("/{signing_region}/bedrock/aws4_request")),
        "{authorization}"
    );
    let body: Value = serde_json::from_slice(&turn.body).unwrap();
    assert_eq!(
        body["additionalModelRequestFields"],
        json!({ "thinking": { "type": "adaptive", "display": "summarized" }, "output_config": { "effort": "medium" } })
    );
    assert_eq!(body["messages"].as_array().map(Vec::len), Some(1));
    assert!(body["system"][0]["text"].is_string());
    assert!(
        body["toolConfig"]["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    );
}

async fn assert_overflow(in_stream: bool) {
    let response = if in_stream {
        let frame = FrameMessage::new(
            json!({"message": "too many input tokens"})
                .to_string()
                .into_bytes(),
        )
        .add_header(Header::new(
            ":message-type",
            HeaderValue::String("exception".into()),
        ))
        .add_header(Header::new(
            ":exception-type",
            HeaderValue::String("modelStreamErrorException".into()),
        ));
        let mut bytes = Vec::new();
        write_message_to(&frame, &mut bytes).unwrap();
        ResponseTemplate::new(200)
            .insert_header("content-type", "application/vnd.amazon.eventstream")
            .set_body_bytes(bytes)
    } else {
        ResponseTemplate::new(424)
            .insert_header("x-amzn-errortype", "ModelStreamErrorException")
            .set_body_json(json!({"message": "too many input tokens"}))
    };
    let (event, _) = run_turn("us.anthropic.claude-sonnet-4-6", response).await;
    let EventMsg::Error(error) = event else {
        panic!("{event:?}")
    };
    assert_eq!(
        error.codex_error_info,
        Some(codex_protocol::protocol::CodexErrorInfo::ContextWindowExceeded)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_converse_turn_is_signed_for_bedrock_and_streams_its_reply() {
    assert_converse_turn("us.anthropic.claude-sonnet-4-6", "eu-west-1").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_arn_turn_signs_for_the_arns_region() {
    assert_converse_turn(
        "arn:aws:bedrock:us-east-1:123456789012:application-inference-profile/a1b2c3",
        "us-east-1",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_opaque_profile_uses_its_underlying_claude_model() {
    assert_converse_turn("a1b2c3d4e5f6", "eu-west-1").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_http_overflow_reaches_jts_context_window_error() {
    assert_overflow(/*in_stream*/ false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_overflow_reaches_jts_context_window_error() {
    assert_overflow(/*in_stream*/ true).await;
}
