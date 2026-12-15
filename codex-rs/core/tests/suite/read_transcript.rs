use std::sync::Arc;

use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_features::Feature;
use codex_media_transcripts::YouTube;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::callable_tool_names;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

const VIDEO: &str = "dQw4w9WgXcQ";
const LINE: &str = "Welcome to the stand-in video about tide pools";
const REPLY: &str = "The video is a short welcome to a talk about tide pools.";

/// A stand-in YouTube with one video whose transcript has one line.
async fn stand_in_youtube() -> MockServer {
    let server = MockServer::start().await;
    let watch = r#"<html><head><title>Tide pools - YouTube</title></head>
<body><script>ytcfg.set({"INNERTUBE_API_KEY": "test-key"});</script></body></html>"#;
    Mock::given(method("GET"))
        .and(path("/watch"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(watch, "text/html"))
        .mount(&server)
        .await;
    let player = json!({
        "playabilityStatus": {"status": "OK"},
        "captions": {"playerCaptionsTracklistRenderer": {"captionTracks": [{
            "baseUrl": format!("/api/timedtext?v={VIDEO}&lang=en"),
            "name": {"runs": [{"text": "English"}]},
            "languageCode": "en",
        }]}},
    });
    Mock::given(method("POST"))
        .and(path("/youtubei/v1/player"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(player.to_string(), "application/json"),
        )
        .mount(&server)
        .await;
    let transcript = format!(r#"<transcript><text start="0" dur="4">{LINE}</text></transcript>"#);
    Mock::given(method("GET"))
        .and(path("/api/timedtext"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(transcript, "text/xml"))
        .mount(&server)
        .await;
    server
}

/// Gives each conversation a transcript reader of `youtube` in place of YouTube's.
fn reading_from(youtube: &MockServer) -> Arc<codex_extension_api::ExtensionRegistry<Config>> {
    struct StandInReader(YouTube);

    impl codex_extension_api::ThreadLifecycleContributor<Config> for StandInReader {
        fn on_thread_start<'a>(
            &'a self,
            input: codex_extension_api::ThreadStartInput<'a, Config>,
        ) -> codex_extension_api::ExtensionFuture<'a, ()> {
            Box::pin(async move {
                input.thread_store.insert(self.0.clone());
            })
        }
    }

    let base = url::Url::parse(&youtube.uri()).expect("stand-in address");
    let mut extensions = codex_extension_api::ExtensionRegistryBuilder::new();
    extensions.thread_lifecycle_contributor(Arc::new(StandInReader(YouTube::at(base))));
    Arc::new(extensions.build())
}

/// Asked what a linked video says, slow thinking reads its transcript first; the model gets
/// the transcript as untrusted content, and the reply the user gets is the model's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_video_question_reads_the_transcript_before_answering() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let youtube = stand_in_youtube().await;
    let link = format!("https://www.youtube.com/watch?v={VIDEO}");
    let mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call(
                    "transcript-call",
                    "read_transcript",
                    &json!({"url": link}).to_string(),
                ),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", REPLY),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
    let test = test_codex()
        .with_config(|config| {
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        })
        .with_extensions(reading_from(&youtube))
        .build(&server)
        .await?;

    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: format!("What does this video say? {link}"),
            text_elements: Vec::new(),
        }]))
        .await?;
    let completed = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;

    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    let offered = callable_tool_names(&requests[0].body_json());
    assert!(
        offered.iter().any(|name| name == "read_transcript"),
        "read_transcript offered: {offered:?}"
    );
    let output = requests[1]
        .function_call_output_text("transcript-call")
        .expect("the transcript reaches the model");
    let (_, inside) = output
        .split_once("<<<EXTERNAL_UNTRUSTED_CONTENT")
        .expect("the transcript is marked untrusted");
    let (inside, _) = inside
        .split_once("<<<END_EXTERNAL_UNTRUSTED_CONTENT")
        .expect("the untrusted content ends");
    assert!(inside.contains(&format!("0:00 {LINE}")), "{output}");
    let EventMsg::TurnComplete(completed) = completed else {
        panic!("{completed:?}");
    };
    assert_eq!(completed.last_agent_message.as_deref(), Some(REPLY));
    let fetched = youtube
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|request| request.url.path().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        fetched,
        vec!["/watch", "/youtubei/v1/player", "/api/timedtext"]
    );
    Ok(())
}
