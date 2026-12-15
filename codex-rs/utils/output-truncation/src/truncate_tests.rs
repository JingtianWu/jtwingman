use crate::TruncationPolicy;
use crate::approx_token_count;
use crate::approx_tokens_from_byte_count_i64;
use crate::formatted_truncate_text;
use crate::formatted_truncate_text_blocks_with_policy;
use crate::truncate_text;
use crate::truncate_tool_output_blocks_with_policy;
use codex_protocol::models::DEFAULT_IMAGE_DETAIL;
use codex_protocol::tool_call::ProviderState;
use codex_protocol::tool_call::ToolOutputBlock;
use pretty_assertions::assert_eq;

#[test]
fn truncate_bytes_less_than_placeholder_returns_placeholder() {
    let content = "example output";

    assert_eq!(
        "Warning: truncated output (original token count: 4)\nTotal output lines: 1\n\n…13 chars truncated…t",
        formatted_truncate_text(content, TruncationPolicy::Bytes(1)),
    );
}

#[test]
fn truncate_tokens_less_than_placeholder_returns_placeholder() {
    let content = "example output";

    assert_eq!(
        "Warning: truncated output (original token count: 4)\nTotal output lines: 1\n\nex…3 tokens truncated…ut",
        formatted_truncate_text(content, TruncationPolicy::Tokens(1)),
    );
}

#[test]
fn truncate_tokens_under_limit_returns_original() {
    let content = "example output";

    assert_eq!(
        content,
        formatted_truncate_text(content, TruncationPolicy::Tokens(10)),
    );
}

#[test]
fn truncate_bytes_under_limit_returns_original() {
    let content = "example output";

    assert_eq!(
        content,
        formatted_truncate_text(content, TruncationPolicy::Bytes(20)),
    );
}

#[test]
fn truncate_tokens_over_limit_returns_truncated() {
    let content = "this is an example of a long output that should be truncated";

    assert_eq!(
        "Warning: truncated output (original token count: 15)\nTotal output lines: 1\n\nthis is an…10 tokens truncated… truncated",
        formatted_truncate_text(content, TruncationPolicy::Tokens(5)),
    );
}

#[test]
fn truncate_bytes_over_limit_returns_truncated() {
    let content = "this is an example of a long output that should be truncated";

    assert_eq!(
        "Warning: truncated output (original token count: 15)\nTotal output lines: 1\n\nthis is an exam…30 chars truncated…ld be truncated",
        formatted_truncate_text(content, TruncationPolicy::Bytes(30)),
    );
}

#[test]
fn truncate_bytes_reports_original_line_count_when_truncated() {
    let content =
        "this is an example of a long output that should be truncated\nalso some other line";

    assert_eq!(
        "Warning: truncated output (original token count: 21)\nTotal output lines: 2\n\nthis is an exam…51 chars truncated…some other line",
        formatted_truncate_text(content, TruncationPolicy::Bytes(30)),
    );
}

#[test]
fn truncate_tokens_reports_original_line_count_when_truncated() {
    let content =
        "this is an example of a long output that should be truncated\nalso some other line";

    assert_eq!(
        "Warning: truncated output (original token count: 21)\nTotal output lines: 2\n\nthis is an example o…11 tokens truncated…also some other line",
        formatted_truncate_text(content, TruncationPolicy::Tokens(10)),
    );
}

#[test]
fn truncate_middle_bytes_handles_utf8_content() {
    let s = "😀😀😀😀😀😀😀😀😀😀\nsecond line with text\n";
    let out = truncate_text(s, TruncationPolicy::Bytes(20));
    assert_eq!(out, "😀😀…21 chars truncated…with text\n");
}

#[test]
fn truncates_across_multiple_under_limit_texts_and_reports_omitted() {
    let chunk = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega.\n";
    let chunk_tokens = approx_token_count(chunk);
    assert!(chunk_tokens > 0, "chunk must consume tokens");
    let limit = chunk_tokens * 3;
    let t1 = chunk.to_string();
    let t2 = chunk.to_string();
    let t3 = chunk.repeat(10);
    let t4 = chunk.to_string();
    let t5 = chunk.to_string();

    let items = vec![
        ToolOutputBlock::Text { text: t1.clone() },
        ToolOutputBlock::Text { text: t2.clone() },
        ToolOutputBlock::Image {
            url: "img:mid".to_string(),
            detail: Some(DEFAULT_IMAGE_DETAIL),
        },
        ToolOutputBlock::Text { text: t3 },
        ToolOutputBlock::Text { text: t4 },
        ToolOutputBlock::Text { text: t5 },
    ];

    let output =
        truncate_tool_output_blocks_with_policy(&items, TruncationPolicy::Tokens(limit), |_| 0);

    assert_eq!(output.len(), 5);

    let first_text = match &output[0] {
        ToolOutputBlock::Text { text } => text,
        other => panic!("unexpected first item: {other:?}"),
    };
    assert_eq!(first_text, &t1);

    let second_text = match &output[1] {
        ToolOutputBlock::Text { text } => text,
        other => panic!("unexpected second item: {other:?}"),
    };
    assert_eq!(second_text, &t2);

    assert_eq!(
        output[2],
        ToolOutputBlock::Image {
            url: "img:mid".to_string(),
            detail: Some(DEFAULT_IMAGE_DETAIL),
        }
    );

    let fourth_text = match &output[3] {
        ToolOutputBlock::Text { text } => text,
        other => panic!("unexpected fourth item: {other:?}"),
    };
    assert!(
        fourth_text.contains("tokens truncated"),
        "expected marker in truncated snippet: {fourth_text}"
    );

    let summary_text = match &output[4] {
        ToolOutputBlock::Text { text } => text,
        other => panic!("unexpected summary item: {other:?}"),
    };
    assert!(summary_text.contains("omitted 2 text items"));
}

#[test]
fn truncate_tool_output_blocks_with_policy_discards_empty_text() {
    let mut items = vec![
        ToolOutputBlock::Text {
            text: String::new(),
        };
        16_384
    ];
    for policy in [TruncationPolicy::Bytes(0), TruncationPolicy::Tokens(1)] {
        assert_eq!(
            truncate_tool_output_blocks_with_policy(&items, policy, |_| 0),
            Vec::new()
        );
    }

    let content = vec![
        ToolOutputBlock::Text {
            text: "caption".to_string(),
        },
        ToolOutputBlock::Image {
            url: "img:one".to_string(),
            detail: Some(DEFAULT_IMAGE_DETAIL),
        },
        ToolOutputBlock::Audio {
            url: "audio:one".to_string(),
        },
        ToolOutputBlock::ProviderState(ProviderState {
            kind: "encrypted_content".to_string(),
            data: "enc_opaque".to_string(),
        }),
    ];
    items.extend(content.clone());
    for policy in [TruncationPolicy::Bytes(16), TruncationPolicy::Tokens(4)] {
        assert_eq!(
            truncate_tool_output_blocks_with_policy(&items, policy, |_| 1),
            content
        );
    }
}

#[test]
fn formatted_truncate_text_blocks_with_policy_returns_original_under_limit() {
    let items = vec![
        ToolOutputBlock::Text {
            text: "alpha".to_string(),
        },
        ToolOutputBlock::Text {
            text: String::new(),
        },
        ToolOutputBlock::Text {
            text: "beta".to_string(),
        },
    ];

    let (output, original_token_count) =
        formatted_truncate_text_blocks_with_policy(&items, TruncationPolicy::Bytes(32));

    assert_eq!(output, items);
    assert_eq!(original_token_count, None);
}

#[test]
fn formatted_truncate_text_blocks_with_policy_preserves_empty_leading_text_behavior() {
    let items = vec![
        ToolOutputBlock::Text {
            text: String::new(),
        },
        ToolOutputBlock::Text {
            text: "abc".to_string(),
        },
    ];

    let (output, original_token_count) =
        formatted_truncate_text_blocks_with_policy(&items, TruncationPolicy::Bytes(0));

    assert_eq!(
        output,
        vec![ToolOutputBlock::Text {
            text: "Warning: truncated output (original token count: 1)\nTotal output lines: 1\n\n…3 chars truncated…".to_string(),
        }]
    );
    assert_eq!(original_token_count, Some(1));
}

#[test]
fn formatted_truncate_text_blocks_with_policy_merges_text_and_appends_media() {
    let items = vec![
        ToolOutputBlock::Text {
            text: "abcd".to_string(),
        },
        ToolOutputBlock::Image {
            url: "img:one".to_string(),
            detail: Some(DEFAULT_IMAGE_DETAIL),
        },
        ToolOutputBlock::Text {
            text: "efgh".to_string(),
        },
        ToolOutputBlock::Audio {
            url: "audio:one".to_string(),
        },
        ToolOutputBlock::Text {
            text: "ijkl".to_string(),
        },
        ToolOutputBlock::Image {
            url: "img:two".to_string(),
            detail: Some(DEFAULT_IMAGE_DETAIL),
        },
    ];

    let (output, original_token_count) =
        formatted_truncate_text_blocks_with_policy(&items, TruncationPolicy::Bytes(8));

    assert_eq!(
        output,
        vec![
            ToolOutputBlock::Text {
                text: "Warning: truncated output (original token count: 4)\nTotal output lines: 3\n\nabcd…6 chars truncated…ijkl".to_string(),
            },
            ToolOutputBlock::Image {
                url: "img:one".to_string(),
                detail: Some(DEFAULT_IMAGE_DETAIL),
            },
            ToolOutputBlock::Audio {
                url: "audio:one".to_string(),
            },
            ToolOutputBlock::Image {
                url: "img:two".to_string(),
                detail: Some(DEFAULT_IMAGE_DETAIL),
            },
        ]
    );
    assert_eq!(original_token_count, Some(4));
}

#[test]
fn formatted_truncate_text_blocks_with_policy_preserves_encrypted_content() {
    let items = vec![
        ToolOutputBlock::Text {
            text: "abcdefgh".to_string(),
        },
        ToolOutputBlock::ProviderState(ProviderState {
            kind: "encrypted_content".to_string(),
            data: "enc_opaque".to_string(),
        }),
    ];

    let (output, original_token_count) =
        formatted_truncate_text_blocks_with_policy(&items, TruncationPolicy::Bytes(2));

    assert_eq!(
        output,
        vec![
            ToolOutputBlock::Text {
                text: "Warning: truncated output (original token count: 2)\nTotal output lines: 1\n\na…6 chars truncated…h".to_string(),
            },
            ToolOutputBlock::ProviderState(ProviderState {
            kind: "encrypted_content".to_string(),
            data: "enc_opaque".to_string(),
        }),
        ]
    );
    assert_eq!(original_token_count, Some(2));
}

#[test]
fn truncate_tool_output_blocks_with_policy_omits_audio_over_budget() {
    let items = vec![
        ToolOutputBlock::Text {
            text: "abcdefgh".to_string(),
        },
        ToolOutputBlock::ProviderState(ProviderState {
            kind: "encrypted_content".to_string(),
            data: "enc_opaque".to_string(),
        }),
        ToolOutputBlock::Audio {
            url: "audio:one".to_string(),
        },
    ];

    let output = truncate_tool_output_blocks_with_policy(&items, TruncationPolicy::Bytes(2), |_| 1);

    assert_eq!(
        output,
        vec![
            ToolOutputBlock::Text {
                text: "a…6 chars truncated…h".to_string(),
            },
            ToolOutputBlock::ProviderState(ProviderState {
                kind: "encrypted_content".to_string(),
                data: "enc_opaque".to_string(),
            }),
            ToolOutputBlock::Text {
                text: "[omitted 1 audio items ...]".to_string(),
            },
        ]
    );
}

#[test]
fn truncate_tool_output_blocks_with_policy_charges_audio_against_byte_budget() {
    let audio = ToolOutputBlock::Audio {
        url: "audio:one".to_string(),
    };
    let items = vec![
        audio.clone(),
        ToolOutputBlock::Text {
            text: "abcdefgh".to_string(),
        },
    ];

    let output = truncate_tool_output_blocks_with_policy(&items, TruncationPolicy::Bytes(5), |_| 1);

    assert_eq!(
        output,
        vec![
            audio,
            ToolOutputBlock::Text {
                text: truncate_text("abcdefgh", TruncationPolicy::Bytes(1)),
            },
        ]
    );
}

#[test]
fn formatted_truncate_text_blocks_with_policy_merges_all_text_for_token_budget() {
    let items = vec![
        ToolOutputBlock::Text {
            text: "abcdefgh".to_string(),
        },
        ToolOutputBlock::Text {
            text: "ijklmnop".to_string(),
        },
    ];

    let (output, original_token_count) =
        formatted_truncate_text_blocks_with_policy(&items, TruncationPolicy::Tokens(2));

    assert_eq!(
        output,
        vec![ToolOutputBlock::Text {
            text: "Warning: truncated output (original token count: 5)\nTotal output lines: 2\n\nabcd…3 tokens truncated…mnop".to_string(),
        }]
    );
    assert_eq!(original_token_count, Some(5));
}

#[test]
fn byte_count_conversion_clamps_non_positive_values() {
    assert_eq!(approx_tokens_from_byte_count_i64(/*bytes*/ -1), 0);
    assert_eq!(approx_tokens_from_byte_count_i64(/*bytes*/ 0), 0);
    assert_eq!(approx_tokens_from_byte_count_i64(/*bytes*/ 5), 2);
}
