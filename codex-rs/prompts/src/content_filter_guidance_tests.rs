use super::CONTENT_FILTER_GUIDANCE;
use super::content_filter_guidance;
use codex_protocol::openai_models::ModelMessages;
use pretty_assertions::assert_eq;

fn messages(guidance: Option<&str>) -> ModelMessages {
    serde_json::from_value(serde_json::json!({ "content_filter_guidance": guidance }))
        .expect("model messages")
}

#[test]
fn catalog_guidance_overrides_the_bundled_text() {
    let messages = messages(Some("Offer a permitted alternative."));
    assert_eq!(
        content_filter_guidance(Some(&messages)),
        "Offer a permitted alternative."
    );
}

#[test]
fn missing_blank_or_oversized_guidance_uses_the_bundled_text() {
    let oversized = "x".repeat(513);
    for messages in [
        None,
        Some(messages(None)),
        Some(messages(Some("  "))),
        Some(messages(Some(&oversized))),
    ] {
        assert_eq!(
            content_filter_guidance(messages.as_ref()),
            CONTENT_FILTER_GUIDANCE
        );
    }
}
