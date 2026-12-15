#![allow(clippy::unwrap_used)]
//! Background news in JT's inbox as voice delivers it: an item voice tells counts as heard only
//! once the audio of the reply that told it played, and a worker task's wait and result reach
//! the inbox as Codex's do.

use std::path::Path;
use std::time::Duration;

use super::realtime_capabilities::close;
use super::realtime_capabilities::script;
use super::realtime_capabilities::start;
use super::realtime_conversation::wait_for_matching_websocket_request;
use anyhow::Result;
use codex_features::Feature;
use codex_inbox::Delivery;
use codex_inbox::Inbox;
use codex_inbox::InboxItem;
use codex_inbox::ItemKind;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::RealtimeConversationRealtimeEvent;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::realtime_playback::RealtimeAudioPosition;
use codex_protocol::realtime_playback::RealtimePlaybackItem;
use codex_protocol::realtime_playback::RealtimePlaybackOutcome;
use codex_protocol::realtime_playback::RealtimePlaybackReport;
use core_test_support::responses::WebSocketTestServer;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::on_request;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::responses::start_websocket_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

/// The data folder's inbox items once one satisfies `ready`.
async fn item_when(home: &Path, ready: impl Fn(&InboxItem) -> bool) -> InboxItem {
    let inbox = Inbox::open(home.join("inbox"));
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(item) = inbox.list().unwrap().into_iter().find(&ready) {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the inbox item")
}

/// Voice runs on a conversation whose Codex work, handed over directly, finishes at once; the
/// voice stand-in answers the reply request that tells it with `reply`.
async fn voice_hears_codex_finish(reply: Vec<Value>) -> Result<(TestCodex, tempfile::TempDir)> {
    let (test, adapters, _ws) = voice_telling_codex_news(reply).await?;
    Ok((test, adapters))
}

/// As [`voice_hears_codex_finish`], with the voice stand-in kept, so a test can close it.
async fn voice_telling_codex_news(
    reply: Vec<Value>,
) -> Result<(TestCodex, tempfile::TempDir, WebSocketTestServer)> {
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_inbox"}}),
    ]);
    // The report that tells the news offers no tools.
    connection[1] = on_request(
        json!({"type": "response.create", "response": {"tool_choice": "none"}}),
        reply,
    );
    let ws = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
            // Voice thinks in JT's modes, whose report step offers no tools.
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    start(&test.codex).await?;

    fix_the_build(&test, adapters.path()).await?;
    Ok((test, adapters, ws))
}

/// Hands "Fix the build" to the stand-in Codex for the test's conversation, directly, as slow
/// thinking's `delegate` call does; the stand-in finishes at once.
async fn fix_the_build(test: &TestCodex, adapters: &Path) -> Result<()> {
    let manager = codex_core::executor_manager(test.codex_home_path(), Some(adapters));
    manager
        .delegate(codex_executor::DelegateRequest {
            executor: "codex".to_string(),
            conversation_id: Some(test.session_configured.thread_id.to_string()),
            call_id: Some("call_inbox_1".to_string()),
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
    Ok(())
}

/// The native player reports a reply's first frames.
async fn played(test: &TestCodex, response_id: &str) -> Result<()> {
    test.codex
        .submit(Op::RealtimeConversationPlayback(RealtimePlaybackReport {
            realtime_session_id: test.session_configured.session_id.to_string(),
            items: vec![RealtimePlaybackItem {
                position: RealtimeAudioPosition {
                    response_id: response_id.to_string(),
                    item_id: "item_reply".to_string(),
                    content_index: 0,
                },
                played_frames: 480,
                outcome: RealtimePlaybackOutcome::Playing,
            }],
        }))
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_item_is_heard_only_after_its_audio_played() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (test, _adapters) = voice_hears_codex_finish(vec![
        json!({"type":"response.created", "response":{"id":"report"}}),
    ])
    .await?;
    let home = test.codex_home_path().to_path_buf();

    // Voice is telling the news: it is being spoken, not yet heard.
    let speaking = item_when(&home, |item| item.kind == ItemKind::Finished).await;
    let speaking = item_when(&home, |item| {
        item.id == speaking.id && item.delivery == Delivery::Speaking
    })
    .await;
    assert!(!speaking.read);
    assert_eq!(speaking.title, "Codex finished");
    wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::ResponseCreated(_),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;

    // Another reply's audio is not this news.
    played(&test, "other").await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let still = Inbox::open(home.join("inbox")).get(&speaking.id)?.unwrap();
    assert_eq!((still.delivery, still.read), (Delivery::Speaking, false));

    // The report's audio played: the user heard it.
    played(&test, "report").await?;
    let heard = item_when(&home, |item| {
        item.id == speaking.id && item.delivery == Delivery::Heard
    })
    .await;
    assert!(heard.read);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_whose_reply_played_no_audio_stays_unheard() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (test, _adapters) = voice_hears_codex_finish(vec![
        json!({"type":"response.created", "response":{"id":"report"}}),
        json!({"type":"response.done", "response":{"id":"report", "status":"completed", "output":[]}}),
    ])
    .await?;

    let unheard = item_when(test.codex_home_path(), |item| {
        item.kind == ItemKind::Finished && item.delivery == Delivery::Unheard
    })
    .await;

    assert!(!unheard.read);
    Ok(())
}

/// Requests from a `computer_use` task (true) or from the conversation (false): only the task
/// offers its result tool.
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
    }
}

/// The conversation hands Notes to `computer_use`, whose task answers with `result`; the
/// stand-in driver answers in place of cua-driver. The model server is returned with the test:
/// the task asks it for its steps after the conversation's turn has ended.
async fn computer_use_task(result: Value) -> Result<(wiremock::MockServer, TestCodex)> {
    let server = start_mock_server().await;
    mount_sse_once_match(
        &server,
        FromTask(true),
        sse(vec![
            ev_response_created("w1"),
            ev_function_call("call-w1", "computer_use_result", &result.to_string()),
            ev_completed("w1"),
        ]),
    )
    .await;
    let delegate = json!({
        "executor": "computer_use",
        "app": "Notes",
        "instruction": "Open the newest note.",
    });
    mount_sse_once_match(
        &server,
        FromTask(false),
        sse(vec![
            ev_response_created("m1"),
            ev_function_call("call-m1", "delegate", &delegate.to_string()),
            ev_completed("m1"),
        ]),
    )
    .await;
    mount_sse_once_match(
        &server,
        FromTask(false),
        sse(vec![
            ev_response_created("m2"),
            ev_assistant_message("msg-m2", "On it."),
            ev_completed("m2"),
        ]),
    )
    .await;
    let driver =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py").unwrap();
    let test = test_codex()
        .with_pre_build_hook(move |home| {
            let log = home.join("driver.log");
            let config = format!(
                "[mcp_servers.cua_driver]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
                 required = true\nstartup_timeout_sec = 10\ntool_timeout_sec = 1\n\n\
                 [mcp_servers.cua_driver.env]\nSTAND_IN_DRIVER_LOG = {:?}\n\
                 STAND_IN_DRIVER_GRANTS = \"all\"\n",
                driver.display().to_string(),
                log.display().to_string(),
            );
            std::fs::write(home.join("config.toml"), config).expect("write config.toml");
        })
        .build_with_auto_env(&server)
        .await?;
    // The app-server starts the inbox's listener with the backend; here it starts first too.
    let home = test.codex_home_path();
    codex_core::feed_inbox(home, &codex_core::executor_manager(home, /*adapters*/ None));
    test.submit_turn("Open my newest note.").await?;
    Ok((server, test))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workers_wait_and_result_reach_the_inbox() -> Result<()> {
    skip_if_no_network!(Ok(()));
    // A hand-off waits for the user.
    let (_waits_server, waits) = computer_use_task(json!({
        "state": "needs_input",
        "message": "Notes asks for your password; sign in, then tell me to go on.",
    }))
    .await?;
    let waiting = item_when(waits.codex_home_path(), |item| {
        item.kind == ItemKind::Waiting && item.delivery == Delivery::Unheard
    })
    .await;
    assert_eq!(
        (
            waiting.title.as_str(),
            waiting.conversation_id.clone(),
            waiting.resolved,
            waiting.read,
        ),
        (
            "computer_use waits for you",
            Some(waits.session_configured.thread_id.to_string()),
            false,
            false,
        )
    );
    assert!(
        waiting.body.contains("Notes asks for your password"),
        "{waiting:?}"
    );

    // A task that failed is a failure, not a finish.
    let (_fails_server, fails) = computer_use_task(json!({
        "state": "failed",
        "message": "Notes would not open.",
    }))
    .await?;
    let failed = item_when(fails.codex_home_path(), |item| {
        item.kind == ItemKind::Failed && item.delivery == Delivery::Unheard
    })
    .await;
    assert_eq!(failed.title, "computer_use could not finish");
    assert!(failed.body.contains("Notes would not open."), "{failed:?}");
    let kinds: Vec<ItemKind> = Inbox::open(fails.codex_home_path().join("inbox"))
        .list()?
        .into_iter()
        .map(|item| item.kind)
        .collect();
    assert_eq!(kinds, vec![ItemKind::Failed]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ending_voice_leaves_news_it_was_telling_unheard() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (test, _adapters) = voice_hears_codex_finish(vec![
        json!({"type":"response.created", "response":{"id":"report"}}),
    ])
    .await?;
    let home = test.codex_home_path().to_path_buf();
    let speaking = item_when(&home, |item| {
        item.kind == ItemKind::Finished && item.delivery == Delivery::Speaking
    })
    .await;

    close(&test.codex).await?;

    let unheard = item_when(&home, |item| {
        item.id == speaking.id && item.delivery == Delivery::Unheard
    })
    .await;
    assert!(!unheard.read);
    Ok(())
}

async fn response_created(test: &TestCodex) {
    wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RealtimeConversationRealtime(RealtimeConversationRealtimeEvent {
            payload: RealtimeEvent::ResponseCreated(_),
            ..
        }) => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn news_from_before_voice_started_joins_the_next_reply() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_inbox"}}),
    ]);
    // The reply to the user's words.
    connection[1] = on_request(
        json!({"type": "response.create"}),
        vec![json!({"type":"response.created", "response":{"id":"reply"}})],
    );
    let ws = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
            // Voice thinks in JT's modes, whose replies give news the user has not heard.
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    let home = test.codex_home_path().to_path_buf();
    // The app-server starts the inbox's listener with the backend; here it starts first too.
    codex_core::feed_inbox(
        &home,
        &codex_core::executor_manager(&home, Some(adapters.path())),
    );

    // The work finishes while voice is off.
    fix_the_build(&test, adapters.path()).await?;
    let waiting = item_when(&home, |item| {
        item.kind == ItemKind::Finished && item.delivery == Delivery::Unheard
    })
    .await;

    // Voice starts; nothing is said until the user speaks, and the reply to them gives it.
    start(&test.codex).await?;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "What's new?".to_string(),
            role: ConversationTextRole::User,
            request_response: true,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    let news =
        wait_for_matching_websocket_request(&ws, "the earlier news with the reply", |request| {
            request.body_json()["item"]["output"]
                .as_str()
                .is_some_and(|text| {
                    text.contains("Background work's news, as data: Codex finished.")
                })
        })
        .await;
    assert!(
        news.body_json()
            .to_string()
            .contains("Working on: Fix the build"),
        "{}",
        news.body_json()
    );
    response_created(&test).await;

    played(&test, "reply").await?;
    let heard = item_when(&home, |item| {
        item.id == waiting.id && item.delivery == Delivery::Heard
    })
    .await;
    assert!(heard.read);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn news_read_while_voice_is_off_is_not_carried_again() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let first = script(vec![
        json!({"type":"session.updated", "session":{"id":"first"}}),
    ]);
    let mut second = script(vec![
        json!({"type":"session.updated", "session":{"id":"second"}}),
    ]);
    second[1] = on_request(
        json!({"type": "response.create"}),
        vec![json!({"type":"response.created", "response":{"id":"reply"}})],
    );
    let ws = start_websocket_server(vec![first, second]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    let home = test.codex_home_path();
    let inbox = codex_core::feed_inbox(
        home,
        &codex_core::executor_manager(home, Some(adapters.path())),
    );
    fix_the_build(&test, adapters.path()).await?;
    let waiting = item_when(home, |item| {
        item.kind == ItemKind::Finished && item.delivery == Delivery::Unheard
    })
    .await;

    // Voice holds the news, but is closed before the user asks for a reply.
    start(&test.codex).await?;
    close(&test.codex).await?;
    inbox.mark_read(&waiting.id)?;
    start(&test.codex).await?;
    test.codex
        .submit(Op::RealtimeConversationText(ConversationTextParams {
            text: "Hello again".to_string(),
            role: ConversationTextRole::User,
            request_response: true,
            client_id: None,
            expected_connection_id: None,
            attachments: Vec::new(),
        }))
        .await?;
    response_created(&test).await;

    // By the reply request, any carried news would already have been sent as a tool result.
    let connections = ws.connections();
    assert_eq!(connections.len(), 2);
    assert!(connections[1].iter().all(|request| {
        !request.body_json()["item"]["output"]
            .as_str()
            .is_some_and(|text| text.contains("Background work's news, as data:"))
    }));
    close(&test.codex).await?;
    Ok(())
}

/// News that comes back from a snooze while voice runs on its conversation is spoken, as new news
/// is, and is heard once its audio plays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snoozed_news_back_while_voice_runs_is_spoken() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let api = start_mock_server().await;
    let mut connection = script(vec![
        json!({"type":"session.updated", "session":{"id":"rt_inbox"}}),
    ]);
    connection[1] = on_request(
        json!({"type": "response.create", "response": {"tool_choice": "none"}}),
        vec![json!({"type":"response.created", "response":{"id":"report"}})],
    );
    let ws = start_websocket_server(vec![connection]).await;
    let adapters = super::codex_delegation::stand_in_adapters();
    let mut builder = test_codex().with_config({
        let url = ws.uri().to_string();
        let adapters = adapters.path().to_path_buf();
        move |config| {
            config.experimental_realtime_ws_base_url = Some(url);
            config.executor_adapters_dir = Some(adapters);
            config
                .features
                .disable(Feature::FullToolSet)
                .expect("test config should allow FullToolSet override");
        }
    });
    let test = builder.build_with_auto_env(&api).await?;
    let home = test.codex_home_path().to_path_buf();
    let inbox = codex_core::feed_inbox(
        &home,
        &codex_core::executor_manager(&home, Some(adapters.path())),
    );
    fix_the_build(&test, adapters.path()).await?;
    let finished = item_when(&home, |item| {
        item.kind == ItemKind::Finished && item.delivery == Delivery::Unheard
    })
    .await;
    let until = codex_inbox::now_millis() + 60_000;
    inbox.snooze(&finished.id, until)?;
    start(&test.codex).await?;

    // The scheduler's timer does this at the time.
    inbox.return_snoozed(until)?;

    item_when(&home, |item| {
        item.id == finished.id && item.delivery == Delivery::Speaking
    })
    .await;
    wait_for_matching_websocket_request(&ws, "the snoozed news", |request| {
        request.body_json()["item"]["output"]
            .as_str()
            .is_some_and(|text| text.contains("Background work's news, as data: Codex finished."))
    })
    .await;
    response_created(&test).await;
    played(&test, "report").await?;
    let heard = item_when(&home, |item| {
        item.id == finished.id && item.delivery == Delivery::Heard
    })
    .await;
    assert!(heard.read);
    Ok(())
}

/// News voice was telling when its transport closed was not heard, though the user did not end
/// voice: it is unheard (a reconnect may still tell it, and hearing it then counts).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn news_told_when_the_voice_transport_closed_is_unheard() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (test, _adapters, ws) = voice_telling_codex_news(vec![
        json!({"type":"response.created", "response":{"id":"report"}}),
    ])
    .await?;
    let home = test.codex_home_path().to_path_buf();
    let speaking = item_when(&home, |item| {
        item.kind == ItemKind::Finished && item.delivery == Delivery::Speaking
    })
    .await;

    ws.shutdown().await;

    let unheard = item_when(&home, |item| {
        item.id == speaking.id && item.delivery == Delivery::Unheard
    })
    .await;
    assert!(!unheard.read);
    Ok(())
}

/// News voice was telling when its conversation shut down (or unloaded) was not heard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn news_told_when_the_conversation_shut_down_is_unheard() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (test, _adapters, _ws) = voice_telling_codex_news(vec![
        json!({"type":"response.created", "response":{"id":"report"}}),
    ])
    .await?;
    let home = test.codex_home_path().to_path_buf();
    let speaking = item_when(&home, |item| {
        item.kind == ItemKind::Finished && item.delivery == Delivery::Speaking
    })
    .await;

    test.codex.submit(Op::Shutdown).await?;

    let unheard = item_when(&home, |item| {
        item.id == speaking.id && item.delivery == Delivery::Unheard
    })
    .await;
    assert!(!unheard.read);
    Ok(())
}
