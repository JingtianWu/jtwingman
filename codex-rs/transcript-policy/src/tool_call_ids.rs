//! Tool-call ids rewritten for providers that accept only some: each assistant occurrence of an id
//! gets its own rewritten id, and results claim them in order.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::LazyLock;

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::Message;
use regex_lite::Regex;
use sha2::Digest;
use sha2::Sha256;

use crate::pairing::completed_calls;
use crate::policy::ToolCallIdMode;
use crate::tool_inputs::is_replay_safe_thinking_turn;

const STRICT9_LEN: usize = 9;
const MAX_LEN: usize = 40;

fn sha256_hex_prefix(input: &str, length: usize) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    hex.chars().take(length).collect()
}

fn regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

fn matches(pattern: &LazyLock<Option<Regex>>, id: &str) -> bool {
    pattern.as_ref().is_some_and(|pattern| pattern.is_match(id))
}

static NATIVE_ANTHROPIC: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"^toolu_[A-Za-z0-9_]+$"));
static NATIVE_KIMI: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"^functions\.[A-Za-z0-9_-]+:\d+$"));
static OPENAI_ID: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"^call_[A-Za-z0-9_-]+$"));

fn alphanumeric(id: &str) -> String {
    id.chars().filter(char::is_ascii_alphanumeric).collect()
}

/// `id` with only the characters `mode` allows, at its length.
fn sanitize(id: &str, mode: ToolCallIdMode) -> String {
    if id.is_empty() {
        return match mode {
            ToolCallIdMode::Strict9 => "defaultid".to_string(),
            ToolCallIdMode::Strict => "defaulttoolid".to_string(),
        };
    }
    let kept = alphanumeric(id);
    match mode {
        ToolCallIdMode::Strict9 if kept.len() >= STRICT9_LEN => kept[..STRICT9_LEN].to_string(),
        ToolCallIdMode::Strict9 => sha256_hex_prefix(
            if kept.is_empty() { "sanitized" } else { &kept },
            STRICT9_LEN,
        ),
        ToolCallIdMode::Strict if matches(&NATIVE_KIMI, id) => id.to_string(),
        ToolCallIdMode::Strict if kept.is_empty() => "sanitizedtoolid".to_string(),
        ToolCallIdMode::Strict => kept,
    }
}

fn truncate(text: &str, length: usize) -> String {
    text.chars().take(length).collect()
}

/// `id` sanitized and unlike any id already used.
fn make_unique(id: &str, used: &HashSet<String>, mode: ToolCallIdMode) -> String {
    if mode == ToolCallIdMode::Strict9 {
        let candidate = sanitize(id, mode);
        if !used.contains(&candidate) {
            return candidate;
        }
        for attempt in 0..1000 {
            let hashed = sha256_hex_prefix(&format!("{id}:{attempt}"), STRICT9_LEN);
            if !used.contains(&hashed) {
                return hashed;
            }
        }
        return sha256_hex_prefix(&format!("{id}:{}", unix_millis()), STRICT9_LEN);
    }
    let base = truncate(&sanitize(id, mode), MAX_LEN);
    if !used.contains(&base) {
        return base;
    }
    let hash = sha256_hex_prefix(id, 8);
    let candidate = format!("{}{hash}", truncate(&base, MAX_LEN - hash.len()));
    if !used.contains(&candidate) {
        return candidate;
    }
    for attempt in 2..1000 {
        let suffix = format!("x{attempt}");
        let next = format!("{}{suffix}", truncate(&candidate, MAX_LEN - suffix.len()));
        if !used.contains(&next) {
            return next;
        }
    }
    let stamp = format!("t{}", unix_millis());
    format!("{}{stamp}", truncate(&candidate, MAX_LEN - stamp.len()))
}

fn unix_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// Gives each occurrence of an id its own rewritten id, and its results the same one.
struct Resolver {
    mode: ToolCallIdMode,
    preserve_native_anthropic: bool,
    openai_duplicates: bool,
    used: HashSet<String>,
    assistant_occurrences: HashMap<String, usize>,
    orphan_result_occurrences: HashMap<String, usize>,
    pending: HashMap<String, VecDeque<String>>,
}

impl Resolver {
    fn allocate(&mut self, seed: &str) -> String {
        let next = make_unique(seed, &self.used, self.mode);
        self.used.insert(next.clone());
        next
    }

    fn keep(&mut self, id: &str) -> String {
        self.used.insert(id.to_string());
        id.to_string()
    }

    fn assistant_id(&mut self, id: &str) -> String {
        let occurrence = self
            .assistant_occurrences
            .entry(id.to_string())
            .or_insert(0);
        *occurrence += 1;
        let occurrence = *occurrence;
        let next = if self.openai_duplicates && occurrence > 1 {
            let mut attempt = 0;
            loop {
                let candidate = format!(
                    "call_{}",
                    sha256_hex_prefix(&format!("{id}:{occurrence}:{attempt}"), 24)
                );
                if !self.used.contains(&candidate) {
                    break self.keep(&candidate);
                }
                attempt += 1;
            }
        } else if occurrence == 1
            && !self.used.contains(id)
            && ((self.openai_duplicates && matches(&OPENAI_ID, id))
                || (self.preserve_native_anthropic && matches(&NATIVE_ANTHROPIC, id)))
        {
            self.keep(id)
        } else if occurrence == 1 {
            self.allocate(id)
        } else {
            self.allocate(&format!("{id}:{occurrence}"))
        };
        self.pending
            .entry(id.to_string())
            .or_default()
            .push_back(next.clone());
        next
    }

    fn result_id(&mut self, id: &str) -> String {
        if let Some(next) = self.pending.get_mut(id).and_then(VecDeque::pop_front) {
            if self.pending.get(id).is_some_and(VecDeque::is_empty) {
                self.pending.remove(id);
            }
            return next;
        }
        let occurrence = self
            .orphan_result_occurrences
            .entry(id.to_string())
            .or_insert(0);
        *occurrence += 1;
        let occurrence = *occurrence;
        if self.preserve_native_anthropic
            && matches(&NATIVE_ANTHROPIC, id)
            && occurrence == 1
            && !self.used.contains(id)
        {
            return self.keep(id);
        }
        self.allocate(&format!("{id}:tool_result:{occurrence}"))
    }
}

/// Signed-thinking turns whose calls can be replayed as they are, and their ids.
fn replay_safe_thinking_turns(
    messages: &[Message],
    allowed: Option<&HashSet<String>>,
) -> (HashSet<usize>, HashSet<String>) {
    let completed = completed_calls(messages);
    let mut preserved = HashSet::new();
    let mut reserved = HashSet::new();
    for (index, message) in messages.iter().enumerate() {
        let Message::Assistant(assistant) = message else {
            continue;
        };
        let has_thinking = assistant
            .content
            .iter()
            .any(|block| matches!(block, AssistantBlock::Thinking(_)));
        if !has_thinking || !is_replay_safe_thinking_turn(assistant, index, allowed, &completed) {
            continue;
        }
        let ids: Vec<String> = assistant
            .content
            .iter()
            .filter_map(|block| match block {
                AssistantBlock::ToolCall(call) if !call.id.is_empty() => Some(call.id.clone()),
                _ => None,
            })
            .collect();
        if ids.iter().any(|id| reserved.contains(id)) {
            continue;
        }
        preserved.insert(index);
        reserved.extend(ids);
    }
    (preserved, reserved)
}

/// How ids are rewritten.
pub(crate) struct IdOptions<'a> {
    pub mode: ToolCallIdMode,
    pub preserve_native_anthropic: bool,
    pub openai_duplicates: bool,
    /// Signed-thinking turns that can be replayed keep their ids.
    pub preserve_replay_safe_thinking: bool,
    pub allowed: Option<&'a HashSet<String>>,
}

/// Rewrites every call id and the result ids that answer them.
pub(crate) fn sanitize_tool_call_ids(messages: &mut [Message], options: &IdOptions<'_>) {
    let (preserved, reserved) = if options.preserve_replay_safe_thinking {
        replay_safe_thinking_turns(messages, options.allowed)
    } else {
        (HashSet::new(), HashSet::new())
    };
    let mut resolver = Resolver {
        mode: options.mode,
        preserve_native_anthropic: options.preserve_native_anthropic,
        openai_duplicates: options.openai_duplicates,
        used: reserved,
        assistant_occurrences: HashMap::new(),
        orphan_result_occurrences: HashMap::new(),
        pending: HashMap::new(),
    };
    for (index, message) in messages.iter_mut().enumerate() {
        match message {
            Message::Assistant(assistant) if preserved.contains(&index) => {
                for block in &assistant.content {
                    if let AssistantBlock::ToolCall(call) = block
                        && !call.id.is_empty()
                    {
                        resolver.used.insert(call.id.clone());
                        resolver
                            .pending
                            .entry(call.id.clone())
                            .or_default()
                            .push_back(call.id.clone());
                    }
                }
            }
            Message::Assistant(assistant) => {
                for block in &mut assistant.content {
                    if let AssistantBlock::ToolCall(call) = block
                        && !call.id.is_empty()
                    {
                        call.id = resolver.assistant_id(&call.id);
                    }
                }
            }
            Message::ToolResult(result) if !result.tool_call_id.is_empty() => {
                result.tool_call_id = resolver.result_id(&result.tool_call_id);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "tool_call_ids_tests.rs"]
mod tests;
