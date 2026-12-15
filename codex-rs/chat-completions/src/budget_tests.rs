use super::*;
use pretty_assertions::assert_eq;

#[test]
fn non_latin_script_counts_as_a_token_per_character() {
    assert_eq!(estimate_string_chars("abcd"), 4);
    assert_eq!(estimate_string_chars("你好"), 8);
    assert_eq!(estimate_string_chars("𠀀"), 4);
}

#[test]
fn a_turn_needs_user_or_assistant_content() {
    assert!(!has_conversation_turn(&[
        json!({ "role": "system", "content": "s" }),
        json!({ "role": "user", "content": "  " }),
        json!({ "role": "tool", "content": "out" }),
    ]));
    assert!(has_conversation_turn(&[
        json!({ "role": "assistant", "content": null, "tool_calls": [{}] })
    ]));
    assert!(has_conversation_turn(&[
        json!({ "role": "user", "content": [{ "type": "image_url" }] })
    ]));
}
