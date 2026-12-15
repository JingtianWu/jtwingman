use codex_history::entry::ConversationEntry;
use codex_history::entry::NewEntry;
use codex_protocol::conversation::StopReason;
use codex_protocol::error::Result;
use codex_protocol::models::BaseInstructions;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::ResponseItem;
use codex_tools::ToolSpec;
use futures::Stream;
use serde_json::Value;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::task::Context;
use std::task::Poll;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// API request payload for a single model turn
#[derive(Debug, Clone)]
pub struct Prompt {
    /// The conversation the model reads, as JT's entries; the request builder converts them.
    pub input: Vec<ConversationEntry>,

    /// Tools available to the model, including additional tools sourced from
    /// external MCP servers.
    pub(crate) tools: Arc<[ToolSpec]>,

    /// Whether parallel tool calls are permitted for this prompt.
    pub(crate) parallel_tool_calls: bool,

    /// Whether the model may call the tools this prompt carries.
    pub(crate) tool_choice: PromptToolChoice,

    pub base_instructions: BaseInstructions,

    /// Optional the output schema for the model's response.
    pub output_schema: Option<Value>,

    /// Whether the Responses API should strictly validate `output_schema`.
    pub output_schema_strict: bool,

    /// An explicit completion budget, when a bounded auxiliary request needs one.
    pub(crate) max_output_tokens: Option<u64>,

    /// Reject a provider response that stops for any other reason.
    pub(crate) required_stop_reason: Option<StopReason>,

    /// Records of executed tool calls the Responses request carries beside tool outputs.
    pub(crate) executed_tool_calls: Option<PromptExecutedToolCalls>,

    /// Asks the provider to compact the input instead of answering it.
    pub(crate) compact: bool,
}

/// The executed tool calls a turn's requests attach, and the copies its retries reuse.
#[derive(Clone)]
pub(crate) struct PromptExecutedToolCalls {
    pub(crate) recorder: Arc<crate::tools::ExecutedToolCallRecorder>,
    pub(crate) retry_cache: Arc<Mutex<ExecutedToolCallRetryCache>>,
}

pub(crate) type ExecutedToolCallRetryCache = HashMap<
    (std::mem::Discriminant<ResponseItem>, String),
    Vec<codex_protocol::models::ExecutedToolCall>,
>;

impl std::fmt::Debug for PromptExecutedToolCalls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptExecutedToolCalls")
            .finish_non_exhaustive()
    }
}

/// Whether a request lets the model call its tools. The tools are still sent when it may not,
/// since a provider can need them to read earlier calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptToolChoice {
    Auto,
    None,
}

impl Default for Prompt {
    fn default() -> Self {
        Self {
            input: Vec::new(),
            tools: Arc::default(),
            parallel_tool_calls: false,
            tool_choice: PromptToolChoice::Auto,
            base_instructions: BaseInstructions::default(),
            output_schema: None,
            output_schema_strict: true,
            max_output_tokens: None,
            required_stop_reason: None,
            executed_tool_calls: None,
            compact: false,
        }
    }
}

impl Prompt {
    /// The Responses items of the prompt's entries, with the executed tool calls attached.
    pub(crate) fn get_formatted_input_for_request(
        &self,
        use_responses_lite: bool,
    ) -> Vec<ResponseItem> {
        let mut input = crate::history_entries::to_envelopes(&self.input)
            .into_iter()
            .map(|envelope| envelope.item)
            .collect::<Vec<_>>();
        if use_responses_lite {
            strip_image_details(&mut input);
        }
        if let Some(executed) = &self.executed_tool_calls {
            let mut retry_cache = executed
                .retry_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if executed
                .recorder
                .attach_pending_to_prompt(&mut input, &mut retry_cache)
            {
                codex_protocol::models::bound_executed_tool_calls_for_prompt(&mut input);
            }
        }
        if self.compact {
            input.push(ResponseItem::CompactionTrigger {});
        }
        input
    }
}

fn strip_image_details(items: &mut [ResponseItem]) {
    for item in items {
        match item {
            ResponseItem::Message { content, .. } => {
                for content_item in content {
                    if let ContentItem::InputImage { detail, .. } = content_item {
                        *detail = None;
                    }
                }
            }
            ResponseItem::FunctionCallOutput { output, .. }
            | ResponseItem::CustomToolCallOutput { output, .. } => {
                if let Some(content) = output.content_items_mut() {
                    for content_item in content {
                        if let FunctionCallOutputContentItem::InputImage { detail, .. } =
                            content_item
                        {
                            *detail = None;
                        }
                    }
                }
            }
            ResponseItem::AdditionalTools { .. }
            | ResponseItem::Reasoning { .. }
            | ResponseItem::AgentMessage { .. }
            | ResponseItem::LocalShellCall { .. }
            | ResponseItem::FunctionCall { .. }
            | ResponseItem::ToolSearchCall { .. }
            | ResponseItem::CustomToolCall { .. }
            | ResponseItem::ToolSearchOutput { .. }
            | ResponseItem::WebSearchCall { .. }
            | ResponseItem::ImageGenerationCall { .. }
            | ResponseItem::Compaction { .. }
            | ResponseItem::ConfigurationUpdate { .. }
            | ResponseItem::CompactionTrigger { .. }
            | ResponseItem::ContextCompaction { .. }
            | ResponseItem::Other => {}
        }
    }
}

/// A model stream's event as the turn reads it: Codex's item events, with JT's entries for the
/// model's items.
pub type ResponseEvent = codex_api::ResponseEvent<NewEntry>;

pub struct ResponseStream {
    pub(crate) rx_event: mpsc::Receiver<Result<ResponseEvent>>,
    /// Signals the mapper task that the consumer stopped polling before the
    /// provider stream reached its own terminal event.
    pub(crate) consumer_dropped: CancellationToken,
}

impl Stream for ResponseStream {
    type Item = Result<ResponseEvent>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx_event.poll_recv(cx)
    }
}

impl Drop for ResponseStream {
    fn drop(&mut self) {
        self.consumer_dropped.cancel();
    }
}

#[cfg(test)]
#[path = "client_common_tests.rs"]
mod tests;
