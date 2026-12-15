//! Voice replaces its session before the provider ends it. OpenAI says when a session ends
//! (`expires_at`); JT replaces it five minutes before, only at a quiet moment.

use super::realtime_capabilities::close;
use super::realtime_report_ids::until;
use anyhow::Result;
use codex_features::Feature;
use codex_protocol::protocol::ConversationStartParams;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use codex_protocol::protocol::RealtimeVoiceTurnAction;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use futures::SinkExt;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;
use tokio_tungstenite::tungstenite::Message;

/// A Realtime stand-in that serves connections at once, as a replacement connects while the
/// current transport still runs. The first `ends_soon` connections' sessions end within JT's
/// margin, later ones in an hour; item creates are acknowledged as OpenAI does, and a buffer
/// clear is cleared. From connection `full_from` on, a session reports a reply that used most
/// of the context, which makes voice compaction summarize.
struct ExpiringServer {
    url: String,
    /// Each connection's requests, in the order the connections came.
    connections: Arc<Mutex<Vec<Vec<Value>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ExpiringServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ExpiringServer {
    async fn start(ends_soon: usize, full_from: Option<usize>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local server");
        let url = format!("ws://{}", listener.local_addr().expect("local address"));
        let connections = Arc::new(Mutex::new(Vec::<Vec<Value>>::new()));
        let log = Arc::clone(&connections);
        let task = tokio::spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.expect("accept connection");
                let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else {
                    continue;
                };
                let index = {
                    let mut log = log.lock().expect("connection log");
                    log.push(Vec::new());
                    log.len() - 1
                };
                let log = Arc::clone(&log);
                tasks.spawn(async move {
                    while let Some(Ok(message)) = socket.next().await {
                        let Message::Text(text) = message else {
                            continue;
                        };
                        let body: Value = serde_json::from_str(&text).expect("JSON request");
                        log.lock().expect("connection log")[index].push(body.clone());
                        let replies = match body["type"].as_str() {
                            Some("session.update") => {
                                let ends_in = if index < ends_soon { 60 } else { 3_600 };
                                let expires_at = (SystemTime::now() + Duration::from_secs(ends_in))
                                    .duration_since(UNIX_EPOCH)
                                    .expect("time after the epoch")
                                    .as_secs();
                                let mut replies = vec![json!({"type": "session.updated", "session": {"id": format!("rt_{index}"), "expires_at": expires_at}})];
                                if full_from.is_some_and(|full_from| index >= full_from) {
                                    replies.push(json!({"type": "response.created", "response": {"id": format!("full_{index}")}}));
                                    replies.push(json!({"type": "response.done", "response": {"id": format!("full_{index}"), "status": "completed", "usage": {"total_tokens": 190_000}}}));
                                }
                                replies
                            }
                            Some("conversation.item.create") => vec![
                                json!({"type": "conversation.item.added", "item": body["item"], "previous_item_id": body["previous_item_id"]}),
                                json!({"type": "conversation.item.done", "item": body["item"], "previous_item_id": body["previous_item_id"]}),
                            ],
                            Some("input_audio_buffer.clear") => {
                                vec![json!({"type": "input_audio_buffer.cleared"})]
                            }
                            _ => Vec::new(),
                        };
                        for reply in replies {
                            if socket
                                .send(Message::Text(reply.to_string().into()))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                });
            }
        });
        Self {
            url,
            connections,
            task,
        }
    }

    fn connections(&self) -> Vec<Vec<Value>> {
        self.connections.lock().expect("connection log").clone()
    }
}

async fn start_push_to_talk(
    server: &ExpiringServer,
    api: &wiremock::MockServer,
) -> Result<core_test_support::test_codex::TestCodex> {
    let mut builder = test_codex().with_config({
        let url = server.url.clone();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(api).await?;
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: None,
            voice: None,
            input_mode: RealtimeInputMode::PushToTalk,
            realtime_session_id: None,
            output_modality: RealtimeOutputModality::Text,
            include_startup_context: false,
            prompt: Some(Some("You are JT.".to_string())),
        }))
        .await?;
    Ok(test)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_is_replaced_before_the_provider_ends_it_only_when_quiet() -> Result<()> {
    skip_if_no_network!(Ok(()));
    // The first two sessions end within JT's margin, so their replacements are due at once.
    let server = ExpiringServer::start(/*ends_soon*/ 2, /*full_from*/ None).await;
    let api = start_mock_server().await;
    let test = start_push_to_talk(&server, &api).await?;
    let mut voice_errors = Vec::new();
    until(&test.codex, &mut voice_errors, "voice to start", |event| {
        matches!(event, Some(EventMsg::RealtimeConversationStarted(_))).then_some(())
    })
    .await;

    // The user holds the key: voice is not quiet, so the due replacement waits.
    test.codex
        .submit(Op::RealtimeConversationVoiceTurn(
            RealtimeVoiceTurnAction::Begin,
        ))
        .await?;
    let since = Instant::now();
    until(&test.codex, &mut voice_errors, "a held turn", |_| {
        (since.elapsed() > Duration::from_secs(5)).then_some(())
    })
    .await;
    assert_eq!(
        server.connections().len(),
        1,
        "replaced while the user held the key"
    );

    // Released with nothing said, voice is quiet: it is replaced, and the replacement, which
    // ends soon too, gets its own timer and is replaced in turn; the third does not.
    test.codex
        .submit(Op::RealtimeConversationVoiceTurn(
            RealtimeVoiceTurnAction::End,
        ))
        .await?;
    until(&test.codex, &mut voice_errors, "two replacements", |_| {
        (server.connections().len() >= 3).then_some(())
    })
    .await;
    let since = Instant::now();
    until(&test.codex, &mut voice_errors, "a quiet while", |_| {
        (since.elapsed() > Duration::from_secs(4)).then_some(())
    })
    .await;
    assert_eq!(server.connections().len(), 3);
    // No replacement asks for a reply.
    for connection in server.connections().into_iter().skip(1) {
        assert!(
            !connection
                .iter()
                .any(|request| request["type"] == "response.create"),
            "a replacement asked for a reply: {connection:?}"
        );
    }
    assert_eq!(voice_errors, Vec::<String>::new());
    close(&test.codex).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_whose_session_ends_later_is_not_replaced() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = ExpiringServer::start(/*ends_soon*/ 0, /*full_from*/ None).await;
    let api = start_mock_server().await;
    let test = start_push_to_talk(&server, &api).await?;
    let mut voice_errors = Vec::new();
    let since = Instant::now();
    until(&test.codex, &mut voice_errors, "a quiet while", |_| {
        (since.elapsed() > Duration::from_secs(5)).then_some(())
    })
    .await;
    assert_eq!(server.connections().len(), 1);
    assert_eq!(voice_errors, Vec::<String>::new());
    close(&test.codex).await?;
    Ok(())
}

/// After a replacement, voice compaction edits the new transport: the summary of a full
/// context is created there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_edits_the_replacement() -> Result<()> {
    use core_test_support::responses;
    skip_if_no_network!(Ok(()));
    let server = ExpiringServer::start(/*ends_soon*/ 1, /*full_from*/ Some(1)).await;
    let api = start_mock_server().await;
    responses::mount_sse_once(
        &api,
        responses::sse(vec![
            responses::ev_assistant_message("summary", "The old fact is violet and copper."),
            responses::ev_completed("summary_response"),
        ]),
    )
    .await;
    let test = start_push_to_talk(&server, &api).await?;
    let mut voice_errors = Vec::new();
    until(&test.codex, &mut voice_errors, "voice to start", |event| {
        matches!(event, Some(EventMsg::RealtimeConversationStarted(_))).then_some(())
    })
    .await;
    for text in [
        "Remember violet.",
        "Remember copper.",
        "Keep this recent.",
        "Keep this too.",
    ] {
        test.codex
            .submit(Op::RealtimeConversationText(
                codex_protocol::protocol::ConversationTextParams {
                    text: text.to_string(),
                    role: codex_protocol::protocol::ConversationTextRole::User,
                    request_response: false,
                    client_id: None,
                    expected_connection_id: None,
                    attachments: Vec::new(),
                },
            ))
            .await?;
    }
    until(
        &test.codex,
        &mut voice_errors,
        "the summary on the replacement",
        |_| {
            server
                .connections()
                .get(1)
                .is_some_and(|requests| {
                    requests.iter().any(|request| {
                        request["type"] == "conversation.item.create"
                            && request["item"]
                                .to_string()
                                .contains("The old fact is violet and copper.")
                    })
                })
                .then_some(())
        },
    )
    .await;
    assert_eq!(voice_errors, Vec::<String>::new());
    close(&test.codex).await?;
    Ok(())
}
