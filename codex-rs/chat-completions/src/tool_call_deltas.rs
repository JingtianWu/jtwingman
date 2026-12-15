//! Tool-call deltas: the legacy single-function lane as modern tool calls, with buffered arguments
//! capped.

use std::collections::HashMap;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::stream::StreamError;

const MAX_BUFFERED_TOOL_CALL_ARGUMENT_BYTES: usize = 256_000;
const MAX_BUFFERED_LEGACY_FOLLOWING_DELTA_BYTES: usize = 256_000;
const MAX_BUFFERED_LEGACY_FOLLOWING_DELTAS: usize = 1_024;

pub(crate) fn random_call_id() -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("call_{}", &hex[..24])
}

/// Whether a value has any content beyond ids, indexes and types.
fn has_observable_content(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => items.iter().any(has_observable_content),
        Value::Object(object) => object.iter().any(|(key, value)| {
            !matches!(key.as_str(), "type" | "id" | "index") && has_observable_content(value)
        }),
        _ => false,
    }
}

fn has_ordinary_content(delta: &Map<String, Value>) -> bool {
    delta
        .iter()
        .any(|(key, value)| key != "role" && has_observable_content(value))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ToolCallKey {
    Index(i64),
    Id(String),
}

/// One delta after legacy `function_call` frames become ordinary tool calls.
pub(crate) struct NormalizedDelta {
    pub(crate) delta: Map<String, Value>,
    pub(crate) tool_calls: Vec<Map<String, Value>>,
}

/// Turns the legacy single-function lane into the modern tool-call shape and caps buffered
/// arguments. A legacy call is provisional until its finish reason confirms it; content after
/// it waits behind it so the original order holds.
#[derive(Default)]
pub(crate) struct ToolCallDeltaNormalizer {
    saw_modern_tool_call: bool,
    pending_legacy_argument_bytes: usize,
    pending_following_delta_bytes: usize,
    pending_legacy_tool_call: Option<Map<String, Value>>,
    modern_argument_bytes: Vec<usize>,
    modern_argument_slots: HashMap<ToolCallKey, usize>,
    pending_following_deltas: Vec<Map<String, Value>>,
}

impl ToolCallDeltaNormalizer {
    fn take_following(&mut self) -> Vec<NormalizedDelta> {
        self.pending_following_delta_bytes = 0;
        self.pending_following_deltas
            .drain(..)
            .map(|delta| NormalizedDelta {
                delta,
                tool_calls: Vec::new(),
            })
            .collect()
    }

    fn buffer_following(&mut self, delta: Map<String, Value>) -> Result<(), StreamError> {
        let bytes = Value::Object(delta.clone()).to_string().len();
        if self.pending_following_delta_bytes + bytes > MAX_BUFFERED_LEGACY_FOLLOWING_DELTA_BYTES
            || self.pending_following_deltas.len() >= MAX_BUFFERED_LEGACY_FOLLOWING_DELTAS
        {
            return Err(StreamError::new(
                "Exceeded legacy tool-call content buffer limit",
            ));
        }
        self.pending_following_delta_bytes += bytes;
        self.pending_following_deltas.push(delta);
        Ok(())
    }

    pub(crate) fn normalize(
        &mut self,
        delta: &Map<String, Value>,
        finish_reason: Option<&str>,
    ) -> Result<Vec<NormalizedDelta>, StreamError> {
        let mut ordinary = delta.clone();
        ordinary.remove("function_call");
        ordinary.remove("tool_calls");
        if let Some(Value::Array(tool_calls)) = delta.get("tool_calls")
            && !tool_calls.is_empty()
        {
            let tool_calls: Vec<Map<String, Value>> = tool_calls
                .iter()
                .map(|call| call.as_object().cloned().unwrap_or_default())
                .collect();
            for call in &tool_calls {
                let index = call
                    .get("index")
                    .and_then(Value::as_i64)
                    .map(ToolCallKey::Index);
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(|id| ToolCallKey::Id(id.to_string()));
                // Index and id name one call; both share its byte count.
                let slot = index
                    .iter()
                    .chain(id.iter())
                    .find_map(|key| self.modern_argument_slots.get(key).copied())
                    .unwrap_or_else(|| {
                        self.modern_argument_bytes.push(0);
                        self.modern_argument_bytes.len() - 1
                    });
                for key in index.into_iter().chain(id) {
                    self.modern_argument_slots.insert(key, slot);
                }
                let arguments = call
                    .get("function")
                    .and_then(|function| function.get("arguments"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                self.modern_argument_bytes[slot] += arguments.len();
                if self.modern_argument_bytes[slot] > MAX_BUFFERED_TOOL_CALL_ARGUMENT_BYTES {
                    return Err(StreamError::new("Exceeded tool-call argument buffer limit"));
                }
            }
            let mut normalized = self.take_following();
            self.saw_modern_tool_call = true;
            self.pending_legacy_argument_bytes = 0;
            self.pending_legacy_tool_call = None;
            normalized.push(NormalizedDelta {
                delta: ordinary,
                tool_calls,
            });
            return Ok(normalized);
        }

        let function_call = delta.get("function_call").and_then(Value::as_object);
        if self.saw_modern_tool_call
            || (function_call.is_none() && self.pending_legacy_tool_call.is_none())
        {
            return Ok(vec![NormalizedDelta {
                delta: ordinary,
                tool_calls: Vec::new(),
            }]);
        }
        let had_pending = self.pending_legacy_tool_call.is_some();
        let mut leading = Vec::new();
        if has_ordinary_content(&ordinary) {
            if had_pending {
                // Publishing text early would reverse the original tool/content order.
                self.buffer_following(ordinary.clone())?;
            } else {
                leading.push(NormalizedDelta {
                    delta: ordinary.clone(),
                    tool_calls: Vec::new(),
                });
            }
        }
        let name = function_call
            .and_then(|call| call.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let arguments = function_call
            .and_then(|call| call.get("arguments"))
            .and_then(Value::as_str)
            .filter(|arguments| !arguments.is_empty());
        if name.is_some() || arguments.is_some() {
            let pending_has_name = self
                .pending_legacy_tool_call
                .as_ref()
                .and_then(|call| call.get("function"))
                .and_then(|function| function.get("name"))
                .is_some();
            let next_name = if pending_has_name { None } else { name };
            let bytes = arguments.map_or(0, str::len) + next_name.map_or(0, str::len);
            if self.pending_legacy_argument_bytes + bytes > MAX_BUFFERED_TOOL_CALL_ARGUMENT_BYTES {
                return Err(StreamError::new("Exceeded tool-call argument buffer limit"));
            }
            self.pending_legacy_argument_bytes += bytes;
            let pending = self.pending_legacy_tool_call.get_or_insert_with(|| {
                let mut call = Map::new();
                call.insert("index".to_string(), json!(0));
                call.insert("id".to_string(), json!(random_call_id()));
                call.insert("type".to_string(), json!("function"));
                call.insert("function".to_string(), json!({}));
                call
            });
            if let Some(Value::Object(function)) = pending.get_mut("function") {
                if let Some(name) = next_name {
                    function.insert("name".to_string(), json!(name));
                }
                if let Some(arguments) = arguments {
                    let joined = format!(
                        "{}{arguments}",
                        function
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                    );
                    function.insert("arguments".to_string(), json!(joined));
                }
            }
        }
        if self.pending_legacy_tool_call.is_none() {
            if leading.is_empty() {
                leading.push(NormalizedDelta {
                    delta: ordinary,
                    tool_calls: Vec::new(),
                });
            }
            return Ok(leading);
        }
        match finish_reason {
            Some("function_call") => {
                let confirmed = self.pending_legacy_tool_call.take().unwrap_or_default();
                self.pending_legacy_argument_bytes = 0;
                leading.push(NormalizedDelta {
                    delta: Map::new(),
                    tool_calls: vec![confirmed],
                });
                leading.extend(self.take_following());
            }
            Some(_) => {
                self.pending_legacy_argument_bytes = 0;
                self.pending_legacy_tool_call = None;
                leading.extend(self.take_following());
            }
            None => {}
        }
        Ok(leading)
    }
}
