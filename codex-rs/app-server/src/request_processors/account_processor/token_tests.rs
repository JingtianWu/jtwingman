use pretty_assertions::assert_eq;

use super::*;

#[test]
fn durations_are_read_in_days_unless_a_unit_is_given() {
    assert_eq!(parse_duration_ms("365d"), Ok(365 * 86_400_000));
    assert_eq!(parse_duration_ms("30"), Ok(30 * 86_400_000));
    assert_eq!(parse_duration_ms("1h30m"), Ok(5_400_000));
    assert_eq!(parse_duration_ms("2m500ms"), Ok(120_500));
    assert_eq!(parse_duration_ms(" 1.5H "), Ok(5_400_000));
    for invalid in ["", "1w", "1h30", "h", "1..5d", ".5d"] {
        assert!(parse_duration_ms(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn openai_keys_are_told_from_tokens() {
    assert!(looks_like_openai_api_key("sk-proj_abcdefgh123"));
    assert!(!looks_like_openai_api_key("eyJhbGciOi.payload.sig"));
}
