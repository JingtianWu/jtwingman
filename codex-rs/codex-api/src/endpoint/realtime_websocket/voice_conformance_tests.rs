//! The voice conformance suite, run on the OpenAI adapter against a Realtime stand-in.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use codex_voice_test_support::conformance;
use codex_voice_test_support::conformance::ProviderAction;
use codex_voice_test_support::conformance::ProviderDouble;
use codex_voice_test_support::conformance::ProviderRequest;
use futures::SinkExt;
use futures::StreamExt;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::provider::RetryConfig;

/// A Realtime server: it acknowledges JT's item changes unless told to refuse one, reports
/// what JT sends, and sends the events of each action.
struct RealtimeDouble {
    addr: SocketAddr,
    sent: async_channel::Receiver<Value>,
    push: mpsc::UnboundedSender<Value>,
    refuse: Arc<AtomicBool>,
}

impl RealtimeDouble {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("address");
        let (sent_tx, sent) = async_channel::unbounded();
        let (push, mut push_rx) = mpsc::unbounded_channel::<Value>();
        let refuse = Arc::new(AtomicBool::new(false));
        let refusing = Arc::clone(&refuse);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("websocket");
            loop {
                tokio::select! {
                    message = ws.next() => {
                        let Some(Ok(Message::Text(text))) = message else { return };
                        let message: Value = serde_json::from_str(&text).expect("json");
                        let reply = acknowledgement(&message).map(|ack| {
                            if refusing.swap(false, Ordering::SeqCst) {
                                json!({"type": "error", "error": {
                                    "event_id": message["event_id"],
                                    "message": "refused",
                                }})
                            } else {
                                ack
                            }
                        });
                        let _ = sent_tx.try_send(message);
                        if let Some(reply) = reply {
                            ws.send(Message::Text(reply.to_string().into())).await.expect("reply");
                        }
                    }
                    Some(event) = push_rx.recv() => {
                        ws.send(Message::Text(event.to_string().into())).await.expect("send");
                    }
                }
            }
        });
        Self {
            addr,
            sent,
            push,
            refuse,
        }
    }

    fn adapter(&self) -> OpenAiRealtimeVoice {
        let provider = Provider {
            name: "conformance".to_string(),
            base_url: "http://unused.invalid".to_string(),
            query_params: Some(HashMap::new()),
            headers: HeaderMap::new(),
            retry: RetryConfig {
                max_attempts: 1,
                base_delay: Duration::from_millis(1),
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: Duration::from_secs(5),
        };
        OpenAiRealtimeVoice::new(provider, HeaderMap::new())
    }

    fn push(&self, events: Vec<Value>) {
        for event in events {
            let _ = self.push.send(event);
        }
    }
}

/// The server's answer to a correlated item change.
fn acknowledgement(message: &Value) -> Option<Value> {
    match message["type"].as_str() {
        Some("conversation.item.create") if message["event_id"].is_string() => {
            Some(json!({"type": "conversation.item.added", "item": message["item"]}))
        }
        Some("conversation.item.delete") if message["event_id"].is_string() => {
            Some(json!({"type": "conversation.item.deleted", "item_id": message["item_id"]}))
        }
        _ => None,
    }
}

/// What JT sent, in the suite's terms.
fn classify(message: &Value) -> ProviderRequest {
    match message["type"].as_str().unwrap_or_default() {
        "session.update" => {
            let session = &message["session"];
            if session["instructions"].is_null() && session["tools"].is_null() {
                return ProviderRequest::Other;
            }
            ProviderRequest::Configure {
                instructions: session["instructions"].as_str().map(str::to_string),
                tools: session["tools"].as_array().map(|tools| {
                    tools
                        .iter()
                        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                        .collect()
                }),
            }
        }
        "conversation.item.create" => {
            let item = &message["item"];
            match item["type"].as_str().unwrap_or_default() {
                "function_call_output" => ProviderRequest::ToolResult {
                    call_id: item["call_id"].as_str().unwrap_or_default().to_string(),
                    output: item["output"].as_str().unwrap_or_default().to_string(),
                },
                "message" => ProviderRequest::AddMessage {
                    id: item["id"].as_str().unwrap_or_default().to_string(),
                    first: message["previous_item_id"] == "root",
                    text: item["content"][0]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                },
                _ => ProviderRequest::Other,
            }
        }
        "conversation.item.delete" => ProviderRequest::RemoveItem {
            id: message["item_id"].as_str().unwrap_or_default().to_string(),
        },
        "input_audio_buffer.append" => ProviderRequest::Audio,
        "input_audio_buffer.clear" => ProviderRequest::ClearAudio,
        "response.create" => {
            let response = &message["response"];
            let Some(request) = response["metadata"]["request_id"].as_str() else {
                return ProviderRequest::Other;
            };
            let words = response["instructions"]
                .as_str()
                .and_then(|instructions| instructions.strip_prefix("Say exactly the following:\n"));
            match words {
                Some(text) if response["input"] == json!([]) => ProviderRequest::SpeakExactly {
                    text: text.to_string(),
                    request: Some(request.to_string()),
                },
                _ => ProviderRequest::Reply {
                    request: Some(request.to_string()),
                },
            }
        }
        "response.cancel" => ProviderRequest::Interrupt,
        _ => ProviderRequest::Other,
    }
}

/// The events the server sends for an action.
fn events(action: ProviderAction) -> Vec<Value> {
    match action {
        ProviderAction::UserSpoke { text } => vec![
            json!({"type": "input_audio_buffer.speech_started",
                "item_id": "item_user_1", "audio_start_ms": 0}),
            json!({"type": "input_audio_buffer.speech_stopped",
                "item_id": "item_user_1", "audio_end_ms": 900}),
            json!({"type": "input_audio_buffer.committed",
                "item_id": "item_user_1", "previous_item_id": null}),
            json!({"type": "conversation.item.input_audio_transcription.completed",
                "item_id": "item_user_1", "content_index": 0, "transcript": text}),
        ],
        ProviderAction::Reply { request } => vec![
            json!({"type": "response.created", "response": {
                "id": "resp_1", "metadata": {"request_id": request}}}),
            json!({"type": "response.done", "response": {
                "id": "resp_1", "status": "completed", "output": []}}),
        ],
        ProviderAction::ToolCall {
            call_id,
            name,
            arguments,
        } => vec![json!({"type": "response.output_item.done", "item": {
            "id": "item_call_1", "type": "function_call", "status": "completed",
            "call_id": call_id, "name": name, "arguments": arguments}})],
        ProviderAction::Silence { call_id } => vec![json!({
            "type": "conversation.item.done", "item": {
                "id": "item_silent_1", "type": "function_call",
                "name": REMAIN_SILENT_TOOL_NAME, "call_id": call_id, "arguments": "{}"}})],
        ProviderAction::Fail { permanent } => vec![if permanent {
            json!({"type": "error", "error": {"message": "bad key", "code": "invalid_api_key"}})
        } else {
            json!({"type": "error", "error": {"message": "server hiccup"}})
        }],
        ProviderAction::RefuseNextChange => Vec::new(),
    }
}

impl ProviderDouble for RealtimeDouble {
    fn connection(&self) -> VoiceConnection {
        VoiceConnection {
            base_url: Some(format!("http://{}", self.addr)),
            api_key: "test-key".to_string(),
            headers: Vec::new(),
        }
    }

    fn next_request(&self) -> VoiceFuture<'_, ProviderRequest> {
        Box::pin(async move {
            let message = self
                .sent
                .recv()
                .await
                .map_err(|_| VoiceError::transient("the connection closed"))?;
            Ok(classify(&message))
        })
    }

    fn act(&self, action: ProviderAction) -> VoiceFuture<'_, ()> {
        if action == ProviderAction::RefuseNextChange {
            self.refuse.store(true, Ordering::SeqCst);
        }
        self.push(events(action));
        Box::pin(async { Ok(()) })
    }
}

fn config() -> VoiceSessionConfig {
    conformance::session_config(
        TurnDetection::Provider {
            silence_ms: REALTIME_SERVER_VAD_SILENCE_MS,
            replies: false,
            interrupts: false,
        },
        "cedar",
    )
}

macro_rules! conformance_tests {
    ($($check:ident),* $(,)?) => {
        $(
            #[tokio::test]
            async fn $check() {
                let double = RealtimeDouble::start().await;
                conformance::$check(&double.adapter(), &double, config()).await;
            }
        )*
    };
}

conformance_tests!(
    connecting_configures_the_session_and_its_context,
    a_reply_names_the_request_it_answers,
    speech_is_followed_under_one_id,
    a_tool_call_is_answered_by_its_result,
    the_silence_tool_is_silence,
    say_speaks_the_exact_words,
    an_interrupt_reaches_the_provider,
    errors_are_classed,
    edits_change_only_what_they_name,
    a_session_update_reaches_the_provider,
);
