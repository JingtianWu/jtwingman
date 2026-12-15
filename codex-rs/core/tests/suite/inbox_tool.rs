use anyhow::Result;
use codex_features::Feature;
use codex_inbox::Inbox;
use codex_inbox::ItemKind;
use codex_inbox::NewItem;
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
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

/// "Clean my inbox": slow thinking lists the inbox and dismisses through its `inbox` tool, the
/// same inbox the HUD shows, with no task driving the desktop. The finished report the user read
/// leaves; the request still waiting for the user's answer stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clean_my_inbox_dismisses_without_a_desktop_task() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let finished_key = "delegation/d-1/finished";
    let waiting_key = "delegation/d-2/waiting/i-1";
    let finished = codex_inbox::item_id(finished_key);
    let waiting = codex_inbox::item_id(waiting_key);
    let dismiss = json!({ "action": "dismiss", "ids": [finished, waiting] }).to_string();
    let mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call("list-call", "inbox", r#"{"action":"list"}"#),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_function_call("dismiss-call", "inbox", &dismiss),
                ev_completed("resp-2"),
            ]),
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message(
                    "msg-1",
                    "Cleared the report. The payment request still waits for you.",
                ),
                ev_completed("resp-3"),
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
        .build(&server)
        .await?;
    let inbox = Inbox::open(test.codex_home_path().join("inbox"));
    inbox.raise(NewItem::new(
        finished_key,
        ItemKind::Finished,
        "Report ready",
    ))?;
    inbox.mark_read(&finished)?;
    inbox.raise(NewItem::new(
        waiting_key,
        ItemKind::Waiting,
        "Approve the payment?",
    ))?;

    test.submit_turn("clean my inbox").await?;

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    let offered = callable_tool_names(&requests[0].body_json());
    assert!(
        offered.iter().any(|name| name == "inbox"),
        "inbox offered: {offered:?}"
    );
    let listed = requests[1]
        .function_call_output_text("list-call")
        .expect("the list reaches the model");
    let (_, inside) = listed
        .split_once("<<<EXTERNAL_UNTRUSTED_CONTENT")
        .expect("the items are marked untrusted");
    assert!(
        inside.contains(&finished) && inside.contains(&waiting),
        "{listed}"
    );
    let dismissed = requests[2]
        .function_call_output_text("dismiss-call")
        .expect("the dismissal reaches the model");
    assert_eq!(
        serde_json::from_str::<Value>(&dismissed)?,
        json!({ "dismissed": [finished], "not_dismissed": [waiting] })
    );
    assert_eq!(
        inbox
            .list()?
            .into_iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        vec![waiting]
    );
    Ok(())
}
