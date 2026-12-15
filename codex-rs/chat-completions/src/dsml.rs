//! DeepSeek's DSML tool markup in visible text: tool calls written as markup become tool calls, and
//! any other DSML block is kept out of the visible text. The buffered block is scanned again as
//! each chunk arrives.

use serde_json::Map;
use serde_json::Value;

use crate::stream::StreamError;

/// The single-bar forms and the doubled full-width form providers emit.
const MARKERS: [&str; 3] = ["|DSML|", "｜DSML｜", "｜｜DSML｜｜"];
const TOOL_KINDS: [&str; 3] = ["tool_calls", "tool_call", "function_calls"];
const FILTERED_KINDS: [&str; 4] = [
    "tool_use_error",
    "tool_calls",
    "tool_call",
    "function_calls",
];
/// The shared Chat tool-argument and post-tool-call buffer limit.
const MAX_RECOVERY_BUFFER_BYTES: usize = 256_000;

/// A piece of visible text after DSML recovery.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RecoveredPart {
    Text(String),
    ToolCall {
        name: String,
        arguments: Map<String, Value>,
    },
}

fn open_tokens(kinds: &[&str]) -> Vec<String> {
    MARKERS
        .iter()
        .flat_map(|marker| kinds.iter().map(move |kind| format!("<{marker}{kind}>")))
        .collect()
}

/// The earliest of `tokens` in `text` at or after `from`.
fn find_earliest(text: &str, tokens: &[String], from: usize) -> Option<(usize, String)> {
    tokens
        .iter()
        .filter_map(|token| {
            text[from..]
                .find(token.as_str())
                .map(|index| (from + index, token.clone()))
        })
        .min_by_key(|(index, _)| *index)
}

/// The length of the longest suffix of `text` that could start one of `tokens`.
fn longest_token_prefix_suffix(text: &str, tokens: &[String]) -> usize {
    let max_token_length = tokens.iter().map(String::len).max().unwrap_or(0);
    let limit = text.len().min(max_token_length.saturating_sub(1));
    (1..=limit)
        .rev()
        .filter(|length| text.is_char_boundary(text.len() - length))
        .find(|length| {
            let suffix = &text[text.len() - length..];
            tokens.iter().any(|token| token.starts_with(suffix))
        })
        .unwrap_or(0)
}

fn closing(token: &str) -> String {
    token.replacen('<', "</", 1)
}

fn decode_text(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The `name` attribute's value: double-quoted, single-quoted or bare.
fn name_attribute(attributes: &str) -> Option<String> {
    let mut search = 0;
    while let Some(offset) = attributes[search..].find("name=") {
        let start = search + offset;
        let at_word_boundary = attributes[..start]
            .chars()
            .next_back()
            .is_none_or(|character| !(character.is_alphanumeric() || character == '_'));
        search = start + "name=".len();
        if !at_word_boundary {
            continue;
        }
        let rest = &attributes[search..];
        let value = match rest.chars().next() {
            Some(quote @ ('"' | '\'')) => rest[1..]
                .split(quote)
                .next()
                .filter(|_| rest[1..].contains(quote)),
            Some(_) => rest
                .split(|character: char| character.is_whitespace() || character == '>')
                .next(),
            None => None,
        }?;
        return (!value.is_empty()).then(|| decode_text(value));
    }
    None
}

/// The marker-qualified open tag `<{marker}{name}` at `index`, with its attributes and end.
fn tag_at<'a>(text: &'a str, index: usize, name: &str) -> Option<(&'static str, &'a str, usize)> {
    let marker = MARKERS
        .iter()
        .find(|marker| text[index..].starts_with(&format!("<{marker}{name}")))?;
    let after_name = index + 1 + marker.len() + name.len();
    // `\b`: the name must end here.
    if text[after_name..]
        .chars()
        .next()
        .is_some_and(|character| character.is_alphanumeric() || character == '_')
    {
        return None;
    }
    let close = text[after_name..].find('>')? + after_name;
    let attributes = &text[after_name..close];
    if attributes.contains('<') {
        return None;
    }
    Some((marker, attributes, close + 1))
}

fn invoke_arguments(body: &str) -> Option<Map<String, Value>> {
    let mut arguments = Map::new();
    let mut search = 0;
    while let Some(offset) = body[search..].find('<') {
        let index = search + offset;
        search = index + 1;
        let Some((marker, attributes, content_start)) = tag_at(body, index, "parameter") else {
            continue;
        };
        let close_token = format!("</{marker}parameter>");
        let Some(close) = body[content_start..].find(&close_token) else {
            continue;
        };
        let raw = &body[content_start..content_start + close];
        search = content_start + close + close_token.len();
        if let Some(name) = name_attribute(attributes)
            && !raw.is_empty()
        {
            arguments.insert(name, Value::String(decode_text(raw)));
        }
    }
    if !arguments.is_empty() {
        return Some(arguments);
    }
    let trimmed = body.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(parsed)) if !parsed.is_empty() => Some(parsed),
        _ => None,
    }
}

/// The tool calls in a tool block's body.
fn parse_tool_block(body: &str) -> Vec<RecoveredPart> {
    let mut calls = Vec::new();
    let mut search = 0;
    while let Some(offset) = body[search..].find('<') {
        let index = search + offset;
        search = index + 1;
        let Some((marker, attributes, body_start)) = tag_at(body, index, "invoke") else {
            continue;
        };
        let close_token = format!("</{marker}invoke>");
        let Some(close) = body[body_start..].find(&close_token) else {
            break;
        };
        search = body_start + close + close_token.len();
        let Some(name) = name_attribute(attributes) else {
            continue;
        };
        if let Some(arguments) = invoke_arguments(&body[body_start..body_start + close]) {
            calls.push(RecoveredPart::ToolCall { name, arguments });
        }
    }
    calls
}

enum BlockScan {
    Close(usize, String),
    NestedOpen,
    Incomplete,
}

/// Finds the block's close outside its invoke bodies, refusing a nested tool block.
fn scan_tool_block(
    text: &str,
    close_token: &str,
    content_start: usize,
    tool_tokens: &[String],
) -> BlockScan {
    let invoke_prefixes: Vec<String> = MARKERS
        .iter()
        .map(|marker| format!("<{marker}invoke"))
        .collect();
    let mut offset = content_start;
    while offset < text.len() {
        let nested = find_earliest(text, tool_tokens, offset).map(|(index, _)| index);
        let close = text[offset..].find(close_token).map(|index| offset + index);
        let invoke = find_earliest(text, &invoke_prefixes, offset).map(|(index, _)| index);
        let next = [
            nested.map(|i| (i, 0)),
            close.map(|i| (i, 1)),
            invoke.map(|i| (i, 2)),
        ]
        .into_iter()
        .flatten()
        .min();
        match next {
            None => return BlockScan::Incomplete,
            Some((_, 0)) => return BlockScan::NestedOpen,
            Some((index, 1)) => return BlockScan::Close(index, close_token.to_string()),
            Some((index, _)) => {
                // An invoke's body may hold anything until its own close.
                match tag_at(text, index, "invoke") {
                    Some((marker, _, body_start)) => {
                        let invoke_close = format!("</{marker}invoke>");
                        match text[body_start..].find(&invoke_close) {
                            Some(close) => offset = body_start + close + invoke_close.len(),
                            None => return BlockScan::Incomplete,
                        }
                    }
                    None => {
                        // An opener still arriving, or a foreign `<`: look past it.
                        if !text[index..].contains('>') {
                            return BlockScan::Incomplete;
                        }
                        offset = index + 1;
                    }
                }
            }
        }
    }
    BlockScan::Incomplete
}

/// Turns DSML tool blocks in streamed text into tool calls.
#[derive(Debug, Default)]
pub(crate) struct DsmlRecoverer {
    buffer: String,
}

impl DsmlRecoverer {
    pub(crate) fn push(&mut self, chunk: &str) -> Result<Vec<RecoveredPart>, StreamError> {
        self.buffer.push_str(chunk);
        self.consume(false)
    }

    pub(crate) fn flush(&mut self) -> Result<Vec<RecoveredPart>, StreamError> {
        self.consume(true)
    }

    fn consume(&mut self, final_text: bool) -> Result<Vec<RecoveredPart>, StreamError> {
        let tool_tokens = open_tokens(&TOOL_KINDS);
        let mut output = Vec::new();
        while !self.buffer.is_empty() {
            let Some((index, open)) = find_earliest(&self.buffer, &tool_tokens, 0) else {
                let keep = if final_text {
                    0
                } else {
                    longest_token_prefix_suffix(&self.buffer, &tool_tokens)
                };
                let emitted: String = self.buffer.drain(..self.buffer.len() - keep).collect();
                if !emitted.is_empty() {
                    output.push(RecoveredPart::Text(emitted));
                }
                return Ok(output);
            };
            if index > 0 {
                output.push(RecoveredPart::Text(self.buffer.drain(..index).collect()));
            }
            match scan_tool_block(&self.buffer, &closing(&open), open.len(), &tool_tokens) {
                BlockScan::NestedOpen => {
                    return Err(StreamError::new(
                        "Nested DeepSeek DSML recovery wrappers are not supported",
                    ));
                }
                BlockScan::Incomplete => {
                    if final_text {
                        output.push(RecoveredPart::Text(std::mem::take(&mut self.buffer)));
                    } else if self.buffer.len() > MAX_RECOVERY_BUFFER_BYTES {
                        return Err(StreamError::new(
                            "Exceeded DeepSeek DSML recovery buffer limit",
                        ));
                    }
                    return Ok(output);
                }
                BlockScan::Close(close, close_token) => {
                    let end = close + close_token.len();
                    if end > MAX_RECOVERY_BUFFER_BYTES {
                        return Err(StreamError::new(
                            "Exceeded DeepSeek DSML recovery buffer limit",
                        ));
                    }
                    let block: String = self.buffer.drain(..end).collect();
                    let calls = parse_tool_block(&block[open.len()..close]);
                    if calls.is_empty() {
                        output.push(RecoveredPart::Text(block));
                    } else {
                        output.extend(calls);
                    }
                }
            }
        }
        Ok(output)
    }
}

/// Keeps DSML blocks out of visible text, holding split tags across chunks.
#[derive(Debug, Default)]
pub(crate) struct DeepSeekTextFilter {
    buffer: String,
    /// Only the matching delimiter and kind end the block being suppressed.
    close_token: Option<String>,
}

impl DeepSeekTextFilter {
    pub(crate) fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buffer.push_str(chunk);
        self.consume(false)
    }

    pub(crate) fn flush(&mut self) -> Vec<String> {
        self.consume(true)
    }

    fn consume(&mut self, final_text: bool) -> Vec<String> {
        let open_tokens = open_tokens(&FILTERED_KINDS);
        let mut output = Vec::new();
        while !self.buffer.is_empty() {
            if let Some(close_token) = &self.close_token {
                if let Some(index) = self.buffer.find(close_token.as_str()) {
                    self.buffer.drain(..index + close_token.len());
                    self.close_token = None;
                    continue;
                }
                // Keep a suffix that could still become the closing tag; drop it at the end.
                let mut keep = if final_text {
                    0
                } else {
                    self.buffer.len().min(close_token.len() - 1)
                };
                while !self.buffer.is_char_boundary(self.buffer.len() - keep) {
                    keep -= 1;
                }
                self.buffer.drain(..self.buffer.len() - keep);
                if final_text {
                    self.close_token = None;
                }
                return output;
            }
            if let Some((index, open)) = find_earliest(&self.buffer, &open_tokens, 0) {
                if index > 0 {
                    output.push(self.buffer[..index].to_string());
                }
                self.buffer.drain(..index + open.len());
                self.close_token = Some(closing(&open));
                continue;
            }
            if final_text {
                output.push(std::mem::take(&mut self.buffer));
                return output;
            }
            let keep = longest_token_prefix_suffix(&self.buffer, &open_tokens);
            let emit = self.buffer.len() - keep;
            if emit > 0 {
                output.push(self.buffer.drain(..emit).collect());
            }
            return output;
        }
        output
    }
}

#[cfg(test)]
#[path = "dsml_tests.rs"]
mod tests;
