//! JT's prompt as the brain contract's context, and a finished contract reply as JT's entries,
//! for brain adapters that speak the contract (Anthropic Messages).
//!
//! The prompt's entries arrive already fenced for the reader (`replay_guard`); the transcript
//! transform then decides, per model, which reasoning the target reads.

use std::collections::HashSet;

use codex_history::entry::AgentContent;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::EntryOrigin;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use codex_history::entry::ProviderState;
use codex_history::entry::ThinkingEntry;
use codex_history::entry::ToolCallEntry;
use codex_history::entry::ToolKind;
use codex_history::entry::ToolOutput;
use codex_history::entry::ToolOutputBlock;
use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::AssistantMessage;
use codex_protocol::conversation::ImageContent;
use codex_protocol::conversation::InputBlock;
use codex_protocol::conversation::Message;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::TextContent;
use codex_protocol::conversation::ThinkingContent;
use codex_protocol::conversation::Tool;
use codex_protocol::conversation::ToolCall;
use codex_protocol::conversation::ToolResultMessage;
use codex_protocol::conversation::Usage;
use codex_protocol::conversation::UserContent;
use codex_protocol::conversation::UserMessage;
use codex_tools::NamespaceTool;
use codex_tools::ToolSpec;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// A contract thinking block's signature, kept as provider state of the entry's origin.
pub(crate) const THINKING_SIGNATURE: &str = "thinking_signature";
const THOUGHT_SIGNATURE: &str = "thought_signature";
const TEXT_SIGNATURE: &str = "text_signature";
/// The argument a freeform tool's raw input travels in.
const FREEFORM_INPUT: &str = "input";
const IMAGE_NOT_INLINE_TEXT: &str = "(image omitted: not available inline)";
const AUDIO_OMITTED_TEXT: &str = "(audio omitted: model does not support audio)";

/// The prompt's tools as contract tools, with the names of those that take free text.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ContractTools {
    pub(crate) tools: Vec<Tool>,
    pub(crate) freeform: HashSet<String>,
    /// Whether the prompt offers web search, which a provider runs with its own search.
    pub(crate) web_search: bool,
}

/// Function and freeform tools as the contract's function tools; a freeform tool takes its raw
/// input in an `input` string, as voice offers it. Namespaced, deferred, hosted and search tools
/// are not offered without namespace and hosted-tool support.
pub(crate) fn contract_tools(specs: &[ToolSpec]) -> ContractTools {
    let mut contract = ContractTools::default();
    for spec in specs {
        match spec {
            ToolSpec::Function(tool) if !tool.deferred => contract.tools.push(Tool {
                name: tool.name.clone(),
                description: tool.description.clone(),
                parameters: serde_json::to_value(&tool.parameters).unwrap_or_else(|_| json!({})),
            }),
            ToolSpec::Freeform(tool) if !tool.deferred => {
                contract.freeform.insert(tool.name.clone());
                contract.tools.push(freeform_tool(
                    &tool.name,
                    &tool.description,
                    &tool.grammar.syntax,
                    &tool.grammar.definition,
                ));
            }
            ToolSpec::WebSearch(_) => contract.web_search = true,
            ToolSpec::Function(_)
            | ToolSpec::Freeform(_)
            | ToolSpec::Namespace(_)
            | ToolSpec::ToolSearch { .. } => {}
        }
    }
    contract
}

/// A tool's size as the contract carries it; a namespace's tools are counted one by one, as a
/// provider without namespaces receives them.
pub(crate) fn contract_tool_spec_bytes(spec: &ToolSpec) -> Result<usize, serde_json::Error> {
    let specs = match spec {
        ToolSpec::Namespace(namespace) => namespace
            .tools
            .iter()
            .map(|tool| match tool {
                NamespaceTool::Function(tool) => ToolSpec::Function(tool.clone()),
                NamespaceTool::Freeform(tool) => ToolSpec::Freeform(tool.clone()),
            })
            .collect(),
        spec => vec![spec.clone()],
    };
    contract_tools(&specs)
        .tools
        .iter()
        .map(|tool| serde_json::to_vec(tool).map(|bytes| bytes.len()))
        .sum()
}

fn freeform_tool(name: &str, description: &str, syntax: &str, definition: &str) -> Tool {
    Tool {
        name: name.to_string(),
        description: format!(
            "{description}\nPut the raw tool input in the `{FREEFORM_INPUT}` string."
        ),
        parameters: json!({
            "type": "object",
            "properties": {
                FREEFORM_INPUT: {
                    "type": "string",
                    "description": format!("The input, written in this {syntax} grammar:\n{definition}"),
                },
            },
            "required": [FREEFORM_INPUT],
            "additionalProperties": false,
        }),
    }
}

/// A `data:` URL's media type and base64 payload.
fn data_url_image(url: &str) -> Option<ImageContent> {
    let (header, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mime_type = header.strip_suffix(";base64")?;
    Some(ImageContent {
        data: data.to_string(),
        mime_type: mime_type.to_string(),
    })
}

fn text_block(text: impl Into<String>) -> InputBlock {
    InputBlock::Text(TextContent {
        text: text.into(),
        text_signature: None,
    })
}

fn image_block(url: &str) -> InputBlock {
    data_url_image(url).map_or_else(|| text_block(IMAGE_NOT_INLINE_TEXT), InputBlock::Image)
}

fn input_blocks(content: &[EntryContent]) -> Vec<InputBlock> {
    content
        .iter()
        .map(|content| match content {
            EntryContent::Text { text } => text_block(text.clone()),
            EntryContent::Image { url, .. } => image_block(url),
            EntryContent::Audio { .. } => text_block(AUDIO_OMITTED_TEXT),
        })
        .collect()
}

fn user_message(content: Vec<InputBlock>) -> Message {
    Message::User(UserMessage {
        content: UserContent::Blocks(content),
        timestamp: 0,
        runtime_context_carrier: None,
        runtime_context_carrier_retained: None,
    })
}

fn tool_result_blocks(output: &ToolOutput) -> Vec<InputBlock> {
    match output {
        ToolOutput::Text(text) => vec![text_block(text.clone())],
        ToolOutput::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                ToolOutputBlock::Text { text } => Some(text_block(text.clone())),
                ToolOutputBlock::Image { url, .. } => Some(image_block(url)),
                ToolOutputBlock::Audio { .. } => Some(text_block(AUDIO_OMITTED_TEXT)),
                ToolOutputBlock::ProviderState(_) => None,
            })
            .collect(),
    }
}

/// A recorded call's arguments as the object the contract carries: a freeform tool's raw input
/// in its `input` string; JSON arguments that are not an object become empty.
fn call_arguments(call: &ToolCallEntry) -> Map<String, Value> {
    match call.kind {
        ToolKind::Freeform => Map::from_iter([(
            FREEFORM_INPUT.to_string(),
            Value::String(call.arguments.clone()),
        )]),
        ToolKind::Function | ToolKind::Search => match serde_json::from_str(&call.arguments) {
            Ok(Value::Object(arguments)) => arguments,
            _ => Map::new(),
        },
    }
}

/// The model's output blocks an entry holds, when it is model output.
fn assistant_blocks(body: &EntryBody) -> Option<Vec<AssistantBlock>> {
    let text = |text: &str| {
        AssistantBlock::Text(TextContent {
            text: text.to_string(),
            text_signature: None,
        })
    };
    Some(match body {
        EntryBody::Message(MessageEntry {
            role: MessageRole::Assistant,
            content,
            signature,
            ..
        }) => content
            .iter()
            .filter_map(|block| match block {
                EntryContent::Text { text: body } => Some(AssistantBlock::Text(TextContent {
                    text: body.clone(),
                    text_signature: signature
                        .as_ref()
                        .filter(|signature| content.len() == 1 && signature.kind == TEXT_SIGNATURE)
                        .map(|signature| signature.data.clone()),
                })),
                EntryContent::Image { .. } | EntryContent::Audio { .. } => None,
            })
            .collect(),
        EntryBody::Thinking(ThinkingEntry {
            text,
            signature,
            redacted,
        }) => vec![AssistantBlock::Thinking(ThinkingContent {
            thinking: text.clone(),
            thinking_signature: signature
                .as_ref()
                .filter(|signature| signature.kind == THINKING_SIGNATURE)
                .map(|signature| signature.data.clone()),
            redacted: redacted.then_some(true),
        })],
        EntryBody::ToolCall(call) => vec![AssistantBlock::ToolCall(ToolCall {
            is_async: false,
            id: call.call_id.clone().unwrap_or_default(),
            name: call.name.clone(),
            arguments: call_arguments(call),
            thought_signature: call
                .thought_signature
                .as_ref()
                .filter(|signature| signature.kind == THOUGHT_SIGNATURE)
                .map(|signature| signature.data.clone()),
            execution_mode: None,
        })],
        EntryBody::AgentMessage(agent) => {
            let carried = agent.carried_as_message.as_ref()?;
            vec![text(&carried.text)]
        }
        EntryBody::HostedTool(hosted) => {
            hosted.summary.iter().map(|summary| text(summary)).collect()
        }
        _ => return None,
    })
}

fn assistant_message(origin: &EntryOrigin) -> AssistantMessage {
    AssistantMessage {
        content: Vec::new(),
        api: origin.api.clone(),
        provider: origin.provider.clone(),
        model: origin.model.clone(),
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
        timestamp: 0,
    }
}

/// The prompt's entries as contract messages. Consecutive model output of one origin is one
/// assistant message labelled with that origin's provider, API and model; instructions,
/// context and other agents' messages reach the model as user text.
pub(crate) fn contract_messages(entries: &[ConversationEntry]) -> Vec<Message> {
    let mut messages: Vec<Message> = Vec::new();
    for entry in entries {
        if let Some(blocks) = assistant_blocks(&entry.body) {
            if blocks.is_empty() {
                continue;
            }
            let continues = matches!(
                messages.last(),
                Some(Message::Assistant(message))
                    if message.provider == entry.origin.provider
                        && message.api == entry.origin.api
                        && message.model == entry.origin.model
            );
            if !continues {
                messages.push(Message::Assistant(assistant_message(&entry.origin)));
            }
            if let Some(Message::Assistant(message)) = messages.last_mut() {
                if blocks
                    .iter()
                    .any(|block| matches!(block, AssistantBlock::ToolCall(_)))
                {
                    message.stop_reason = StopReason::ToolUse;
                }
                message.content.extend(blocks);
            }
            continue;
        }
        match &entry.body {
            EntryBody::Message(MessageEntry { content, .. })
            | EntryBody::Context(codex_history::entry::ContextEntry { content }) => {
                messages.push(user_message(input_blocks(content)));
            }
            EntryBody::AgentMessage(agent) => {
                let text = agent
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        AgentContent::Text { text } => Some(text.as_str()),
                        AgentContent::ProviderState(_) => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    messages.push(user_message(vec![text_block(text)]));
                }
            }
            EntryBody::ToolResult(result) => {
                messages.push(Message::ToolResult(ToolResultMessage {
                    tool_call_id: result.call_id.clone().unwrap_or_default(),
                    tool_name: result.name.clone().unwrap_or_default(),
                    content: tool_result_blocks(&result.output),
                    details: None,
                    is_error: result.success == Some(false),
                    timestamp: 0,
                }));
            }
            EntryBody::Compaction(compaction) => {
                if let Some(summary) = &compaction.summary {
                    messages.push(user_message(vec![text_block(summary.clone())]));
                }
            }
            // Provider records and configuration changes have nothing a contract model reads.
            _ => {}
        }
    }
    messages
}

/// A finished contract reply as JT's entries: text, thinking with its signature as provider
/// state, and tool calls with their recorded input (a freeform tool's raw input).
pub(crate) fn reply_entries(
    message: &AssistantMessage,
    freeform: &HashSet<String>,
) -> Vec<NewEntry> {
    message
        .content
        .iter()
        .map(|block| match block {
            AssistantBlock::Text(text) => EntryBody::Message(MessageEntry {
                role: MessageRole::Assistant,
                content: vec![EntryContent::Text {
                    text: text.text.clone(),
                }],
                phase: None,
                signature: text.text_signature.as_ref().map(|data| ProviderState {
                    kind: TEXT_SIGNATURE.to_string(),
                    data: data.clone(),
                }),
            }),
            AssistantBlock::Thinking(thinking) => EntryBody::Thinking(ThinkingEntry {
                text: thinking.thinking.clone(),
                signature: thinking
                    .thinking_signature
                    .as_ref()
                    .filter(|signature| !signature.is_empty())
                    .map(|signature| ProviderState {
                        kind: THINKING_SIGNATURE.to_string(),
                        data: signature.clone(),
                    }),
                redacted: thinking.redacted == Some(true),
            }),
            AssistantBlock::ToolCall(call) => {
                let freeform_input = freeform
                    .contains(&call.name)
                    .then(|| call.arguments.get(FREEFORM_INPUT).and_then(Value::as_str))
                    .flatten();
                EntryBody::ToolCall(ToolCallEntry {
                    kind: if freeform_input.is_some() {
                        ToolKind::Freeform
                    } else {
                        ToolKind::Function
                    },
                    call_id: Some(call.id.clone()),
                    name: call.name.clone(),
                    namespace: None,
                    arguments: freeform_input.map_or_else(
                        || Value::Object(call.arguments.clone()).to_string(),
                        str::to_string,
                    ),
                    encrypted_arguments: None,
                    thought_signature: call.thought_signature.as_ref().map(|data| ProviderState {
                        kind: THOUGHT_SIGNATURE.to_string(),
                        data: data.clone(),
                    }),
                })
            }
        })
        .map(NewEntry::new)
        .collect()
}

#[cfg(test)]
#[path = "contract_bridge_tests.rs"]
mod tests;
