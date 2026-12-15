use codex_protocol::protocol::EventMsg;
use codex_rollout::RolloutItem;
use serde_json::json;

use super::parse_legacy_rollout_line;

fn line(payload_type: &str, payload: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "timestamp": "2025-01-03T12:00:00Z",
        "type": payload_type,
        "payload": payload,
    }))
    .expect("serialize fixture")
}

#[test]
fn parses_legacy_numeric_event_payloads_through_value() {
    let bytes = line(
        "event_msg",
        json!({
            "type": "token_count",
            "info": null,
            "rate_limits": {
                "primary": {
                    "used_percent": 0.0,
                    "window_minutes": 300,
                    "resets_at": 1_770_414_841,
                },
                "secondary": {
                    "used_percent": 12.5,
                    "window_minutes": 10_080,
                    "resets_at": 1_770_698_702,
                },
                "credits": {
                    "has_credits": false,
                    "unlimited": false,
                    "balance": null,
                },
                "plan_type": null,
            },
        }),
    );

    let parsed = parse_legacy_rollout_line(&bytes)
        .expect("parse legacy token count")
        .expect("keep legacy token count");
    assert!(matches!(
        parsed.item,
        RolloutItem::EventMsg(EventMsg::TokenCount(_))
    ));
}
