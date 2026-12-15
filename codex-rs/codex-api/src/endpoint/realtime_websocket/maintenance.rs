//! Correlated context-maintenance requests. Their recoverable errors do not close voice.
use super::methods::RealtimeWebsocketWriter;
use crate::error::ApiError;
use codex_voice::ItemId;
use codex_voice::RefusedItems;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use tokio::sync::oneshot;

/// The provider's answer to one request: its acknowledgement, or its refusal.
pub(super) type Outcome = Result<Value, Refusal>;
type Reply = Result<Value, ApiError>;

/// The provider's refusal of one request, with its error type and code where it gives them.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Refusal {
    pub(super) kind: Option<String>,
    pub(super) code: Option<String>,
    pub(super) message: String,
}

impl Refusal {
    /// The request itself is invalid, so sending it again gets the same answer.
    pub(super) fn is_final(&self) -> bool {
        self.kind.as_deref() == Some(INVALID_REQUEST)
    }

    /// Refused only because an item it depends on is missing, so it may succeed once that is
    /// there: an item after a missing one, or a result for a missing call.
    pub(super) fn awaits_another_item(&self) -> bool {
        matches!(
            self.code.as_deref(),
            Some(PREVIOUS_ITEM_MISSING | CALL_MISSING)
        )
    }
}

const INVALID_REQUEST: &str = "invalid_request_error";
const PREVIOUS_ITEM_MISSING: &str = "item_create_invalid_previous_item_id";
const CALL_MISSING: &str = "invalid_tool_call_id";
/// The item is already there, as the create wanted.
const DUPLICATE_ITEM: &str = "item_create_duplicate_item_id";

/// Save permanent refusals when they arrive, even if no caller waits before reconnecting.
pub(super) enum RefusalTracking {
    /// Retrievals and deletions do not refuse an item's contents.
    Untracked,
    Final(RefusedItems),
    /// The first context pass can still repair a missing predecessor or call.
    RetryDependencies(RefusedItems),
}

struct Pending {
    event_id: String,
    /// The call a result item answers, to match a refusal that names only the call.
    call_id: Option<String>,
    refusals: RefusalTracking,
    reply: oneshot::Sender<Outcome>,
}
#[derive(Default)]
pub(super) struct Maintenance {
    next: AtomicU64,
    pending: Mutex<HashMap<(String, String), Pending>>,
}
struct Registration {
    state: Arc<Maintenance>,
    key: (String, String),
    event_id: String,
}

/// One outstanding conversation operation. Keep it across bounded waits so a
/// late acknowledgement resolves the original operation instead of a retry.
/// Dropping it cancels local tracking; it cannot undo a sent server operation.
pub struct RealtimeConversationRequest {
    reply: Option<oneshot::Receiver<Outcome>>,
    _registration: Registration,
}

impl RealtimeConversationRequest {
    /// `None` means the outcome is still unknown. Keep this request and wait
    /// again. A reply or refusal completes it; do not wait on it afterwards.
    pub(super) async fn wait(&mut self) -> Result<Option<Outcome>, ApiError> {
        let reply = self.reply.as_mut().ok_or_else(|| {
            ApiError::Stream("context maintenance request already completed".into())
        })?;
        match tokio::time::timeout(std::time::Duration::from_secs(5), reply).await {
            Err(_) => Ok(None),
            Ok(result) => {
                self.reply = None;
                result
                    .map(Some)
                    .map_err(|_| ApiError::Stream("context maintenance cancelled".into()))
            }
        }
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.state.pending.lock()
            && pending
                .get(&self.key)
                .is_some_and(|request| request.event_id == self.event_id)
        {
            pending.remove(&self.key);
        }
    }
}

impl Maintenance {
    pub(super) fn receive(&self, event: &Value) -> bool {
        let kind = event["type"].as_str().unwrap_or_default();
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        if kind == "error" {
            let error = &event["error"];
            let refusal = Refusal {
                kind: error["type"].as_str().map(str::to_string),
                code: error["code"].as_str().map(str::to_string),
                message: error["message"]
                    .as_str()
                    .unwrap_or("context maintenance rejected")
                    .to_string(),
            };
            let id = error["event_id"].as_str().unwrap_or_default();
            let issued = id
                .strip_prefix("jt_context_")
                .and_then(|id| id.parse::<u64>().ok())
                .filter(|issued| *issued < self.next.load(Ordering::Relaxed));
            let key = match issued {
                Some(_) => pending
                    .iter()
                    .find(|(_, request)| request.event_id == id)
                    .map(|(key, _)| key.clone()),
                // A refused result can name only its call, as OpenAI's missing-call error
                // does.
                None => match refused_call(&refusal) {
                    Some(call) => pending
                        .iter()
                        .find(|(_, request)| request.call_id.as_deref() == Some(call))
                        .map(|(key, _)| key.clone()),
                    None => return false,
                },
            };
            let matched = key.is_some();
            if let Some(key) = key
                && let Some(request) = pending.remove(&key)
            {
                let outcome = if refusal.code.as_deref() == Some(DUPLICATE_ITEM) {
                    Ok(event.clone())
                } else {
                    if refusal.is_final() {
                        let refused = match &request.refusals {
                            RefusalTracking::Untracked => None,
                            RefusalTracking::Final(refused) => Some(refused),
                            RefusalTracking::RetryDependencies(refused)
                                if !refusal.awaits_another_item() =>
                            {
                                Some(refused)
                            }
                            RefusalTracking::RetryDependencies(_) => None,
                        };
                        if let Some(refused) = refused {
                            refused.insert(ItemId(key.1));
                        }
                    }
                    Err(refusal)
                };
                let _ = request.reply.send(outcome);
            }
            // Also consume late replies after a timeout/cancellation.
            return issued.is_some() || matched;
        }
        let normalized = if kind == "conversation.item.added" {
            "conversation.item.created"
        } else {
            kind
        };
        let id = event["item"]["id"]
            .as_str()
            .or_else(|| event["item_id"].as_str())
            .unwrap_or_default();
        if let Some(request) = pending.remove(&(normalized.to_string(), id.to_string())) {
            let _ = request.reply.send(Ok(event.clone()));
            return true;
        }
        false
    }
}

impl RealtimeWebsocketWriter {
    /// Send an item create/delete/retrieve and wait for its acknowledgement. The event
    /// reader must continue running; timeout and cancellation remove the pending waiter.
    pub async fn maintain_conversation(&self, payload: Value) -> Reply {
        self.start_conversation_maintenance(payload, RefusalTracking::Untracked)
            .await?
            .wait()
            .await?
            .ok_or_else(|| {
                ApiError::Stream("context maintenance acknowledgement timed out".into())
            })?
            .map_err(|refusal| ApiError::Stream(refusal.message))
    }

    /// Start an operation whose acknowledgement can outlive an individual wait.
    /// Retain the returned request for mutations until their outcome is known.
    pub(super) async fn start_conversation_maintenance(
        &self,
        mut payload: Value,
        refusals: RefusalTracking,
    ) -> Result<RealtimeConversationRequest, ApiError> {
        let (ack, id) = match payload["type"].as_str() {
            Some("conversation.item.create") => {
                ("conversation.item.created", payload["item"]["id"].as_str())
            }
            Some("conversation.item.delete") => {
                ("conversation.item.deleted", payload["item_id"].as_str())
            }
            Some("conversation.item.retrieve") => {
                ("conversation.item.retrieved", payload["item_id"].as_str())
            }
            _ => {
                return Err(ApiError::Stream(
                    "unsupported context maintenance request".into(),
                ));
            }
        };
        let id = id
            .ok_or_else(|| ApiError::Stream("context maintenance requires an item id".into()))?
            .to_string();
        let event_id = format!(
            "jt_context_{}",
            self.maintenance.next.fetch_add(1, Ordering::Relaxed)
        );
        let key = (ack.to_string(), id);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self
                .maintenance
                .pending
                .lock()
                .map_err(|_| ApiError::Stream("context request lock poisoned".into()))?;
            if pending.contains_key(&key) {
                return Err(ApiError::Stream("context request already pending".into()));
            }
            pending.insert(
                key.clone(),
                Pending {
                    event_id: event_id.clone(),
                    call_id: payload["item"]["call_id"].as_str().map(str::to_string),
                    refusals,
                    reply: tx,
                },
            );
        }
        let request = RealtimeConversationRequest {
            reply: Some(rx),
            _registration: Registration {
                state: Arc::clone(&self.maintenance),
                key,
                event_id: event_id.clone(),
            },
        };
        payload["event_id"] = Value::String(event_id);
        self.send_payload(payload.to_string()).await?;
        Ok(request)
    }
}

/// The call a refusal names when it names no request: OpenAI's "Tool call ID '<id>' not found
/// in conversation." and Qwen's "Unknown function call id: <id>".
fn refused_call(refusal: &Refusal) -> Option<&str> {
    let message = refusal.message.as_str();
    if refusal.code.as_deref() == Some(CALL_MISSING) {
        let (_, rest) = message.split_once("Tool call ID '")?;
        return rest.split_once('\'').map(|(call, _)| call);
    }
    message
        .strip_prefix("Unknown function call id:")
        .map(str::trim)
        .filter(|call| !call.is_empty())
}

#[cfg(test)]
#[path = "maintenance_tests.rs"]
mod tests;
