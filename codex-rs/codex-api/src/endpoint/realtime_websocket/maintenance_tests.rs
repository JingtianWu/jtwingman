use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[tokio::test]
async fn correlated_error_is_recoverable_and_late_reply_is_consumed() {
    let state = Arc::new(Maintenance::default());
    state.next.store(2, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    state.pending.lock().unwrap().insert(
        ("conversation.item.created".into(), "summary".into()),
        Pending {
            event_id: "jt_context_0".into(),
            call_id: None,
            refusals: RefusalTracking::Untracked,
            reply: tx,
        },
    );
    assert!(state.receive(
        &json!({"type":"error", "error":{"event_id":"jt_context_0", "message":"try later"}})
    ));
    assert_eq!(
        rx.await.unwrap(),
        Err(Refusal {
            kind: None,
            code: None,
            message: "try later".to_string(),
        })
    );
    assert!(state.receive(&json!({"type":"error", "error":{"event_id":"jt_context_0"}})));
    assert!(!state.receive(&json!({"type":"error", "error":{"event_id":"response_0"}})));
    assert!(!state.receive(&json!({"type":"error", "error":{"event_id":"jt_context_99"}})));
}

#[tokio::test]
async fn creation_ack_uses_item_identity_and_cancel_removes_waiter() {
    let state = Arc::new(Maintenance::default());
    state.next.store(2, Ordering::Relaxed);
    let key = ("conversation.item.created".into(), "jtsummary_1".into());
    let (tx, rx) = oneshot::channel();
    state.pending.lock().unwrap().insert(
        key.clone(),
        Pending {
            event_id: "jt_context_0".into(),
            call_id: None,
            refusals: RefusalTracking::Untracked,
            reply: tx,
        },
    );
    let event = json!({"type":"conversation.item.added", "item":{"id":"jtsummary_1"}});
    assert!(state.receive(&event));
    assert_eq!(rx.await.unwrap().unwrap(), event);
    let (tx, rx) = oneshot::channel();
    state.pending.lock().unwrap().insert(
        key.clone(),
        Pending {
            event_id: "jt_context_1".into(),
            call_id: None,
            refusals: RefusalTracking::Untracked,
            reply: tx,
        },
    );
    drop(Registration {
        state: Arc::clone(&state),
        key,
        event_id: "jt_context_1".into(),
    });
    assert!(rx.await.is_err());
    assert!(state.pending.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn bounded_wait_preserves_late_mutation_replies_and_cancellation_cleans_up() {
    // Both kinds of mutation share request ownership, including delayed errors.
    for (kind, id) in [
        ("conversation.item.created", "jtsummary_late"),
        ("conversation.item.deleted", "old_item"),
    ] {
        for rejected in [false, true] {
            let state = Arc::new(Maintenance::default());
            state.next.store(1, Ordering::Relaxed);
            let key = (kind.to_string(), id.to_string());
            let (tx, rx) = oneshot::channel();
            state.pending.lock().unwrap().insert(
                key.clone(),
                Pending {
                    event_id: "jt_context_0".into(),
                    call_id: None,
                    refusals: RefusalTracking::Untracked,
                    reply: tx,
                },
            );
            let mut request = RealtimeConversationRequest {
                reply: Some(rx),
                _registration: Registration {
                    state: Arc::clone(&state),
                    key,
                    event_id: "jt_context_0".into(),
                },
            };
            assert_eq!(request.wait().await.expect("first bounded wait"), None);
            assert_eq!(request.wait().await.expect("second bounded wait"), None);
            let reply = if rejected {
                json!({"type":"error", "error":{"event_id":"jt_context_0", "message":"rejected"}})
            } else {
                json!({"type":kind, "item":{"id":id}, "item_id":id})
            };
            assert!(state.receive(&reply));
            if rejected {
                assert_eq!(
                    request.wait().await.expect("late refusal"),
                    Some(Err(Refusal {
                        kind: None,
                        code: None,
                        message: "rejected".to_string(),
                    }))
                );
            } else {
                assert_eq!(request.wait().await.expect("late success"), Some(Ok(reply)));
            }
            assert!(state.pending.lock().unwrap().is_empty());
        }
    }
    let state = Arc::new(Maintenance::default());
    let key = (
        "conversation.item.created".into(),
        "jtsummary_cancel".into(),
    );
    let (tx, rx) = oneshot::channel();
    state.pending.lock().unwrap().insert(
        key.clone(),
        Pending {
            event_id: "jt_context_0".into(),
            call_id: None,
            refusals: RefusalTracking::Untracked,
            reply: tx,
        },
    );
    let mut request = RealtimeConversationRequest {
        reply: Some(rx),
        _registration: Registration {
            state: Arc::clone(&state),
            key,
            event_id: "jt_context_0".into(),
        },
    };
    assert_eq!(request.wait().await.expect("pending before stop"), None);
    drop(request);
    assert!(state.pending.lock().unwrap().is_empty());
}

#[tokio::test]
async fn completed_request_cleanup_does_not_cancel_a_new_operation_for_the_same_item() {
    let state = Arc::new(Maintenance::default());
    let key = ("conversation.item.retrieved".into(), "item".into());
    let old = Registration {
        state: Arc::clone(&state),
        key: key.clone(),
        event_id: "jt_context_0".into(),
    };
    let (tx, rx) = oneshot::channel();
    state.pending.lock().unwrap().insert(
        key,
        Pending {
            event_id: "jt_context_1".into(),
            call_id: None,
            refusals: RefusalTracking::Untracked,
            reply: tx,
        },
    );
    drop(old);
    let event = json!({"type":"conversation.item.retrieved", "item":{"id":"item"}});
    assert!(state.receive(&event));
    assert_eq!(
        rx.await
            .expect("new operation remains registered")
            .expect("successful retrieval"),
        event
    );
}

/// A duplicate id means the item is there, as the create wanted; a refusal that names only the
/// missing call it answers still finds its request.
#[tokio::test]
async fn a_duplicate_counts_as_created_and_a_call_named_refusal_finds_its_request() {
    let state = Arc::new(Maintenance::default());
    state.next.store(2, Ordering::Relaxed);
    let (duplicate_tx, duplicate) = oneshot::channel();
    state.pending.lock().unwrap().insert(
        ("conversation.item.created".into(), "jt_twice".into()),
        Pending {
            event_id: "jt_context_0".into(),
            call_id: None,
            refusals: RefusalTracking::Untracked,
            reply: duplicate_tx,
        },
    );
    let (result_tx, result) = oneshot::channel();
    state.pending.lock().unwrap().insert(
        ("conversation.item.created".into(), "jt_result".into()),
        Pending {
            event_id: "jt_context_1".into(),
            call_id: Some("call_pviIhT9BMrQAZ6pc".into()),
            refusals: RefusalTracking::Untracked,
            reply: result_tx,
        },
    );
    let twice = json!({"type":"error", "error":{"type":"invalid_request_error",
        "code":"item_create_duplicate_item_id", "message":"Item with id 'jt_twice' already exists.",
        "event_id":"jt_context_0"}});
    assert!(state.receive(&twice));
    assert_eq!(duplicate.await.unwrap(), Ok(twice));
    let missing = json!({"type":"error", "error":{"type":"invalid_request_error",
        "code":"invalid_tool_call_id",
        "message":"Tool call ID 'call_pviIhT9BMrQAZ6pc' not found in conversation.",
        "param":null, "event_id":null}});
    assert!(state.receive(&missing));
    assert_eq!(
        result.await.unwrap(),
        Err(Refusal {
            kind: Some("invalid_request_error".to_string()),
            code: Some("invalid_tool_call_id".to_string()),
            message: "Tool call ID 'call_pviIhT9BMrQAZ6pc' not found in conversation.".to_string(),
        })
    );
    // One that names no request of JT's goes on to JT as an error.
    assert!(!state.receive(&missing));
}
