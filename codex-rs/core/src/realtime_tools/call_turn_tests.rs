use super::*;
use codex_history::CodexHarnessMetadata;
use codex_protocol::tool_call::ToolKind;
use codex_protocol::tool_call::ToolOutput;
use codex_protocol::tool_call::ToolOutputBlock;
use codex_protocol::tool_call::ToolResultEntry;
use pretty_assertions::assert_eq;

/// A one-pixel PNG, the look's screenshot.
const ONE_PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// The look's result blocks in the session's live history.
async fn look_blocks(session: &Session) -> Vec<ToolOutputBlock> {
    session
        .clone_history()
        .await
        .entries()
        .iter()
        .find_map(|entry| match &entry.body {
            EntryBody::ToolResult(ToolResultEntry {
                call_id: Some(call_id),
                output: ToolOutput::Blocks(blocks),
                ..
            }) if call_id == "look_1" => Some(blocks.clone()),
            _ => None,
        })
        .expect("the look's result")
}

/// A look made in the voice session's own turn, which never ends while voice goes on, keeps
/// its screenshot only until its call ends; then the live history holds the placeholder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_look_in_the_voice_sessions_own_turn_ends_with_its_call() {
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let session = Arc::new(session);
    let turn = Arc::new(turn);
    let cancellation = CancellationToken::new();
    let step = session
        .capture_step_context(Arc::clone(&turn), &cancellation)
        .await
        .expect("step context");
    let execution = Execution {
        owner: ExecutionOwner {
            turn: Arc::clone(&turn),
            cancellation,
        },
        runtime: ToolCallRuntime::new(
            Arc::clone(&session),
            Arc::clone(&step),
            Arc::new(Mutex::new(TurnDiffTracker::new())),
        ),
        step,
        tools: BTreeMap::new(),
    };
    let label = ToolOutputBlock::Text {
        text: "[Screenshot of the window above.]".to_string(),
    };
    let look = NewEntry {
        harness: Some(CodexHarnessMetadata {
            turn_scoped_images: true,
            ..CodexHarnessMetadata::default()
        }),
        ..NewEntry::new(EntryBody::ToolResult(ToolResultEntry {
            kind: ToolKind::Function,
            call_id: Some("look_1".to_string()),
            name: None,
            namespace: None,
            output: ToolOutput::Blocks(vec![
                label.clone(),
                ToolOutputBlock::Image {
                    url: format!("data:image/png;base64,{ONE_PIXEL_PNG}"),
                    detail: None,
                },
            ]),
            success: Some(true),
        }))
    };

    let call_turn = CallTurn::shared(&session, &execution).await;
    session
        .record_conversation_items(
            &call_turn.owner.turn,
            &call_turn.step.settings.model_info,
            vec![look],
        )
        .await;
    assert!(
        look_blocks(&session)
            .await
            .iter()
            .any(|block| matches!(block, ToolOutputBlock::Image { .. })),
        "the call's turn still sees its screenshot"
    );
    call_turn.end(&session).await;

    let blocks = look_blocks(&session).await;
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    assert_eq!(blocks[0], label);
    assert!(
        matches!(&blocks[1], ToolOutputBlock::Text { text } if text.contains("omitted")),
        "the placeholder in the screenshot's place: {blocks:?}"
    );
}
