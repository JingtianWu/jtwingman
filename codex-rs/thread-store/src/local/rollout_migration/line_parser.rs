//! Parses legacy-mode rollout lines for migration into paginated history.
//!
//! It does not decide turn boundaries, rollback behavior, or what gets written into paginated
//! history.

use codex_rollout::RolloutLine;
use serde_json::Value;

/// Parse one legacy-mode rollout line; a blank line has none.
pub(super) fn parse_legacy_rollout_line(bytes: &[u8]) -> Result<Option<RolloutLine>, String> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }

    // Deserializing through Value is intentional. Some numeric payloads fail serde_json's
    // streaming enum path but deserialize correctly once their tagged object shape has been
    // materialized.
    let value = serde_json::from_slice::<Value>(bytes).map_err(|error| error.to_string())?;
    parse_legacy_rollout_value(value)
}

pub(super) fn parse_legacy_rollout_value(value: Value) -> Result<Option<RolloutLine>, String> {
    codex_rollout::decode_rollout_line(value)
        .map(Some)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "line_parser_tests.rs"]
mod tests;
