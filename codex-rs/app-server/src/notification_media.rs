use codex_app_server_protocol::DynamicToolCallOutputContentItem;
use codex_app_server_protocol::LocalServerNotification as ServerNotification;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::UserInput;
use codex_protocol::tool_call::ToolOutput;
use codex_protocol::tool_call::ToolOutputBlock;

pub(crate) fn without_notification_media(notification: ServerNotification) -> ServerNotification {
    match notification {
        ServerNotification::ItemStarted(mut notification) => {
            notification.item = without_thread_item_media(notification.item);
            ServerNotification::ItemStarted(notification)
        }
        ServerNotification::ItemCompleted(mut notification) => {
            notification.item = without_thread_item_media(notification.item);
            ServerNotification::ItemCompleted(notification)
        }
        ServerNotification::Error(_)
        | ServerNotification::ThreadStarted(_)
        | ServerNotification::ThreadStatusChanged(_)
        | ServerNotification::ThreadArchived(_)
        | ServerNotification::ThreadDeleted(_)
        | ServerNotification::ThreadUnarchived(_)
        | ServerNotification::ThreadClosed(_)
        | ServerNotification::SkillsChanged(_)
        | ServerNotification::ThreadNameUpdated(_)
        | ServerNotification::ThreadProjectUpdated(_)
        | ServerNotification::EnvironmentConnected(_)
        | ServerNotification::EnvironmentDisconnected(_)
        | ServerNotification::ThreadSettingsUpdated(_)
        | ServerNotification::DelegationUpdated(_)
        | ServerNotification::NoticeUpdated(_)
        | ServerNotification::NoticeRemoved(_)
        | ServerNotification::PauseChanged(_)
        | ServerNotification::ThreadTokenUsageUpdated(_)
        | ServerNotification::TurnStarted(_)
        | ServerNotification::TurnCompleted(_)
        | ServerNotification::TurnDiffUpdated(_)
        | ServerNotification::AgentMessageDelta(_)
        | ServerNotification::CommandExecutionOutputDelta(_)
        | ServerNotification::TerminalInteraction(_)
        | ServerNotification::FileChangeOutputDelta(_)
        | ServerNotification::FileChangePatchUpdated(_)
        | ServerNotification::ServerRequestResolved(_)
        | ServerNotification::McpToolCallProgress(_)
        | ServerNotification::McpServerOauthLoginCompleted(_)
        | ServerNotification::McpServerStatusUpdated(_)
        | ServerNotification::McpServerEventStream(_)
        | ServerNotification::AccountUpdated(_)
        | ServerNotification::ReasoningSummaryTextDelta(_)
        | ServerNotification::ReasoningSummaryPartAdded(_)
        | ServerNotification::ReasoningTextDelta(_)
        | ServerNotification::ContextCompacted(_)
        | ServerNotification::ModelRerouted(_)
        | ServerNotification::AuthRecoveryStarted(_)
        | ServerNotification::AuthRecoveryCompleted(_)
        | ServerNotification::Warning(_)
        | ServerNotification::DeprecationNotice(_)
        | ServerNotification::ConfigWarning(_)
        | ServerNotification::ThreadVoiceEvent(_)
        | ServerNotification::ThreadVoiceItemStarted(_)
        | ServerNotification::ThreadVoiceItemTranscriptDelta(_)
        | ServerNotification::ThreadVoiceItemCompleted(_)
        | ServerNotification::AccountLoginCompleted(_) => notification,
    }
}

fn without_thread_item_media(mut item: ThreadItem) -> ThreadItem {
    match &mut item {
        ThreadItem::UserMessage { content, .. } => {
            content.retain(|item| match item {
                UserInput::Image { .. } | UserInput::Audio { .. } => false,
                UserInput::Text { .. }
                | UserInput::LocalImage { .. }
                | UserInput::LocalAudio { .. }
                | UserInput::Skill { .. }
                | UserInput::Mention { .. } => true,
            });
        }
        ThreadItem::DynamicToolCall {
            content_items: Some(content_items),
            ..
        } => {
            content_items.retain(|item| match item {
                DynamicToolCallOutputContentItem::InputImage { .. }
                | DynamicToolCallOutputContentItem::InputAudio { .. } => false,
                DynamicToolCallOutputContentItem::InputText { .. } => true,
            });
        }
        ThreadItem::FunctionCallOutput {
            output: ToolOutput::Blocks(blocks),
            ..
        }
        | ThreadItem::ToolCall {
            result: Some(ToolOutput::Blocks(blocks)),
            ..
        } => {
            blocks.retain(|block| match block {
                ToolOutputBlock::Image { .. } | ToolOutputBlock::Audio { .. } => false,
                ToolOutputBlock::Text { .. } | ToolOutputBlock::ProviderState(_) => true,
            });
        }
        ThreadItem::McpToolCall {
            result: Some(result),
            ..
        } => {
            // TODO(ruslan): Handle oversized results that core has already collapsed into a
            // truncated text preview, which can contain inline media that this filter retains.
            result.content.retain(|item| {
                !matches!(
                    item.get("type").and_then(serde_json::Value::as_str),
                    Some("image" | "audio")
                ) && item
                    .get("resource")
                    .and_then(|resource| resource.get("blob"))
                    .is_none()
            });
        }
        ThreadItem::ImageGeneration(item) => item.result.clear(),
        ThreadItem::HookPrompt { .. }
        | ThreadItem::AgentMessage { .. }
        | ThreadItem::Plan { .. }
        | ThreadItem::Reasoning { .. }
        | ThreadItem::FunctionCallOutput {
            output: ToolOutput::Text(_),
            ..
        }
        | ThreadItem::CommandExecution { .. }
        | ThreadItem::FileChange { .. }
        | ThreadItem::ToolCall {
            result: None | Some(ToolOutput::Text(_)),
            ..
        }
        | ThreadItem::McpToolCall { result: None, .. }
        | ThreadItem::DynamicToolCall {
            content_items: None,
            ..
        }
        | ThreadItem::CollabAgentToolCall { .. }
        | ThreadItem::SubAgentActivity { .. }
        | ThreadItem::WebSearch(_)
        | ThreadItem::ImageView { .. }
        | ThreadItem::Sleep(_)
        | ThreadItem::EnteredReviewMode { .. }
        | ThreadItem::ExitedReviewMode { .. }
        | ThreadItem::ContextCompaction { .. } => {}
    }
    item
}
