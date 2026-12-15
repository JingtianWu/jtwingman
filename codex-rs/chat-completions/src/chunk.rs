//! Readers for one Chat Completions chunk: its reasoning, content, usage and finish reason.

use codex_protocol::conversation::ContextUsage;
use codex_protocol::conversation::CostOrigin;
use codex_protocol::conversation::StopReason;
use codex_protocol::conversation::Usage;
use serde_json::Map;
use serde_json::Value;

const REASONING_FIELDS: [&str; 3] = ["reasoning_content", "reasoning", "reasoning_text"];

/// Where visible text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextSource {
    ReasoningDetail,
    Refusal,
}

/// One piece of a chunk's reasoning or content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContentDelta {
    Thinking {
        signature: Option<String>,
        text: String,
    },
    Text {
        text: String,
        source: Option<TextSource>,
    },
}

#[derive(Debug, Default)]
pub(crate) struct ReasoningBatch {
    pub(crate) deltas: Vec<ContentDelta>,
    pub(crate) mirrored_thinking: Vec<String>,
    pub(crate) has_thinking: bool,
    pub(crate) has_visible_text: bool,
}

impl ReasoningBatch {
    fn append(&mut self, next: ContentDelta) {
        match &next {
            ContentDelta::Thinking { .. } => self.has_thinking = true,
            ContentDelta::Text { .. } => self.has_visible_text = true,
        }
        match (self.deltas.last_mut(), next) {
            (
                Some(ContentDelta::Thinking { signature, text }),
                ContentDelta::Thinking {
                    signature: next_signature,
                    text: next_text,
                },
            ) if *signature == next_signature => {
                text.push_str(&next_text);
                if let Some(mirrored) = self.mirrored_thinking.last_mut() {
                    mirrored.push_str(&next_text);
                }
            }
            (
                Some(ContentDelta::Text { text, .. }),
                ContentDelta::Text {
                    text: next_text, ..
                },
            ) => {
                text.push_str(&next_text);
            }
            (_, next) => {
                if let ContentDelta::Thinking { text, .. } = &next {
                    self.mirrored_thinking.push(text.clone());
                }
                self.deltas.push(next);
            }
        }
    }
}

/// A chunk's reasoning: `reasoning_details` text, else the first reasoning field. Detail types
/// the endpoint marks visible are output text.
pub(crate) fn read_reasoning_batch(
    delta: &Map<String, Value>,
    visible_types: &[String],
) -> ReasoningBatch {
    let mut batch = ReasoningBatch::default();
    let mut used_details = false;
    if let Some(Value::Array(details)) = delta.get("reasoning_details") {
        for detail in details.iter().filter_map(Value::as_object) {
            let Some(text) = detail
                .get("text")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            else {
                continue;
            };
            let kind = detail.get("type").and_then(Value::as_str);
            if kind == Some("reasoning.text") {
                used_details = true;
                batch.append(ContentDelta::Thinking {
                    signature: Some("reasoning_details".to_string()),
                    text: text.to_string(),
                });
            } else if kind.is_some_and(|kind| visible_types.iter().any(|known| known == kind)) {
                batch.append(ContentDelta::Text {
                    text: text.to_string(),
                    source: Some(TextSource::ReasoningDetail),
                });
            }
        }
    }
    if !used_details
        && let Some((field, text)) = REASONING_FIELDS.iter().find_map(|field| {
            delta
                .get(*field)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(|text| (*field, text))
        })
    {
        batch.append(ContentDelta::Thinking {
            signature: Some(field.to_string()),
            text: text.to_string(),
        });
    }
    batch
}

/// Text in a typed content part, which compatible providers nest in several ways.
fn extract_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items.iter().map(|item| extract_text(Some(item))).collect(),
        Some(Value::Object(object)) => extract_text(
            ["text", "content", "thinking", "refusal"]
                .iter()
                .find_map(|key| object.get(*key).filter(|value| !value.is_null())),
        ),
        _ => String::new(),
    }
}

fn read_content_part_deltas(content: Option<&Value>) -> Vec<ContentDelta> {
    match content {
        Some(Value::String(text)) if !text.is_empty() => vec![ContentDelta::Text {
            text: text.clone(),
            source: None,
        }],
        Some(Value::Array(parts)) => parts
            .iter()
            .flat_map(|part| read_content_part_deltas(Some(part)))
            .collect(),
        Some(Value::Object(part)) => {
            let kind = part
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_lowercase();
            let text = extract_text(
                ["text", "content", "thinking", "refusal"]
                    .iter()
                    .find_map(|key| part.get(*key).filter(|value| !value.is_null())),
            );
            if text.is_empty() {
                return Vec::new();
            }
            // Content parts carry no replay field, so their thinking has no signature.
            if kind.contains("thinking") || kind.contains("reasoning") {
                vec![ContentDelta::Thinking {
                    signature: None,
                    text,
                }]
            } else if kind == "refusal" {
                vec![ContentDelta::Text {
                    text,
                    source: Some(TextSource::Refusal),
                }]
            } else if kind == "text" || kind == "output_text" || kind.ends_with(".output_text") {
                vec![ContentDelta::Text { text, source: None }]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

/// A chunk's content, without thinking parts that mirror its reasoning field and without a
/// top-level refusal that repeats a refusal part.
pub(crate) fn read_content_deltas(
    content: Option<&Value>,
    refusal: Option<&Value>,
    mirrored_thinking: &[String],
) -> Vec<ContentDelta> {
    let mut deltas = read_content_part_deltas(content);
    if !mirrored_thinking.is_empty() {
        let structured: Vec<&str> = deltas
            .iter()
            .filter_map(|delta| match delta {
                ContentDelta::Thinking { text, .. } => Some(text.as_str()),
                ContentDelta::Text { .. } => None,
            })
            .collect();
        let mirrors_combined =
            structured.len() > 1 && mirrored_thinking.contains(&structured.concat());
        deltas.retain(|delta| match delta {
            ContentDelta::Thinking { text, .. } => {
                !mirrors_combined && !mirrored_thinking.contains(text)
            }
            ContentDelta::Text { .. } => true,
        });
    }
    let Some(refusal) = refusal
        .and_then(Value::as_str)
        .filter(|refusal| !refusal.is_empty())
    else {
        return deltas;
    };
    let refusals: Vec<&str> = deltas
        .iter()
        .filter_map(|delta| match delta {
            ContentDelta::Text {
                text,
                source: Some(TextSource::Refusal),
            } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if refusals.contains(&refusal) || (refusals.len() > 1 && refusals.concat() == refusal) {
        return deltas;
    }
    deltas.push(ContentDelta::Text {
        text: refusal.to_string(),
        source: Some(TextSource::Refusal),
    });
    deltas
}

fn number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn tokens(value: f64) -> u64 {
    // Token counts are whole and non-negative; the cast saturates.
    value.max(0.0) as u64
}

/// The chunk's usage with cache reads and writes split out of the prompt count.
pub(crate) fn parse_usage(raw: &Map<String, Value>) -> Usage {
    let details = raw.get("prompt_tokens_details");
    let detail = |key: &str| number(details.and_then(|details| details.get(key)));
    let cache_read = detail("cached_tokens")
        .or_else(|| number(raw.get("prompt_cache_hit_tokens")))
        .unwrap_or(0.0);
    let cache_write = detail("cache_write_tokens")
        .or_else(|| detail("cache_creation_input_tokens"))
        .or_else(|| number(raw.get("cache_creation_input_tokens")))
        .unwrap_or(0.0);
    let prompt = number(raw.get("prompt_tokens"));
    let completion = number(raw.get("completion_tokens"));
    let total = number(raw.get("total_tokens"));
    let input = tokens(prompt.unwrap_or(0.0) - cache_read - cache_write);
    let output = tokens(completion.unwrap_or(0.0));
    let (cache_read_tokens, cache_write_tokens) = (tokens(cache_read), tokens(cache_write));
    let sum = input + output + cache_read_tokens + cache_write_tokens;
    let context_usage = match (prompt, completion, total) {
        (Some(prompt), Some(completion), Some(total))
            if prompt >= 0.0
                && completion >= 0.0
                && total >= 0.0
                && cache_read >= 0.0
                && cache_write >= 0.0
                && prompt >= cache_read + cache_write
                && total >= prompt + completion =>
        {
            ContextUsage::Available {
                prompt_tokens: tokens(prompt),
                total_tokens: sum.max(tokens(total)),
            }
        }
        _ => ContextUsage::Unavailable,
    };
    let mut usage = Usage {
        input,
        output,
        cache_read: cache_read_tokens,
        cache_write: cache_write_tokens,
        context_usage: Some(context_usage),
        total_tokens: sum,
        ..Usage::default()
    };
    // A provider-billed total replaces the catalog estimate.
    if let Some(cost) = number(raw.get("cost")).filter(|cost| *cost >= 0.0) {
        usage.cost.total = cost;
        usage.cost.total_origin = Some(CostOrigin::ProviderBilled);
    }
    usage
}

/// A finish reason as the contract's stop reason, with the error a refused finish carries.
pub(crate) fn map_stop_reason(reason: &str) -> (StopReason, Option<String>) {
    match reason {
        "stop" | "end" => (StopReason::Stop, None),
        "length" => (StopReason::Length, None),
        "function_call" | "tool_calls" | "tool_call" => (StopReason::ToolUse, None),
        _ => (
            StopReason::Error,
            Some(format!("Provider finish_reason: {reason}")),
        ),
    }
}
