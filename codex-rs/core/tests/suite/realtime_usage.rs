#![allow(clippy::unwrap_used)]
//! Voice's model calls are counted in the usage store under voice: each reply as its provider
//! reports it, whatever its status, and OpenAI's transcription of the user's speech under the
//! transcription model. No reference prices voice, so the cost is unknown, never $0. Each tool
//! call the voice model makes is counted once, by name, under voice.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::DateTime;
use chrono::Utc;
use codex_protocol::protocol::ConversationStartParams;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeConversationRealtimeEvent;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeInputMode;
use codex_protocol::protocol::RealtimeOutputModality;
use codex_state::UsageCall;
use codex_state::UsageKind;
use codex_state::UsageToolCall;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use super::realtime_conversation::expose_to_voice;
use super::realtime_conversation::wait_for_matching_websocket_request;
use super::realtime_qwen::qwen_home;

/// The first `expected` voice calls counted, oldest first, once the writer has them.
async fn counted(test: &TestCodex, expected: usize) -> Vec<UsageCall> {
    let store = test.codex.state_db().expect("state db enabled");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert!(store.usage().flush().await, "the usage writer catches up");
            let calls = store
                .usage()
                .calls_since(DateTime::<Utc>::UNIX_EPOCH)
                .await
                .unwrap()
                .into_iter()
                .filter(|call| call.kind == UsageKind::Voice)
                .collect::<Vec<_>>();
            if calls.len() >= expected {
                return calls;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("voice usage counted in time")
}

/// A voice row as JT should keep it; its time is the call's own, taken from `actual`.
fn voice_call(
    actual: &UsageCall,
    test: &TestCodex,
    (provider, api, model, base_url, billing_mode): (&str, &str, &str, &str, &str),
    auxiliary_task: Option<&str>,
    (input, cache_read, output, reasoning): (i64, i64, i64, i64),
    (input_audio, output_audio): (i64, i64),
) -> UsageCall {
    UsageCall {
        occurred_at: actual.occurred_at,
        thread_id: test.session_configured.thread_id,
        kind: UsageKind::Voice,
        conversation_id: None,
        agent: None,
        delegation_id: None,
        schedule_id: None,
        auxiliary_task: auxiliary_task.map(str::to_string),
        provider: provider.to_string(),
        api: api.to_string(),
        model: model.to_string(),
        billing_base_url: Some(base_url.to_string()),
        billing_mode: Some(billing_mode.to_string()),
        input_tokens: input,
        cache_read_tokens: cache_read,
        cache_write_tokens: 0,
        output_tokens: output,
        reasoning_tokens: reasoning,
        input_audio_tokens: input_audio,
        output_audio_tokens: output_audio,
        // The price table has no realtime or transcription model: unknown, never $0.
        estimated_cost_nanos: None,
        cost_status: "unknown".to_string(),
        cost_source: "none".to_string(),
        pricing_version: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_voice_reply_records_its_usage() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let ws = start_websocket_server(vec![script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.done", "response":{"id":"r1", "status":"completed", "output":[],
            "usage":{"total_tokens":2_744, "input_tokens":2_712, "output_tokens":32,
                "input_token_details":{"text_tokens":1_712, "audio_tokens":1_000,
                    "image_tokens":0, "cached_tokens":1_216},
                "output_token_details":{"text_tokens":12, "audio_tokens":20,
                    "reasoning_tokens":22}}}}),
        json!({"type":"conversation.item.input_audio_transcription.completed",
            "item_id":"item_u", "content_index":0, "transcript":"What time is it?",
            "usage":{"type":"tokens", "input_tokens":14, "output_tokens":6, "total_tokens":20,
                "input_token_details":{"text_tokens":0, "audio_tokens":14}}}),
        json!({"type":"response.created", "response":{"id":"r2"}}),
        json!({"type":"response.done", "response":{"id":"r2", "status":"cancelled", "output":[],
            "usage":{"total_tokens":305, "input_tokens":300, "output_tokens":5}}}),
    ])])
    .await;
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        move |config| config.experimental_realtime_ws_base_url = Some(url)
    });
    let test = builder.build_with_auto_env(&api).await?;
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: Some("gpt-realtime-2.1-mini".to_string()),
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
            realtime_session_id: None,
            output_modality: RealtimeOutputModality::Text,
            include_startup_context: false,
            prompt: Some(Some("You are JT.".to_string())),
        }))
        .await?;

    // Voice compaction still sees each reply's total.
    let total = wait_for_event_match(&test.codex, |msg| match msg {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::ResponseDone(done),
            ..
        }) if done.response_id.as_deref() == Some("r1") => Some(done.total_tokens),
        _ => None,
    })
    .await;
    assert_eq!(total, Some(2_744));

    let calls = counted(&test, /*expected*/ 3).await;
    let base_url = ws.uri().to_string();
    let reply = |actual: &UsageCall, tokens, audio| {
        voice_call(
            actual,
            &test,
            (
                "openai",
                "openai-realtime",
                "gpt-realtime-2.1-mini",
                &base_url,
                "official_docs_snapshot",
            ),
            /*auxiliary_task*/ None,
            tokens,
            audio,
        )
    };
    assert_eq!(
        calls,
        vec![
            // The 1,216 cached tokens are taken out of the 2,712 input tokens.
            reply(&calls[0], (1_496, 1_216, 32, 22), (1_000, 20)),
            voice_call(
                &calls[1],
                &test,
                (
                    "openai",
                    "openai-realtime",
                    "gpt-transcribe",
                    &base_url,
                    "official_docs_snapshot",
                ),
                Some("transcription"),
                (14, 0, 6, 0),
                (14, 0),
            ),
            // A cancelled reply is still billed, so it is still counted.
            reply(&calls[2], (300, 0, 5, 0), (0, 0)),
        ]
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_qwen_voice_reply_records_its_usage() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let startup_server = start_websocket_server(vec![vec![]]).await;
    let realtime_server = start_websocket_server(vec![vec![vec![
        json!({"type": "session.updated", "session": {"id": "sess_qwen", "instructions": "x"}}),
        json!({"type": "response.created", "response": {"id": "q1"}}),
        json!({"type": "response.done", "response": {"id": "q1", "status": "completed",
            "usage": {"total_tokens": 1_250, "input_tokens": 1_000, "output_tokens": 250,
                "input_token_details": {"cached_tokens": 400, "audio_tokens": 600},
                "output_token_details": {"audio_tokens": 200}}}}),
    ]]])
    .await;
    let mut builder = test_codex().with_home(qwen_home()?).with_config({
        let realtime_base_url = realtime_server.uri().to_string();
        move |config| {
            config.service_providers.voice = Some("qwen".to_string());
            config.experimental_qwen_realtime_ws_base_url = Some(realtime_base_url);
        }
    });
    let test = builder.build_with_websocket_server(&startup_server).await?;
    test.codex
        .submit(Op::RealtimeConversationStart(ConversationStartParams {
            model: Some("qwen3.8-omni-flash-realtime".to_string()),
            output_modality: RealtimeOutputModality::Audio,
            include_startup_context: false,
            prompt: None,
            realtime_session_id: None,
            voice: None,
            input_mode: RealtimeInputMode::AlwaysListening,
        }))
        .await?;

    let calls = counted(&test, /*expected*/ 1).await;
    assert_eq!(
        calls,
        vec![voice_call(
            &calls[0],
            &test,
            (
                "qwen",
                "qwen-realtime",
                "qwen3.8-omni-flash-realtime",
                realtime_server.uri(),
                // Qwen is in no price snapshot.
                "unknown",
            ),
            /*auxiliary_task*/ None,
            (600, 400, 250, 0),
            (600, 200),
        )]
    );
    realtime_server.shutdown().await;
    startup_server.shutdown().await;
    Ok(())
}

/// A tool voice can call, answering at once.
struct Ping;

impl codex_extension_api::ToolContributor for Ping {
    fn tools(
        &self,
        _: &codex_extension_api::ExtensionData,
        _: &codex_extension_api::ExtensionData,
    ) -> Vec<Arc<dyn for<'call> codex_tools::ToolExecutor<codex_tools::ToolCall<'call>>>> {
        vec![Arc::new(Ping)]
    }
}

impl<'call> codex_tools::ToolExecutor<codex_tools::ToolCall<'call>> for Ping {
    fn tool_name(&self) -> codex_tools::ToolName {
        codex_tools::ToolName::plain("ping")
    }

    fn spec(&self) -> codex_tools::ToolSpec {
        codex_tools::ToolSpec::Function(codex_tools::FunctionTool {
            name: "ping".to_string(),
            description: "Answers pong.".to_string(),
            strict: true,
            deferred: false,
            output_schema: None,
            parameters: codex_tools::JsonSchema::object(
                Default::default(),
                Some(Vec::new()),
                Some(false.into()),
            ),
        })
    }

    fn handle<'a>(&'a self, _: codex_tools::ToolCall<'call>) -> codex_tools::ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(async move {
            Ok(
                Box::new(codex_tools::JsonToolOutput::new(json!({"pong": true})))
                    as Box<dyn codex_tools::ToolOutput>,
            )
        })
    }
}

/// The first `expected` tool calls counted, oldest first, once the writer has them.
async fn tools_counted(test: &TestCodex, expected: usize) -> Vec<UsageToolCall> {
    let store = test.codex.state_db().expect("state db enabled");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert!(store.usage().flush().await, "the usage writer catches up");
            let calls = store
                .usage()
                .tool_calls_since(DateTime::<Utc>::UNIX_EPOCH)
                .await
                .unwrap();
            if calls.len() >= expected {
                return calls;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("tool calls counted in time")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_voice_tool_call_is_counted() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    // One reply calls a tool JT runs, then chooses silence, which JT answers itself.
    let ws = start_websocket_server(vec![script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_test"}}),
        json!({"type":"response.created", "response":{"id":"r1"}}),
        json!({"type":"response.output_item.done", "item":{"type":"function_call",
            "status":"completed", "id":"item_ping_1", "call_id":"ping_1", "name":"ping",
            "arguments":"{}"}}),
        json!({"type":"conversation.item.done", "item":{"type":"function_call",
            "status":"completed", "id":"item_silent_1", "call_id":"silent_1",
            "name":"remain_silent", "arguments":"{}"}}),
        json!({"type":"response.done", "response":{"id":"r1"}}),
    ])])
    .await;
    let mut extensions = codex_extension_api::ExtensionRegistryBuilder::new();
    extensions.tool_contributor(Arc::new(Ping));
    let mut builder = test_codex()
        .with_config(|config| expose_to_voice(config, &["ping"]))
        .with_extensions(Arc::new(extensions.build()))
        .with_config({
            let url = ws.uri().to_string();
            move |config| config.experimental_realtime_ws_base_url = Some(url)
        });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;
    // The tool ran, through the same dispatch as thinking's calls.
    let result = wait_for_matching_websocket_request(&ws, "ping result", |request| {
        request.body_json()["item"]["call_id"] == "ping_1"
    })
    .await;
    let output: serde_json::Value =
        serde_json::from_str(result.body_json()["item"]["output"].as_str().unwrap())?;
    assert_eq!(output, json!({"pong": true}));

    let tools = tools_counted(&test, /*expected*/ 2).await;
    let thread = test.session_configured.thread_id;
    // Each counted once, under voice: running the tool adds no second count.
    assert_eq!(
        tools
            .iter()
            .map(|call| (
                call.thread_id,
                call.kind,
                call.agent.as_deref(),
                call.schedule_id.as_deref(),
                call.name.as_str(),
            ))
            .collect::<Vec<_>>(),
        vec![
            (thread, UsageKind::Voice, None, None, "ping"),
            (thread, UsageKind::Voice, None, None, "remain_silent"),
        ]
    );
    close(&test.codex).await?;
    ws.shutdown().await;
    Ok(())
}
