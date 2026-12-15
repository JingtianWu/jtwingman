// How Anthropic's streamed usage adds up.

use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

fn available(prompt_tokens: u64, total_tokens: u64) -> Option<ContextUsage> {
    Some(ContextUsage::Available {
        prompt_tokens,
        total_tokens,
    })
}

#[test]
fn reads_the_one_hour_cache_write_bucket() {
    let usage = json!({
        "cache_creation": {
            "ephemeral_5m_input_tokens": 600_000,
            "ephemeral_1h_input_tokens": 400_000,
        },
    });
    assert_eq!(cache_write_1h(&usage), Some(400_000));
    let malformed_sibling = json!({
        "cache_creation": {
            "ephemeral_5m_input_tokens": "malformed",
            "ephemeral_1h_input_tokens": 12,
        },
    });
    assert_eq!(cache_write_1h(&malformed_sibling), Some(12));
    assert_eq!(cache_write_1h(&json!({})), None);
}

#[test]
fn reads_the_final_iteration_as_the_context_snapshot() {
    for kind in ["message", "compaction", "advisor_message"] {
        let usage = json!({
            "iterations": [
                {
                    "type": "message",
                    "input_tokens": 1,
                    "output_tokens": 2,
                    "cache_read_input_tokens": 3,
                    "cache_creation_input_tokens": 4,
                },
                {
                    "type": kind,
                    "input_tokens": 12,
                    "output_tokens": 15_104,
                    "cache_read_input_tokens": 148_862,
                    "cache_creation_input_tokens": 0,
                },
            ],
        });
        assert!(
            matches!(
                last_iteration_usage(&usage),
                IterationUsage::Valid {
                    prompt_tokens: 148_874,
                    total_tokens: 163_978,
                }
            ),
            "{kind}"
        );
    }
}

#[test]
fn tells_absent_iterations_from_malformed_ones() {
    assert!(matches!(
        last_iteration_usage(&json!({ "input_tokens": 1 })),
        IterationUsage::Absent
    ));
    let malformed_last = json!({
        "iterations": [
            {
                "type": "message",
                "input_tokens": 12,
                "output_tokens": 15_104,
                "cache_read_input_tokens": 148_862,
                "cache_creation_input_tokens": 0,
            },
            {
                "type": "message",
                "input_tokens": "malformed",
                "output_tokens": 1,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0,
            },
        ],
    });
    assert!(matches!(
        last_iteration_usage(&malformed_last),
        IterationUsage::Invalid
    ));
    let incomplete_cache = json!({
        "iterations": [{ "type": "message", "input_tokens": 12, "output_tokens": 15_104 }],
    });
    assert!(matches!(
        last_iteration_usage(&incomplete_cache),
        IterationUsage::Invalid
    ));
}

#[test]
fn settles_usage_after_a_zero_placeholder_start_with_one_cache_counter() {
    for (counter, value) in [
        ("cache_read_input_tokens", 128),
        ("cache_creation_input_tokens", 128),
    ] {
        let mut usage = Usage::default();
        let start = apply_message_start_usage(
            &mut usage,
            &json!({ "input_tokens": 0, "output_tokens": 0 }),
        );
        let mut delta = json!({ "input_tokens": 1635, "output_tokens": 2 });
        delta[counter] = json!(value);
        apply_message_delta_usage(&mut usage, Some(&delta), start);
        assert_eq!(usage.total_tokens, 1765, "{counter}");
        assert_eq!(usage.context_usage, available(1763, 1765), "{counter}");
    }
}

#[test]
fn keeps_context_unavailable_for_missing_or_malformed_cache_evidence() {
    for cache_usage in [
        json!({}),
        json!({ "cache_read_input_tokens": 128, "cache_creation_input_tokens": "malformed" }),
        json!({ "cache_read_input_tokens": "malformed", "cache_creation_input_tokens": 128 }),
        json!({ "cache_read_input_tokens": "malformed" }),
        json!({ "cache_creation_input_tokens": "malformed" }),
    ] {
        let mut usage = Usage::default();
        let start = apply_message_start_usage(
            &mut usage,
            &json!({ "input_tokens": 0, "output_tokens": 0 }),
        );
        let mut delta = json!({ "input_tokens": 1635, "output_tokens": 2 });
        if let (Value::Object(delta), Value::Object(cache_usage)) = (&mut delta, &cache_usage) {
            delta.extend(cache_usage.clone());
        }
        apply_message_delta_usage(&mut usage, Some(&delta), start);
        assert_eq!(
            usage.context_usage,
            Some(ContextUsage::Unavailable),
            "{cache_usage}"
        );
    }
}

#[test]
fn sums_compaction_and_message_iterations_for_billed_usage() {
    let mut usage = Usage::default();
    apply_message_delta_usage(
        &mut usage,
        Some(&json!({
            "input_tokens": 5,
            "output_tokens": 7,
            "cache_read_input_tokens": 11,
            "cache_creation_input_tokens": 13,
            "iterations": [
                {
                    "type": "compaction",
                    "input_tokens": 17,
                    "output_tokens": 19,
                    "cache_read_input_tokens": 23,
                    "cache_creation_input_tokens": 29,
                },
                {
                    "type": "message",
                    "input_tokens": 31,
                    "output_tokens": 37,
                    "cache_read_input_tokens": 41,
                    "cache_creation_input_tokens": 43,
                },
            ],
        })),
        None,
    );
    assert_eq!(
        (
            usage.input,
            usage.output,
            usage.cache_read,
            usage.cache_write
        ),
        (48, 56, 64, 72)
    );
    assert_eq!(usage.total_tokens, 240);
    assert_eq!(usage.context_usage, available(115, 152));
}

#[test]
fn keeps_top_level_billing_when_compaction_iterations_are_malformed() {
    let mut usage = Usage::default();
    apply_message_delta_usage(
        &mut usage,
        Some(&json!({
            "input_tokens": 5,
            "output_tokens": 7,
            "cache_read_input_tokens": 11,
            "cache_creation_input_tokens": 13,
            "iterations": [{
                "type": "compaction",
                "input_tokens": "invalid",
                "output_tokens": 19,
                "cache_read_input_tokens": 23,
                "cache_creation_input_tokens": 29,
            }],
        })),
        None,
    );
    assert_eq!(
        (
            usage.input,
            usage.output,
            usage.cache_read,
            usage.cache_write
        ),
        (5, 7, 11, 13)
    );
    assert_eq!(usage.total_tokens, 36);
    assert_eq!(usage.context_usage, Some(ContextUsage::Unavailable));
}

#[test]
fn keeps_the_message_start_snapshot_when_the_delta_reports_no_usage() {
    let mut usage = Usage::default();
    let start = apply_message_start_usage(
        &mut usage,
        &json!({
            "input_tokens": 12,
            "output_tokens": 0,
            "cache_read_input_tokens": 3,
            "cache_creation_input_tokens": 4,
        }),
    );
    apply_message_delta_usage(&mut usage, None, start);
    assert_eq!(
        (
            usage.input,
            usage.output,
            usage.cache_read,
            usage.cache_write
        ),
        (12, 0, 3, 4)
    );
    assert_eq!(usage.total_tokens, 19);
    assert_eq!(usage.context_usage, available(19, 19));

    apply_message_delta_usage(&mut usage, Some(&json!({})), start);
    assert_eq!(usage.context_usage, Some(ContextUsage::Unavailable));
}
