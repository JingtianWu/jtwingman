use codex_voice::ItemId;
use codex_voice::PreviousItem;
use codex_voice::VoiceError;
use codex_voice::VoiceErrorClass;
use codex_voice::VoiceEvent;
use serde_json::Value;
use tracing::debug;

pub(super) const ACTIVE_RESPONSE_ERROR_PREFIX: &str =
    "Conversation already has an active response in progress:";
pub(super) const NO_ACTIVE_RESPONSE_CANCEL_ERROR: &str =
    "Cancellation failed: no active response found";
pub(super) fn parse_realtime_payload(payload: &str, parser_name: &str) -> Option<(Value, String)> {
    let parsed: Value = match serde_json::from_str(payload) {
        Ok(message) => message,
        Err(err) => {
            debug!("failed to parse {parser_name} event: {err}, data: {payload}");
            return None;
        }
    };

    let message_type = match parsed.get("type").and_then(Value::as_str) {
        Some(message_type) => message_type.to_string(),
        None => {
            debug!("received {parser_name} event without type field: {payload}");
            return None;
        }
    };

    Some((parsed, message_type))
}

pub(super) fn parse_session_updated_event(parsed: &Value) -> Option<VoiceEvent> {
    parsed
        .get("session")
        .and_then(Value::as_object)
        .and_then(|session| session.get("id"))
        .and_then(Value::as_str)?;
    let instructions = parsed
        .get("session")
        .and_then(Value::as_object)
        .and_then(|session| session.get("instructions"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(VoiceEvent::SessionUpdated {
        instructions,
        expires_at: session_expires_at(parsed),
    })
}

/// When the provider ends the session, from the session's `expires_at` in Unix seconds.
pub(super) fn session_expires_at(parsed: &Value) -> Option<std::time::SystemTime> {
    parsed["session"]["expires_at"]
        .as_u64()
        .map(|seconds| std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
}

pub(super) fn parse_item_id(parsed: &Value) -> Option<String> {
    parsed
        .get("item_id")
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub(super) fn parse_previous_item(parsed: &Value) -> PreviousItem {
    match parsed.get("previous_item_id") {
        None => PreviousItem::Unknown,
        Some(Value::String(item_id)) => PreviousItem::Item(ItemId(item_id.clone())),
        Some(_) => PreviousItem::First,
    }
}

/// The provider's error, classed by what JT should do about it.
pub(super) fn parse_error_event(parsed: &Value) -> Option<VoiceEvent> {
    parsed
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            parsed
                .get("error")
                .and_then(Value::as_object)
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| parsed.get("error").map(ToString::to_string))
        .map(|message| {
            let code = parsed["error"]["code"]
                .as_str()
                .or_else(|| parsed["error"]["type"].as_str());
            let class = match code {
                Some(
                    "insufficient_quota"
                    | "invalid_api_key"
                    | "account_deactivated"
                    | "billing_hard_limit_reached",
                ) => VoiceErrorClass::Permanent,
                _ if message == NO_ACTIVE_RESPONSE_CANCEL_ERROR => {
                    VoiceErrorClass::NothingToInterrupt
                }
                _ if message.starts_with(ACTIVE_RESPONSE_ERROR_PREFIX) => {
                    VoiceErrorClass::ReplyInProgress
                }
                _ => VoiceErrorClass::Transient,
            };
            VoiceEvent::Error(VoiceError::new(class, message))
        })
}
