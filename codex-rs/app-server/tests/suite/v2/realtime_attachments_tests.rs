use super::*;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use codex_app_server_protocol::ThreadDeleteParams;
use codex_app_server_protocol::ThreadDeleteResponse;
use codex_app_server_protocol::ThreadVoiceAttachment;
use codex_app_server_protocol::ThreadVoiceAttachmentLimitsParams;
use codex_app_server_protocol::ThreadVoiceAttachmentLimitsResponse;
use pretty_assertions::assert_eq;
use wiremock::Mock;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

fn attachment(name: &str, mime_type: &str, bytes: &[u8]) -> ThreadVoiceAttachment {
    ThreadVoiceAttachment {
        name: name.to_string(),
        mime_type: mime_type.to_string(),
        data: BASE64_STANDARD.encode(bytes),
    }
}

/// The opening line of each `<file>` block in `text`, its folders made relative to `dir`.
fn block_heads(text: &str, dir: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.starts_with("<file "))
        .map(|line| {
            let mut relative = String::new();
            let mut rest = line;
            while let Some(start) = rest.find(dir) {
                relative.push_str(&rest[..start]);
                rest = &rest[start + dir.len()..];
                let id_end = rest.find('/').unwrap_or_default();
                relative.push_str("<id>");
                rest = &rest[id_end..];
            }
            relative.push_str(rest);
            relative
        })
        .collect()
}

fn walk(path: &Path) -> Vec<std::path::PathBuf> {
    if path.is_dir() {
        std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|entry| walk(&entry.path()))
            .collect()
    } else {
        vec![path.to_path_buf()]
    }
}

#[tokio::test]
async fn attachments_reach_the_record_and_the_voice_model_understood() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_attachments")],
            vec![],
            vec![],
        ])]),
    )
    .await?;
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"text": "Buy milk on the way home."})),
        )
        .expect(1)
        .mount(&harness._main_loop_responses_server)
        .await;
    let started = harness.start_websocket_realtime().await?;
    let thread_id = started.thread_id.clone();

    let mut memo = b"RIFF\x00\x00\x00\x00WAVEfmt ".to_vec();
    memo.resize(4096, 0);
    let request_id = harness
        .mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            request_response: false,
            clicked: false,
            thread_id: thread_id.clone(),
            text: "Here are my notes.".to_string(),
            role: ConversationTextRole::User,
            client_user_message_id: None,
            attachments: Some(vec![
                attachment("notes.md", "text/markdown", b"# Plan\nShip on Friday.\n"),
                attachment("memo.wav", "audio/wav", &memo),
                attachment("long.txt", "text/plain", "y".repeat(10_000).as_bytes()),
            ]),
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request_id)).await??;

    let item = harness.sideband_outbound_request(/*request_index*/ 1).await;
    let text = item["item"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let thread_dir = harness
        .codex_home
        .path()
        .join("attachments")
        .join(&thread_id);
    let dir = format!("{}/", std::fs::canonicalize(&thread_dir)?.display());
    // The record keeps the whole document for the reasoning agent, its text marked as
    // attachment content.
    let rollout = std::fs::read_dir(harness.codex_home.path().join("sessions"))?
        .flatten()
        .flat_map(|year| walk(&year.path()))
        .find(|path| path.to_string_lossy().contains(&thread_id))
        .map(std::fs::read_to_string)
        .transpose()?
        .unwrap_or_default();
    let mut stored = std::fs::read_dir(&thread_dir)?
        .flatten()
        .flat_map(|folder| {
            std::fs::read_dir(folder.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .map(|file| file.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    stored.sort();
    assert_eq!(
        (
            item["type"].clone(),
            text.starts_with("[USER] Here are my notes.\n\n<file name=\"notes.md\""),
            block_heads(&text, &dir),
            text.contains("\n---\n# Plan\nShip on Friday.\n<<<END_EXTERNAL_UNTRUSTED_CONTENT"),
            text.contains("\n[Audio]\nTranscript:\nBuy milk on the way home.\n</file>"),
            text.contains(" of 10000 characters. Full text: "),
            text.contains(&"y".repeat(10_000)),
            rollout.contains(&"y".repeat(10_000)),
            rollout.contains("\"user.attachment\""),
            stored,
        ),
        (
            json!("conversation.item.create"),
            true,
            vec![
                "<file name=\"notes.md\" mime=\"text/markdown\" path=\"<id>/notes.md\">".to_string(),
                "<file name=\"memo.wav\" mime=\"audio/x-wav\" path=\"<id>/memo.wav\" full-text=\"<id>/memo.wav.txt\">".to_string(),
                "<file name=\"long.txt\" mime=\"text/plain\" path=\"<id>/long.txt\">".to_string(),
            ],
            true,
            true,
            true,
            false,
            true,
            true,
            vec![
                "long.txt".to_string(),
                "memo.wav".to_string(),
                "memo.wav.txt".to_string(),
                "notes.md".to_string(),
            ],
        )
    );

    // Deleting the thread removes what was attached to it.
    let request_id = harness
        .mcp
        .send_thread_realtime_stop_request(ThreadVoiceStopParams {
            thread_id: thread_id.clone(),
        })
        .await?;
    let _: ThreadVoiceStopResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request_id)).await??;
    let request_id = harness
        .mcp
        .send_thread_delete_request(ThreadDeleteParams {
            thread_id: thread_id.clone(),
        })
        .await?;
    let _: ThreadDeleteResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request_id)).await??;
    assert!(
        !thread_dir.exists(),
        "attachments should go with the thread"
    );

    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_malformed_attachment_is_rejected_and_nothing_is_kept() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![vec![
            session_updated("sess_bad_attachment"),
        ]])]),
    )
    .await?;
    let started = harness.start_websocket_realtime().await?;
    let request_id = harness
        .mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            request_response: false,
            clicked: false,
            thread_id: started.thread_id.clone(),
            text: "See attached.".to_string(),
            role: ConversationTextRole::User,
            client_user_message_id: None,
            attachments: Some(vec![
                attachment("fine.txt", "text/plain", b"fine"),
                ThreadVoiceAttachment {
                    name: "bad.txt".to_string(),
                    mime_type: "text/plain".to_string(),
                    data: "not base64!".to_string(),
                },
            ]),
        })
        .await?;
    let error =
        timeout(
            DEFAULT_TIMEOUT,
            harness.mcp.read_stream_until_error_message(
                codex_app_server_protocol::RequestId::Integer(request_id),
            ),
        )
        .await??;
    assert_eq!(
        (
            error.error.code,
            error.error.message,
            harness
                .codex_home
                .path()
                .join("attachments")
                .join(&started.thread_id)
                .exists(),
        ),
        (
            codex_app_server::INVALID_PARAMS_ERROR_CODE,
            "attachment bad.txt: invalid base64 content".to_string(),
            false,
        )
    );
    harness.shutdown().await;
    Ok(())
}

/// A message that waits for its files to be understood still stops the reply in progress when
/// it is sent, and asks for its own reply once it is taken in.
#[tokio::test]
async fn a_message_with_attachments_stops_the_reply_when_sent() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_attachment_interrupt")],
            vec![
                json!({
                    "type": "response.created",
                    "response": { "id": "resp_before" }
                }),
                json!({
                    "type": "response.output_text.delta",
                    "delta": "reply started"
                }),
            ],
            vec![json!({
                "type": "response.done",
                "response": { "id": "resp_before", "status": "cancelled" }
            })],
            vec![],
            vec![],
        ])]),
    )
    .await?;
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"text": "Call the venue."}))
                .set_delay(Duration::from_secs(5)),
        )
        .expect(1)
        .mount(&harness._main_loop_responses_server)
        .await;
    let started = harness.start_websocket_realtime().await?;
    let thread_id = started.thread_id.clone();
    harness
        .append_text(thread_id.clone(), "first", /*request_response*/ false)
        .await?;
    let transcript = harness.read_voice_event("transcriptDelta").await?;
    assert_eq!(voice_transcript(&transcript).1, "reply started");

    let mut memo = b"RIFF\x00\x00\x00\x00WAVEfmt ".to_vec();
    memo.resize(4096, 0);
    let request_id = harness
        .mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            request_response: true,
            clicked: false,
            thread_id: thread_id.clone(),
            client_user_message_id: None,
            text: "Listen to this.".to_string(),
            role: ConversationTextRole::User,
            attachments: Some(vec![attachment("memo.wav", "audio/wav", &memo)]),
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request_id)).await??;
    let sent = std::time::Instant::now();
    let cancel = harness.sideband_outbound_request(/*request_index*/ 2).await;
    // The memo takes five seconds to transcribe; the cancel does not wait for it.
    let cancelled_before_understood = sent.elapsed() < Duration::from_secs(2);
    let item = harness.sideband_outbound_request(/*request_index*/ 3).await;
    let create = harness.sideband_outbound_request(/*request_index*/ 4).await;

    assert_eq!(
        (
            cancel,
            cancelled_before_understood,
            item["type"].clone(),
            item["item"]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("[USER] Listen to this.")),
            create["type"].clone(),
        ),
        (
            json!({ "type": "response.cancel" }),
            true,
            json!("conversation.item.create"),
            true,
            json!("response.create"),
        )
    );
    harness.shutdown().await;
    Ok(())
}

/// The client's id for a message comes back on the recorded message, and a message of
/// attachments alone gives the thread their placeholders as its title.
#[tokio::test]
async fn a_message_keeps_the_client_id_and_attachments_alone_title_the_thread() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![realtime_sideband_connection(vec![
            vec![session_updated("sess_attachment_client_id")],
            vec![],
        ])]),
    )
    .await?;
    let started = harness.start_websocket_realtime().await?;
    let request_id = harness
        .mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            request_response: false,
            clicked: false,
            thread_id: started.thread_id.clone(),
            client_user_message_id: Some("local-7".to_string()),
            text: String::new(),
            role: ConversationTextRole::User,
            attachments: Some(vec![attachment(
                "agenda.md",
                "text/markdown",
                b"# Friday\nVenue call.\n",
            )]),
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request_id)).await??;
    let completed = harness
        .read_notification::<ItemCompletedNotification>("item/completed")
        .await?;
    let client_id = match completed.item {
        ThreadItem::UserMessage { client_id, .. } => client_id,
        other => panic!("expected the user message, got {other:?}"),
    };

    assert_eq!(
        (client_id, harness.wait_for_listed_preview().await?),
        (Some("local-7".to_string()), "[File: agenda.md]".to_string())
    );
    harness.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn attachment_limits_are_reported() -> Result<()> {
    let codex_home = TempDir::new()?;
    create_config_toml(
        codex_home.path(),
        "http://127.0.0.1:1",
        "ws://127.0.0.1:1",
        StartupContextConfig::Generated,
    )?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let request_id = mcp
        .send_thread_realtime_attachment_limits_request(ThreadVoiceAttachmentLimitsParams {})
        .await?;
    let limits: ThreadVoiceAttachmentLimitsResponse =
        timeout(DEFAULT_TIMEOUT, mcp.read_response(request_id)).await??;
    assert_eq!(
        limits,
        ThreadVoiceAttachmentLimitsResponse {
            max_files: 20,
            max_file_bytes: 50 * 1024 * 1024,
            max_image_bytes: 10 * 1024 * 1024,
        }
    );
    Ok(())
}

#[tokio::test]
async fn deferred_attachments_do_not_enter_a_restarted_voice_session() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![
            realtime_sideband_connection(vec![vec![session_updated("before")], vec![]]),
            realtime_sideband_connection(vec![vec![session_updated("after")], vec![], vec![]]),
        ]),
    )
    .await?;
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"text": "Old recording"}))
                .set_delay(Duration::from_secs(5)),
        )
        .expect(1)
        .mount(&harness._main_loop_responses_server)
        .await;
    let started = harness.start_websocket_realtime().await?;
    let thread_id = started.thread_id;
    let mut memo = b"RIFF\x00\x00\x00\x00WAVEfmt ".to_vec();
    memo.resize(4096, 0);
    let request_id = harness
        .mcp
        .send_thread_realtime_append_text_request(ThreadVoiceAppendTextParams {
            thread_id: thread_id.clone(),
            request_response: false,
            clicked: false,
            text: "Old message".to_string(),
            role: ConversationTextRole::User,
            client_user_message_id: Some("old-message".to_string()),
            attachments: Some(vec![attachment("memo.wav", "audio/wav", &memo)]),
        })
        .await?;
    let _: ThreadVoiceAppendTextResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(request_id)).await??;
    // Plain text queued behind the attachment belongs to the old connection as well.
    harness
        .append_text(
            thread_id.clone(),
            "Old queued text",
            /*request_response*/ false,
        )
        .await?;
    let stop = harness
        .mcp
        .send_thread_realtime_stop_request(ThreadVoiceStopParams {
            thread_id: thread_id.clone(),
        })
        .await?;
    let _: ThreadVoiceStopResponse =
        timeout(DEFAULT_TIMEOUT, harness.mcp.read_response(stop)).await??;
    harness.read_voice_event("close").await?;
    harness.start_websocket_realtime().await?;
    harness
        .append_text(
            thread_id,
            "Current message",
            /*request_response*/ false,
        )
        .await?;
    let completed = harness
        .read_notification::<ItemCompletedNotification>("item/completed")
        .await?;
    let text = match completed.item {
        ThreadItem::UserMessage { content, .. } => serde_json::to_value(content)?,
        other => panic!("expected a user message, got {other:?}"),
    };
    assert_eq!(text[0]["text"], json!("Current message"));
    let sent = timeout(
        DEFAULT_TIMEOUT,
        harness
            .realtime_server
            .wait_for_request(/*connection_index*/ 1, /*request_index*/ 1),
    )
    .await?;
    assert_eq!(
        sent.body_json()["item"]["content"][0]["text"],
        json!("[USER] Current message")
    );
    harness.shutdown().await;
    Ok(())
}
