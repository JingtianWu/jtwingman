use std::path::PathBuf;

use pretty_assertions::assert_eq;

use super::*;

#[test]
fn threads_with_a_helper_get_the_desktop_tools() {
    let extension = DesktopExtension::default();
    let session_store = ExtensionData::new("session");
    let thread_store = ExtensionData::new("thread");

    assert!(extension.tools(&session_store, &thread_store).is_empty());

    thread_store.insert(ThreadDesktop {
        helper: Arc::new(DesktopHelper::new(PathBuf::from("/nonexistent/jt-desktop"))),
        thread: "thread-0".into(),
    });
    let names = extension
        .tools(&session_store, &thread_store)
        .iter()
        .map(|tool| tool.tool_name().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        vec![
            "open_app",
            "close_window",
            "browser_action",
            "open_file",
            "find_files",
            "media_control",
            "reminders",
            "notes",
            "look_at_screen"
        ]
    );
}

#[tokio::test]
async fn a_step_without_a_helper_goes_without_context() {
    let context = StepContext {
        helper: Arc::new(DesktopHelper::new(PathBuf::from("/nonexistent/jt-desktop"))),
        thread: "thread-0".into(),
    };
    assert_eq!(context.tools(), NAMES.as_slice());
    assert_eq!(context.gather(ScreenContext::Off).await, None);
    assert_eq!(context.displays().await, Vec::new());
}

/// The displays' screenshots reach a step as data URLs under each display's monitor number and
/// label; a display the helper could not capture has none.
#[tokio::test]
async fn a_steps_displays_are_the_helpers_screenshots_as_data_urls() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let program = dir.path().join("jt-desktop");
    std::fs::write(
        &program,
        r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  printf '{"id":%s,"displays":{"screen_context":"enabled","monitors":[{"number":1,"label":"Built-in (main)"},{"number":2,"label":"Studio"},{"number":3,"label":"Projector"}],"captured":[{"monitor":{"number":1,"label":"Built-in (main)"},"image":{"mime_type":"image/png","data":"b25l"}},{"monitor":{"number":2,"label":"Studio"},"image":{"mime_type":"image/png","data":"dHdv"}}]}}\n' "$id"
done
"#,
    )
    .expect("write helper");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let context = StepContext {
        helper: Arc::new(DesktopHelper::new(program)),
        thread: "thread-0".into(),
    };

    assert_eq!(
        context.displays().await,
        vec![
            DisplayScreenshot {
                monitor: 1,
                label: "Built-in (main)".to_string(),
                image_url: "data:image/png;base64,b25l".to_string(),
            },
            DisplayScreenshot {
                monitor: 2,
                label: "Studio".to_string(),
                image_url: "data:image/png;base64,dHdv".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn quick_tool_refused_while_another_task_holds_the_desktop() {
    use codex_agent_tools::TaskId;
    use codex_agent_tools::lane::LaneTask;
    use codex_extension_api::ConversationHistory;
    use codex_extension_api::NoopTurnItemEmitter;
    use codex_extension_api::ToolCallSource;
    use codex_extension_api::ToolPayload;
    use codex_utils_output_truncation::TruncationPolicy;

    let lane = DesktopLane::default();
    let extension = DesktopExtension {
        helpers: Mutex::default(),
        next_thread: AtomicU64::default(),
        lane: lane.clone(),
    };
    let session_store = ExtensionData::new("session");
    let thread_store = ExtensionData::new("thread");
    thread_store.insert(ThreadDesktop {
        helper: Arc::new(DesktopHelper::new(PathBuf::from("/nonexistent/jt-desktop"))),
        thread: "thread-0".into(),
    });
    let tools = extension.tools(&session_store, &thread_store);
    let call = |tool: &Arc<dyn for<'call> ToolExecutor<ToolCall<'call>>>,
                arguments: serde_json::Value| {
        let payload = ToolPayload::Function {
            arguments: arguments.to_string(),
        };
        let tool = Arc::clone(tool);
        async move {
            let output = tokio::time::timeout(
                Duration::from_secs(1),
                tool.handle(ToolCall {
                    turn_id: "turn-1".to_string(),
                    call_id: "call-1".to_string(),
                    tool_name: tool.tool_name(),
                    model: "test-model".to_string(),
                    codex_turn_metadata: None,
                    truncation_policy: TruncationPolicy::Bytes(1024),
                    source: ToolCallSource::Direct,
                    conversation_history: ConversationHistory::default(),
                    turn_item_emitter: Arc::new(NoopTurnItemEmitter),
                    environments: Vec::new(),
                    payload: payload.clone(),
                }),
            )
            .await
            .expect("a quick action never waits for the desktop")
            .expect("output");
            output.code_mode_result(&payload)
        }
    };
    let arguments = [
        json!({"bundle_id": "com.apple.Notes"}),
        json!({"bundle_id": "com.apple.Notes"}),
        json!({"action": "reload"}),
        json!({"path": "/tmp/notes.txt"}),
    ];
    let holder = LaneTask {
        task: TaskId("task-1".to_string()),
        caller: "Codex".to_string(),
        objective: "Sum column B".to_string(),
    };
    let hold = lane.join(holder).acquire().await;

    for (tool, arguments) in tools.iter().zip(arguments.clone()) {
        assert_eq!(
            call(tool, arguments).await,
            json!({
                "state": "failed",
                "message": "The desktop is in use: computer_use task task-1 for Codex (\"Sum \
                            column B\") holds it. Quick actions don't wait for it. Tell the user, \
                            and offer to stop that task if they want this done now.",
                "desktop_holder": {
                    "task_id": "task-1",
                    "caller": "Codex",
                    "objective": "Sum column B",
                },
            }),
            "{}",
            tool.tool_name()
        );
    }

    // The holding task's own thread acts: it goes to the helper.
    let unavailable =
        json!({"state": "failed", "message": "JT's desktop tools are unavailable right now."});
    let task_thread = ExtensionData::new("task thread");
    task_thread.insert(ThreadDesktop {
        helper: Arc::new(DesktopHelper::new(PathBuf::from("/nonexistent/jt-desktop"))),
        thread: "thread-1".into(),
    });
    task_thread.insert(DesktopTaskThread);
    let task_tools = extension.tools(&session_store, &task_thread);
    assert_eq!(
        call(&task_tools[0], arguments[0].clone()).await,
        unavailable
    );

    // Once the desktop is free, every thread's action goes to the helper again.
    drop(hold);
    assert_eq!(call(&tools[0], arguments[0].clone()).await, unavailable);
}

/// A stand-in helper whose `notes` proposes a change, answering `confirm` as done, and records
/// each request it receives in `requests`.
fn notes_stand_in(dir: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let program = dir.join("jt-desktop");
    let done = serde_json::to_string(
        &json!({"state": "completed", "message": "Deleted the note."}).to_string(),
    )
    .expect("encode result");
    std::fs::write(
        &program,
        format!(
            r#"#!/bin/sh
proposals=0
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{requests}"
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *confirm*) printf '{{"id":%s,"output":%s}}\n' "$id" '{done}' ;;
    *'"op":"call"'*)
      proposals=$((proposals + 1))
      printf '{{"id":%s,"output":"{{\\"state\\":\\"completed\\",\\"message\\":\\"Nothing has changed yet.\\",\\"proposal_id\\":\\"p-%s\\"}}"}}\n' "$id" "$proposals" ;;
  esac
done
"#,
            requests = dir.join("requests").display(),
        ),
    )
    .expect("write stand-in helper");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .expect("make stand-in executable");
    program
}

/// The `notes` actions the stand-in helper received, in order.
fn notes_actions(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("requests"))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let request: serde_json::Value = serde_json::from_str(line).expect("request is JSON");
            let arguments: serde_json::Value =
                serde_json::from_str(request["arguments"].as_str().expect("arguments"))
                    .expect("arguments are JSON");
            arguments["action"].as_str().expect("action").to_string()
        })
        .collect()
}

/// Notes' `confirm` carries out a proposed change only after the user answered since it was put
/// to them, as `schedule` and `run_shortcut` do: neither the words that asked for the change nor
/// the model alone agree to it, and nothing reaches the helper until the user has answered.
#[tokio::test]
async fn notes_confirm_acts_only_after_the_user_answered() {
    use codex_extension_api::ConversationHistory;
    use codex_extension_api::NoopTurnItemEmitter;
    use codex_extension_api::ToolCallSource;
    use codex_extension_api::ToolPayload;
    use codex_utils_output_truncation::TruncationPolicy;

    let dir = tempfile::tempdir().expect("tempdir");
    let extension = DesktopExtension::default();
    let session_store = ExtensionData::new("session");
    let thread_store = ExtensionData::new("thread");
    thread_store.insert(ThreadDesktop {
        helper: Arc::new(DesktopHelper::new(notes_stand_in(dir.path()))),
        thread: "thread-0".into(),
    });
    let call = |arguments: serde_json::Value| {
        // Each step builds the tools again, as a turn does.
        let notes = extension
            .tools(&session_store, &thread_store)
            .into_iter()
            .find(|tool| tool.tool_name().to_string() == "notes")
            .expect("notes offered");
        let payload = ToolPayload::Function {
            arguments: arguments.to_string(),
        };
        async move {
            let output = tokio::time::timeout(
                Duration::from_secs(10),
                notes.handle(ToolCall {
                    turn_id: "turn-1".to_string(),
                    call_id: "call-1".to_string(),
                    tool_name: notes.tool_name(),
                    model: "test-model".to_string(),
                    codex_turn_metadata: None,
                    truncation_policy: TruncationPolicy::Bytes(1024),
                    source: ToolCallSource::Direct,
                    conversation_history: ConversationHistory::default(),
                    turn_item_emitter: Arc::new(NoopTurnItemEmitter),
                    environments: Vec::new(),
                    payload: payload.clone(),
                }),
            )
            .await
            .expect("the helper answers")
            .expect("output");
            output.code_mode_result(&payload)
        }
    };
    let confirm = json!({"action": "confirm", "proposal_id": "p-1"});
    let not_agreed = json!({
        "state": "failed",
        "message": "The user has not agreed since this was put to them: ask, and confirm only \
                    after they agree.",
    });

    // The user asks to delete a note; the change is proposed.
    codex_core::test_support::user_spoke(&thread_store);
    let proposed = call(json!({"action": "delete", "id": "note-1"})).await;
    assert_eq!(proposed["proposal_id"], json!("p-1"));

    // The words that asked for it began before the proposal, so they don't agree to it.
    assert_eq!(call(confirm.clone()).await, not_agreed);
    // Nor does a proposal the thread never put to the user.
    assert_eq!(
        call(json!({"action": "confirm", "proposal_id": "p-2"})).await,
        not_agreed
    );
    assert_eq!(notes_actions(dir.path()), vec!["delete"]);

    // The user answers: the confirm reaches the helper.
    codex_core::test_support::user_spoke(&thread_store);
    assert_eq!(
        call(confirm).await,
        json!({"state": "completed", "message": "Deleted the note."})
    );
    assert_eq!(notes_actions(dir.path()), vec!["delete", "confirm"]);
}

/// One "yes" confirms one Notes proposal: once a confirm is carried out, the words that agreed
/// to it agree to no other proposal that was open with it.
#[tokio::test]
async fn one_answer_confirms_one_notes_proposal() {
    use codex_extension_api::ConversationHistory;
    use codex_extension_api::NoopTurnItemEmitter;
    use codex_extension_api::ToolCallSource;
    use codex_extension_api::ToolPayload;
    use codex_utils_output_truncation::TruncationPolicy;

    let dir = tempfile::tempdir().expect("tempdir");
    let extension = DesktopExtension::default();
    let session_store = ExtensionData::new("session");
    let thread_store = ExtensionData::new("thread");
    thread_store.insert(ThreadDesktop {
        helper: Arc::new(DesktopHelper::new(notes_stand_in(dir.path()))),
        thread: "thread-0".into(),
    });
    let call = |arguments: serde_json::Value| {
        let notes = extension
            .tools(&session_store, &thread_store)
            .into_iter()
            .find(|tool| tool.tool_name().to_string() == "notes")
            .expect("notes offered");
        let payload = ToolPayload::Function {
            arguments: arguments.to_string(),
        };
        async move {
            let output = tokio::time::timeout(
                Duration::from_secs(10),
                notes.handle(ToolCall {
                    turn_id: "turn-1".to_string(),
                    call_id: "call-1".to_string(),
                    tool_name: notes.tool_name(),
                    model: "test-model".to_string(),
                    codex_turn_metadata: None,
                    truncation_policy: TruncationPolicy::Bytes(1024),
                    source: ToolCallSource::Direct,
                    conversation_history: ConversationHistory::default(),
                    turn_item_emitter: Arc::new(NoopTurnItemEmitter),
                    environments: Vec::new(),
                    payload: payload.clone(),
                }),
            )
            .await
            .expect("the helper answers")
            .expect("output");
            output.code_mode_result(&payload)
        }
    };

    // Two changes are proposed, and the user answers once while both are open.
    codex_core::test_support::user_spoke(&thread_store);
    let first = call(json!({"action": "delete", "id": "note-1"})).await;
    let second = call(json!({"action": "delete", "id": "note-2"})).await;
    codex_core::test_support::user_spoke(&thread_store);

    assert_eq!(
        (first["proposal_id"].clone(), second["proposal_id"].clone()),
        (json!("p-1"), json!("p-2"))
    );
    assert_eq!(
        call(json!({"action": "confirm", "proposal_id": "p-1"})).await,
        json!({"state": "completed", "message": "Deleted the note."})
    );
    assert_eq!(
        call(json!({"action": "confirm", "proposal_id": "p-2"})).await,
        json!({
            "state": "failed",
            "message": "The user has not agreed since this was put to them: ask, and confirm \
                        only after they agree.",
        })
    );
    assert_eq!(
        notes_actions(dir.path()),
        vec!["delete", "delete", "confirm"]
    );
}

/// Looking acts on nothing, so it is not a quick action: while a task holds the desktop, a look
/// still goes to the helper.
#[tokio::test]
async fn a_look_never_waits_for_the_desktop() {
    use codex_agent_tools::TaskId;
    use codex_agent_tools::lane::LaneTask;
    use codex_extension_api::ConversationHistory;
    use codex_extension_api::NoopTurnItemEmitter;
    use codex_extension_api::ToolCallSource;
    use codex_extension_api::ToolPayload;
    use codex_utils_output_truncation::TruncationPolicy;

    assert!(!ACTS_ON_THE_DESKTOP.contains(&crate::tools::LOOK_AT_SCREEN));
    let lane = DesktopLane::default();
    let extension = DesktopExtension {
        helpers: Mutex::default(),
        next_thread: AtomicU64::default(),
        lane: lane.clone(),
    };
    let session_store = ExtensionData::new("session");
    let thread_store = ExtensionData::new("thread");
    thread_store.insert(ThreadDesktop {
        helper: Arc::new(DesktopHelper::new(PathBuf::from("/nonexistent/jt-desktop"))),
        thread: "thread-0".into(),
    });
    let look = extension
        .tools(&session_store, &thread_store)
        .into_iter()
        .find(|tool| tool.tool_name().to_string() == crate::tools::LOOK_AT_SCREEN)
        .expect("the look is offered");
    let _hold = lane
        .join(LaneTask {
            task: TaskId("task-1".to_string()),
            caller: "Codex".to_string(),
            objective: "Sum column B".to_string(),
        })
        .acquire()
        .await;

    let payload = ToolPayload::Function {
        arguments: "{}".to_string(),
    };
    let output = tokio::time::timeout(
        Duration::from_secs(1),
        look.handle(ToolCall {
            turn_id: "turn-1".to_string(),
            call_id: "call-1".to_string(),
            tool_name: look.tool_name(),
            model: "test-model".to_string(),
            codex_turn_metadata: None,
            truncation_policy: TruncationPolicy::Bytes(1024),
            source: ToolCallSource::Direct,
            conversation_history: ConversationHistory::default(),
            turn_item_emitter: Arc::new(NoopTurnItemEmitter),
            environments: Vec::new(),
            payload: payload.clone(),
        }),
    )
    .await
    .expect("a look never waits for the desktop")
    .expect("output");
    // The helper was asked, not the lane: this test has no helper.
    assert_eq!(
        output.code_mode_result(&payload),
        json!({"state": "failed", "message": "JT's desktop tools are unavailable right now."})
    );
}

#[test]
fn only_computer_use_tasks_take_the_desktop() {
    use codex_protocol::protocol::InternalSessionSource;
    use codex_protocol::protocol::SessionSource;

    assert_eq!(
        [
            SessionSource::Internal(InternalSessionSource::ComputerUse),
            SessionSource::Internal(InternalSessionSource::BrowserUse),
            SessionSource::Hud,
        ]
        .map(|source| takes_the_desktop(&source)),
        [true, false, false]
    );
}
