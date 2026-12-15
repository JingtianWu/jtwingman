use super::is_context_overflow;

#[test]
fn bedrocks_overflow_messages_are_recognized() {
    assert!(is_context_overflow(
        "ValidationException {\"message\":\"Input is too long for requested model.\"}"
    ));
    assert!(is_context_overflow(
        "ValidationException The model returned the following errors: prompt exceeds the maximum number of tokens"
    ));
    assert!(is_context_overflow(
        "ModelStreamErrorException: too many input tokens"
    ));
    assert!(!is_context_overflow(
        "ValidationException: malformed tool schema"
    ));
}
