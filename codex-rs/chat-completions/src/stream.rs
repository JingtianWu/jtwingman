//! Chat Completions stream chunks as the contract's events and final message. JT's bridge records
//! each block when it ends, so the reducer ends text and reasoning blocks when the next block
//! starts and at the end.

use std::collections::HashMap;
use std::collections::HashSet;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::AssistantMessageEvent;
use codex_protocol::conversation::DoneReason;
use codex_protocol::conversation::ErrorReason;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::Usage;
use serde_json::Map;
use serde_json::Value;

use crate::chunk::ContentDelta;
use crate::chunk::TextSource;
use crate::chunk::map_stop_reason;
use crate::chunk::parse_usage;
use crate::chunk::read_content_deltas;
use crate::chunk::read_reasoning_batch;
use crate::dsml::DeepSeekTextFilter;
use crate::dsml::DsmlRecoverer;
use crate::dsml::RecoveredPart;
use crate::model::CompletionsModel;
use crate::model::OPENAI_COMPLETIONS_API;
use crate::reasoning_tags::ReasoningTagPartitioner;
use crate::reasoning_tags::TagDelta;
use crate::request::CompletionsRequest;
use crate::tool_call_deltas::NormalizedDelta;
use crate::tool_call_deltas::ToolCallDeltaNormalizer;

/// Text and reasoning held behind an open tool call are capped.
const MAX_POST_TOOL_CALL_BUFFER_BYTES: usize = 256_000;
const MISSING_FINISH_REASON_MESSAGE: &str = "Stream ended without finish_reason";
const INVALID_TOOL_CALL_MESSAGE: &str = "Provider returned an invalid tool call";

/// Why a stream failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamError {
    pub message: String,
}

impl StreamError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or_default()
}

/// Keeps encrypted provider reasoning attached to the first tool call with its id.
#[derive(Default)]
pub(crate) struct EncryptedReasoningTracker {
    /// Call id to the call's content index and the signature this tracker gave it.
    pub(crate) first_blocks: HashMap<String, (usize, Option<String>)>,
    pub(crate) pending_details: HashMap<String, String>,
}

/// Which open block the next delta extends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Current {
    Text(usize),
    Thinking(usize),
    ToolCall(usize),
}

/// Turns one response's chunks into contract events. Content indexes are fixed when a block
/// starts, so events keep naming a block after unusable tool calls are removed.
pub struct StreamReducer {
    emit_reasoning: bool,
    /// A reply given only as reasoning becomes the answer.
    pub(crate) promote_thinking_only: bool,
    /// The model sends tool-call arguments HTML-entity encoded.
    pub(crate) decode_argument_entities: bool,
    visible_detail_types: Vec<String>,
    model_id: String,
    pub(crate) output: AssistantMessage,
    /// Each block's content index as its events name it.
    pub(crate) indexes: Vec<usize>,
    events: Vec<AssistantMessageEvent>,
    /// Whether the chunk being reduced has produced an event.
    chunk_pushed_event: bool,
    pub(crate) current: Option<Current>,
    current_text_source: Option<TextSource>,
    open_text: Option<usize>,
    open_thinking: Option<usize>,
    finished: HashSet<usize>,
    /// Content after the first provisional call is published only after calls are validated.
    deferred_content_start: Option<usize>,
    pub(crate) tool_arguments: HashMap<usize, String>,
    pub(crate) tool_by_stream_index: HashMap<i64, usize>,
    pub(crate) tool_by_id: HashMap<String, usize>,
    pub(crate) encrypted: EncryptedReasoningTracker,
    normalizer: ToolCallDeltaNormalizer,
    partitioner: ReasoningTagPartitioner,
    /// DeepSeek's DSML markup is recovered and filtered out of visible text.
    dsml: Option<(DsmlRecoverer, DeepSeekTextFilter)>,
    /// Text and reasoning that arrived while a tool call was open, released after it.
    post_tool_deltas: Vec<ContentDelta>,
    post_tool_bytes: usize,
    flushing_post_tool_deltas: bool,
    finish_reason: Option<StopReason>,
    saw_native_tool_call: bool,
    saw_done: bool,
}

impl StreamReducer {
    /// A reducer for the response to `request`; the stream has started.
    pub fn new(model: &CompletionsModel, request: &CompletionsRequest) -> Self {
        let output = AssistantMessage {
            content: Vec::new(),
            api: OPENAI_COMPLETIONS_API.to_string(),
            provider: model.provider.clone(),
            model: model.id.clone(),
            response_model: None,
            response_id: None,
            provider_replay: None,
            turn_id: None,
            diagnostics: None,
            usage: Usage::default(),
            stop_reason: StopReason::Stop,
            end_turn: None,
            error_message: None,
            error_code: None,
            error_type: None,
            error_body: None,
            timestamp: now_millis(),
        };
        let mut reducer = Self {
            emit_reasoning: request.emit_reasoning,
            promote_thinking_only: request.promote_thinking_only_answer,
            decode_argument_entities: model.compat_str("toolCallArgumentsEncoding")
                == Some("html-entities"),
            visible_detail_types: request.compat.visible_reasoning_detail_types.clone(),
            model_id: model.id.clone(),
            output,
            indexes: Vec::new(),
            events: Vec::new(),
            chunk_pushed_event: false,
            current: None,
            current_text_source: None,
            open_text: None,
            open_thinking: None,
            finished: HashSet::new(),
            deferred_content_start: None,
            tool_arguments: HashMap::new(),
            tool_by_stream_index: HashMap::new(),
            tool_by_id: HashMap::new(),
            encrypted: EncryptedReasoningTracker::default(),
            normalizer: ToolCallDeltaNormalizer::default(),
            partitioner: ReasoningTagPartitioner::default(),
            dsml: (request.compat.thinking_format == "deepseek")
                .then(|| (DsmlRecoverer::default(), DeepSeekTextFilter::default())),
            post_tool_deltas: Vec::new(),
            post_tool_bytes: 0,
            flushing_post_tool_deltas: false,
            finish_reason: None,
            saw_native_tool_call: false,
            saw_done: false,
        };
        let partial = reducer.output.clone();
        reducer
            .events
            .push(AssistantMessageEvent::Start { partial });
        reducer
    }

    /// The events reduced so far.
    pub fn drain_events(&mut self) -> Vec<AssistantMessageEvent> {
        std::mem::take(&mut self.events)
    }

    /// The stream's `[DONE]` arrived: a clean end even without a finish reason.
    pub fn mark_done(&mut self) {
        self.saw_done = true;
    }

    pub(crate) fn partial(&self) -> AssistantMessage {
        self.output.clone()
    }

    pub(crate) fn push_event(&mut self, event: AssistantMessageEvent) {
        if self.deferred_content_start.is_some()
            && matches!(
                event,
                AssistantMessageEvent::TextStart { .. }
                    | AssistantMessageEvent::TextDelta { .. }
                    | AssistantMessageEvent::ThinkingStart { .. }
                    | AssistantMessageEvent::ThinkingDelta { .. }
            )
        {
            return;
        }
        self.chunk_pushed_event = true;
        self.events.push(event);
    }

    fn position(&self, index: usize) -> Option<usize> {
        self.indexes.iter().position(|known| *known == index)
    }

    pub(crate) fn push_block(&mut self, block: AssistantBlock) -> usize {
        let index = self.indexes.last().map_or(0, |last| last + 1);
        if matches!(block, AssistantBlock::ToolCall(_)) {
            self.deferred_content_start.get_or_insert(index);
        }
        self.output.content.push(block);
        self.indexes.push(index);
        index
    }

    pub(crate) fn finish_block(&mut self, index: usize) {
        if self
            .deferred_content_start
            .is_some_and(|start| index >= start)
        {
            return;
        }
        let Some(position) = self.position(index) else {
            return;
        };
        if !self.finished.insert(index) {
            return;
        }
        let event = match &self.output.content[position] {
            AssistantBlock::Text(text) => {
                self.open_text = None;
                AssistantMessageEvent::TextEnd {
                    content_index: index,
                    content: text.text.clone(),
                    partial: self.partial(),
                }
            }
            AssistantBlock::Thinking(thinking) => {
                self.open_thinking = None;
                AssistantMessageEvent::ThinkingEnd {
                    content_index: index,
                    content: thinking.thinking.clone(),
                    partial: self.partial(),
                }
            }
            AssistantBlock::ToolCall(call) => AssistantMessageEvent::ToolCallEnd {
                content_index: index,
                tool_call: call.clone(),
                partial: self.partial(),
            },
        };
        self.push_event(event);
    }

    /// End the preceding visible block before another block can take its streamed item ID.
    pub(crate) fn before_content_block(&mut self) {
        if let Some(thinking) = self.open_thinking {
            self.finish_block(thinking);
        }
        if let Some(text) = self.open_text {
            self.finish_block(text);
        }
    }

    /// JT records blocks at their end events. Replay deferred content one complete block at
    /// a time, in message order, after provisional calls have been accepted or rejected.
    pub(crate) fn finish_retained_blocks(&mut self) {
        let deferred_start = self.deferred_content_start.take();
        for position in 0..self.output.content.len() {
            let index = self.indexes[position];
            match self.output.content[position].clone() {
                AssistantBlock::ToolCall(_) if self.output.stop_reason != StopReason::ToolUse => {
                    continue;
                }
                AssistantBlock::Text(text)
                    if deferred_start.is_some_and(|start| index >= start) =>
                {
                    self.push_event(AssistantMessageEvent::TextStart {
                        content_index: index,
                        partial: self.partial(),
                    });
                    self.push_event(AssistantMessageEvent::TextDelta {
                        content_index: index,
                        delta: text.text,
                        partial: Some(self.partial()),
                    });
                }
                AssistantBlock::Thinking(thinking)
                    if deferred_start.is_some_and(|start| index >= start) =>
                {
                    self.push_event(AssistantMessageEvent::ThinkingStart {
                        content_index: index,
                        partial: self.partial(),
                    });
                    self.push_event(AssistantMessageEvent::ThinkingDelta {
                        content_index: index,
                        delta: thinking.thinking,
                        partial: Some(self.partial()),
                    });
                }
                _ => {}
            }
            self.finish_block(index);
        }
    }

    pub(crate) fn append_text_now(&mut self, text: &str, source: Option<TextSource>) {
        if matches!(self.current, Some(Current::Text(_))) && self.current_text_source != source {
            self.current = None;
        }
        let index = match self.current {
            Some(Current::Text(index)) => index,
            _ => {
                self.before_content_block();
                let index = self.push_block(AssistantBlock::Text(TextContent {
                    text: String::new(),
                    text_signature: None,
                }));
                self.current = Some(Current::Text(index));
                self.current_text_source = source;
                self.open_text = Some(index);
                let partial = self.partial();
                self.push_event(AssistantMessageEvent::TextStart {
                    content_index: index,
                    partial,
                });
                index
            }
        };
        if let Some(position) = self.position(index)
            && let AssistantBlock::Text(block) = &mut self.output.content[position]
        {
            block.text.push_str(text);
        }
        let partial = Some(self.partial());
        self.push_event(AssistantMessageEvent::TextDelta {
            content_index: index,
            delta: text.to_string(),
            partial,
        });
    }

    fn append_thinking_now(&mut self, signature: Option<String>, text: &str) {
        let index = match self.current {
            Some(Current::Thinking(index)) => index,
            _ => {
                self.before_content_block();
                let index = self.push_block(AssistantBlock::Thinking(ThinkingContent {
                    thinking: String::new(),
                    thinking_signature: signature.filter(|signature| !signature.is_empty()),
                    redacted: None,
                }));
                self.current = Some(Current::Thinking(index));
                self.open_thinking = Some(index);
                let partial = self.partial();
                self.push_event(AssistantMessageEvent::ThinkingStart {
                    content_index: index,
                    partial,
                });
                index
            }
        };
        if let Some(position) = self.position(index)
            && let AssistantBlock::Thinking(block) = &mut self.output.content[position]
        {
            block.thinking.push_str(text);
        }
        let partial = Some(self.partial());
        self.push_event(AssistantMessageEvent::ThinkingDelta {
            content_index: index,
            delta: text.to_string(),
            partial,
        });
    }

    /// Holds text or reasoning behind the open tool call, merging it with the last held piece
    /// of the same kind.
    fn queue_post_tool_delta(&mut self, next: ContentDelta) -> Result<(), StreamError> {
        let bytes = match &next {
            ContentDelta::Text { text, .. } | ContentDelta::Thinking { text, .. } => text.len(),
        };
        if self.post_tool_bytes + bytes > MAX_POST_TOOL_CALL_BUFFER_BYTES {
            return Err(StreamError::new(
                "Exceeded post-tool-call delta buffer limit",
            ));
        }
        self.post_tool_bytes += bytes;
        match (self.post_tool_deltas.last_mut(), next) {
            (
                Some(ContentDelta::Text { text, source }),
                ContentDelta::Text {
                    text: next_text,
                    source: next_source,
                },
            ) if *source == next_source => text.push_str(&next_text),
            (
                Some(ContentDelta::Thinking { text, signature }),
                ContentDelta::Thinking {
                    text: next_text,
                    signature: next_signature,
                },
            ) if *signature == next_signature => text.push_str(&next_text),
            (_, next) => self.post_tool_deltas.push(next),
        }
        Ok(())
    }

    /// Releases what was held behind a tool call once no tool call is open.
    pub(crate) fn flush_post_tool_deltas(&mut self) {
        if self.flushing_post_tool_deltas
            || matches!(self.current, Some(Current::ToolCall(_)))
            || self.post_tool_deltas.is_empty()
        {
            return;
        }
        self.flushing_post_tool_deltas = true;
        self.post_tool_bytes = 0;
        for delta in std::mem::take(&mut self.post_tool_deltas) {
            match delta {
                ContentDelta::Text { text, source } => self.append_text_now(&text, source),
                ContentDelta::Thinking { signature, text } if self.emit_reasoning => {
                    self.append_thinking_now(signature, &text);
                }
                ContentDelta::Thinking { .. } => {}
            }
        }
        self.flushing_post_tool_deltas = false;
    }

    fn append_text(&mut self, text: &str, source: Option<TextSource>) {
        self.flush_post_tool_deltas();
        self.append_text_now(text, source);
    }

    fn append_thinking(&mut self, signature: Option<String>, text: &str) {
        self.flush_post_tool_deltas();
        self.append_thinking_now(signature, text);
    }

    fn in_tool_call(&self) -> bool {
        matches!(self.current, Some(Current::ToolCall(_)))
    }

    fn append_reasoning_deltas(&mut self, deltas: Vec<ContentDelta>) -> Result<(), StreamError> {
        for delta in deltas {
            if matches!(delta, ContentDelta::Thinking { .. }) && !self.emit_reasoning {
                continue;
            }
            if self.in_tool_call() {
                self.queue_post_tool_delta(delta)?;
                continue;
            }
            match delta {
                ContentDelta::Text { text, source } => self.append_text(&text, source),
                ContentDelta::Thinking { signature, text } => {
                    self.append_thinking(signature, &text)
                }
            }
        }
        Ok(())
    }

    fn append_visible_text(&mut self, text: &str) -> Result<(), StreamError> {
        if text.is_empty() {
            return Ok(());
        }
        if self.in_tool_call() {
            return self.queue_post_tool_delta(ContentDelta::Text {
                text: text.to_string(),
                source: None,
            });
        }
        self.append_text(text, None);
        Ok(())
    }

    /// Visible text after DSML recovery: recovered tool calls, and text with any other DSML
    /// filtered out.
    fn append_recovered_parts(&mut self, parts: Vec<RecoveredPart>) -> Result<(), StreamError> {
        for part in parts {
            match part {
                RecoveredPart::ToolCall { name, arguments } => {
                    self.append_recovered_tool_call(name, arguments);
                }
                RecoveredPart::Text(text) => {
                    let filtered = match &mut self.dsml {
                        Some((_, filter)) => filter.push(&text),
                        None => vec![text],
                    };
                    for text in filtered {
                        self.append_visible_text(&text)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Visible text from the tag partitioner; tagged reasoning is not shown.
    fn append_partitioned(&mut self, deltas: Vec<TagDelta>) -> Result<(), StreamError> {
        for delta in deltas {
            if let TagDelta::Text(text) = delta {
                let parts = match &mut self.dsml {
                    Some((recoverer, _)) => recoverer.push(&text)?,
                    None => vec![RecoveredPart::Text(text)],
                };
                self.append_recovered_parts(parts)?;
            }
        }
        Ok(())
    }

    fn flush_partitioner(&mut self) -> Result<(), StreamError> {
        let deltas = self.partitioner.flush();
        self.append_partitioned(deltas)
    }

    /// Resumed reasoning ends the visible text before it.
    fn seal_text_before_reasoning(&mut self) -> Result<(), StreamError> {
        let in_text = matches!(self.current, Some(Current::Text(_)));
        if !in_text && !self.partitioner.has_pending() {
            return Ok(());
        }
        self.flush_partitioner()?;
        if matches!(self.current, Some(Current::Text(_))) {
            self.current = None;
            self.current_text_source = None;
        }
        Ok(())
    }

    fn begin_reasoning(
        &mut self,
        has_following_visible_text: bool,
        force_strict: bool,
    ) -> Result<(), StreamError> {
        if force_strict || self.partitioner.has_pending() {
            self.partitioner.mark_strict();
        }
        // Following text finishes syntax the partitioner already holds.
        if !has_following_visible_text || !self.partitioner.has_pending_syntax() {
            self.seal_text_before_reasoning()?;
        }
        Ok(())
    }

    /// Hidden reasoning still shows as an empty reasoning delta, so the turn is seen working.
    fn signal_reasoning_activity(&mut self, reasoning_tokens: bool) {
        if !reasoning_tokens || self.chunk_pushed_event || !self.emit_reasoning {
            return;
        }
        let latest_is_visible = matches!(
            self.output.content.last(),
            Some(AssistantBlock::Text(_) | AssistantBlock::ToolCall(_))
        );
        if matches!(self.current, Some(Current::Text(_) | Current::ToolCall(_)))
            || latest_is_visible
        {
            return;
        }
        self.append_thinking(None, "");
    }

    /// Reduces one parsed chunk.
    pub fn push(&mut self, chunk: &Value) -> Result<(), StreamError> {
        self.chunk_pushed_event = false;
        let Some(chunk) = chunk.as_object() else {
            return Ok(());
        };
        if self.output.response_id.is_none()
            && let Some(id) = chunk
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        {
            self.output.response_id = Some(id.to_string());
        }
        // A routed or aliased response names the model that answered.
        if self.output.response_model.is_none()
            && let Some(model) = chunk
                .get("model")
                .and_then(Value::as_str)
                .filter(|model| !model.is_empty() && *model != self.model_id)
        {
            self.output.response_model = Some(model.to_string());
        }
        let mut reasoning_tokens = false;
        if let Some(Value::Object(usage)) = chunk.get("usage") {
            self.output.usage = parse_usage(usage);
            reasoning_tokens = has_reasoning_tokens(usage);
        }
        let Some(choice) = chunk
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(Value::as_object)
        else {
            self.signal_reasoning_activity(reasoning_tokens);
            return Ok(());
        };
        // Some compatible providers attach usage to the choice.
        if !matches!(chunk.get("usage"), Some(Value::Object(_)))
            && let Some(Value::Object(usage)) = choice.get("usage")
        {
            self.output.usage = parse_usage(usage);
            reasoning_tokens = has_reasoning_tokens(usage);
        }
        let finish_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty());
        if let Some(reason) = finish_reason {
            let (stop_reason, error_message) = map_stop_reason(reason);
            self.output.stop_reason = stop_reason;
            self.finish_reason = Some(stop_reason);
            if error_message.is_some() {
                self.output.error_message = error_message;
            }
        }
        // Some compatible providers stream a complete message in place of a delta.
        let Some(raw_delta) = choice
            .get("delta")
            .filter(|delta| !delta.is_null())
            .or_else(|| choice.get("message"))
            .and_then(Value::as_object)
        else {
            self.signal_reasoning_activity(reasoning_tokens);
            return Ok(());
        };
        for normalized in self.normalizer.normalize(raw_delta, finish_reason)? {
            self.apply_delta(normalized)?;
        }
        self.flush_post_tool_deltas();
        self.signal_reasoning_activity(reasoning_tokens);
        Ok(())
    }

    fn apply_delta(&mut self, normalized: NormalizedDelta) -> Result<(), StreamError> {
        let delta = &normalized.delta;
        let batch = read_reasoning_batch(delta, &self.visible_detail_types);
        let content = read_content_deltas(
            delta.get("content"),
            delta.get("refusal"),
            &batch.mirrored_thinking,
        );
        let last_visible_text = content
            .iter()
            .rposition(|delta| matches!(delta, ContentDelta::Text { .. }));
        let same_chunk_visible_text = batch.has_visible_text || last_visible_text.is_some();
        let has_thinking = batch.has_thinking;
        let mut reasoning_deltas = Some(batch.deltas);
        if has_thinking {
            self.begin_reasoning(same_chunk_visible_text, true)?;
            self.append_reasoning_deltas(reasoning_deltas.take().unwrap_or_default())?;
        }
        for (position, content_delta) in content.into_iter().enumerate() {
            match content_delta {
                ContentDelta::Text { text, .. } => {
                    let routed = if has_thinking {
                        self.partitioner.push(&text)
                    } else {
                        self.partitioner.push_visible(&text)
                    };
                    self.append_partitioned(routed)?;
                }
                ContentDelta::Thinking { signature, text } => {
                    let has_later_visible_text =
                        last_visible_text.is_some_and(|last| position < last);
                    self.begin_reasoning(has_later_visible_text, false)?;
                    if self.emit_reasoning {
                        if self.in_tool_call() {
                            self.queue_post_tool_delta(ContentDelta::Thinking { signature, text })?;
                        } else {
                            self.append_thinking(signature, &text);
                        }
                    }
                }
            }
        }
        if let Some(deltas) = reasoning_deltas {
            self.append_reasoning_deltas(deltas)?;
        }
        if !normalized.tool_calls.is_empty() {
            self.saw_native_tool_call = true;
            self.flush_partitioner()?;
            for call in &normalized.tool_calls {
                self.apply_tool_call_delta(call);
            }
        }
        self.consume_reasoning_details(delta.get("reasoning_details"));
        Ok(())
    }

    /// Ends a completed stream.
    pub fn finish(&mut self) -> Result<(), StreamError> {
        // Without a finish reason, only the stream's `[DONE]` marks a clean end.
        if self.finish_reason.is_none() && !self.saw_done {
            return Err(StreamError::new(MISSING_FINISH_REASON_MESSAGE));
        }
        self.flush_partitioner()?;
        if let Some((recoverer, _)) = &mut self.dsml {
            let parts = recoverer.flush()?;
            self.append_recovered_parts(parts)?;
        }
        if let Some((_, filter)) = &mut self.dsml {
            for text in filter.flush() {
                self.append_visible_text(&text)?;
            }
        }
        self.current = None;
        self.flush_post_tool_deltas();
        // Only an explicit stop or a clean `[DONE]` after native calls promotes silent calls.
        let allow_silent_promotion = self.finish_reason == Some(StopReason::Stop)
            || (self.saw_native_tool_call && self.saw_done);
        self.finalize_tool_calls(allow_silent_promotion);
        if matches!(
            self.output.stop_reason,
            StopReason::Error | StopReason::Aborted
        ) {
            let message = self
                .output
                .error_message
                .clone()
                .unwrap_or_else(|| INVALID_TOOL_CALL_MESSAGE.to_string());
            return Err(StreamError::new(message));
        }
        self.finish_retained_blocks();
        self.promote_thinking_only_answer();
        let reason = match self.output.stop_reason {
            StopReason::Length => DoneReason::Length,
            StopReason::ToolUse => DoneReason::ToolUse,
            _ => DoneReason::Stop,
        };
        let message = self.partial();
        self.push_event(AssistantMessageEvent::Done { reason, message });
        Ok(())
    }

    /// Ends a failed stream: open text and reasoning end, and tool calls never run.
    pub fn fail(&mut self, error: StreamError, aborted: bool) {
        self.output.stop_reason = if aborted {
            StopReason::Aborted
        } else {
            StopReason::Error
        };
        self.output.error_message = Some(error.message);
        self.remove_tool_calls();
        let error = self.partial();
        self.push_event(AssistantMessageEvent::Error {
            reason: if aborted {
                ErrorReason::Aborted
            } else {
                ErrorReason::Error
            },
            error,
        });
    }
}

/// Whether a usage report counts reasoning tokens: the model is reasoning out of sight.
fn has_reasoning_tokens(usage: &Map<String, Value>) -> bool {
    usage
        .get("completion_tokens_details")
        .and_then(|details| details.get("reasoning_tokens"))
        .and_then(Value::as_f64)
        .is_some_and(|tokens| tokens.is_finite() && tokens > 0.0)
}

/// Reduces a complete list of chunks, for tests and replayed streams.
pub fn reduce_stream(
    model: &CompletionsModel,
    request: &CompletionsRequest,
    chunks: impl IntoIterator<Item = Value>,
) -> Vec<AssistantMessageEvent> {
    let mut reducer = StreamReducer::new(model, request);
    let result = chunks
        .into_iter()
        .try_for_each(|chunk| reducer.push(&chunk))
        .and_then(|()| reducer.finish());
    if let Err(error) = result {
        reducer.fail(error, false);
    }
    reducer.drain_events()
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
