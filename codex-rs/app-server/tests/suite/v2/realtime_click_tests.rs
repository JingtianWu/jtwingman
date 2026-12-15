use super::*;
use app_test_support::to_response;
use codex_app_server_protocol::PauseSetResponse;
use codex_app_server_protocol::RequestId;
use pretty_assertions::assert_eq;

/// "Pause everything", clicked while JT speaks, stops the reply as a typed message does. Voice's
/// context learns of it as a tool's result, nothing replies to it, and voice answers what the user
/// says next.
#[tokio::test]
async fn a_click_stops_the_reply_and_is_told_as_data_without_a_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let mut harness = RealtimeE2eHarness::new(
        no_main_loop_responses(),
        realtime_sideband(vec![open_realtime_sideband_connection(vec![
            vec![
                session_updated("sess_click"),
                json!({ "type": "response.created", "response": { "id": "resp_active" } }),
                json!({
                    "type": "response.output_audio.delta",
                    "response_id": "resp_active",
                    "item_id": "item_reply",
                    "delta": "AQID",
                    "sample_rate": 24_000,
                    "channels": 1,
                    "samples_per_channel": 240_000
                }),
            ],
            vec![json!({
                "type": "response.done",
                "response": { "id": "resp_active", "status": "cancelled" }
            })],
            vec![],
            vec![],
            vec![],
            vec![],
        ])]),
    )
    .await?;
    let started = harness.start_websocket_realtime().await?;
    harness.read_voice_event("audio").await?;

    let request = harness
        .mcp
        .send_raw_request("pause/set", Some(json!({ "paused": true })))
        .await?;
    let paused: PauseSetResponse = to_response(
        timeout(
            DEFAULT_TIMEOUT,
            harness
                .mcp
                .read_stream_until_response_message(RequestId::Integer(request)),
        )
        .await??,
    )?;
    assert!(paused.pause.is_some());

    assert_eq!(
        harness.sideband_outbound_request(/*request_index*/ 1).await,
        json!({ "type": "response.cancel" })
    );
    let call = harness.sideband_outbound_request(/*request_index*/ 2).await;
    let result = harness.sideband_outbound_request(/*request_index*/ 3).await;
    assert_eq!(
        (
            &call["item"]["type"],
            &result["item"]["type"],
            &result["item"]["call_id"],
            &result["item"]["output"],
        ),
        (
            &json!("function_call"),
            &json!("function_call_output"),
            &call["item"]["call_id"],
            &json!("Clicked on JT's screen, as data: the user paused all background work."),
        )
    );

    // The next thing sent is the user's next words: nothing replied to the click.
    harness
        .append_text(
            started.thread_id,
            "what now",
            /*request_response*/ true,
        )
        .await?;
    assert_v2_user_text_item(
        &harness.sideband_outbound_request(/*request_index*/ 4).await,
        "what now",
    );
    assert_v2_response_create(
        &harness.sideband_outbound_request(/*request_index*/ 5).await,
        "jt-1",
    );
    harness.shutdown().await;
    Ok(())
}
