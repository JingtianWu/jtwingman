use pretty_assertions::assert_eq;

use super::*;

#[test]
fn gemini_families_are_told_apart() {
    assert!(is_gemini3_pro("gemini-3-pro-preview"));
    assert!(is_gemini3_pro("models/gemini-3.1-pro"));
    assert!(is_gemini3_pro("gemini-pro-latest"));
    assert!(is_gemini3_flash("gemini-3-flash"));
    assert!(is_gemini3_flash("gemini-flash-lite-latest"));
    assert!(!is_gemini3_thinking_level("gemini-2.5-pro"));
    assert!(is_gemini25_thinking_budget("gemini-2.5-flash-lite"));
    assert!(is_thinking_required("gemini-2.5-pro"));
    assert!(flash_supports_minimal_thinking("gemini-3.6-flash"));
    assert!(!flash_supports_minimal_thinking("gemini-3.7-flash"));
    assert_eq!(gemini_major_version("gemini-2.5-flash"), Some(2));
    assert_eq!(gemini_major_version("claude-sonnet-5"), None);
    assert!(requires_tool_call_id("claude-sonnet-5"));
    assert_eq!(strip_provider_prefix("google/gemini-3-pro"), "gemini-3-pro");
}

#[test]
fn shorthand_ids_resolve_to_the_ids_google_serves() {
    assert_eq!(normalize_model_id("gemini-3-pro"), "gemini-3.1-pro-preview");
    assert_eq!(
        normalize_model_id("google/gemini-3-flash"),
        "google/gemini-3-flash-preview"
    );
    assert_eq!(normalize_model_id("gemini-2.5-pro"), "gemini-2.5-pro");
    assert!(is_text_generation_model_id("models/gemini-3.1-flash-lite"));
    assert!(is_text_generation_model_id("gemma-3-27b-it"));
    assert!(is_text_generation_model_id("gemini-4-carbon"));
    assert!(!is_text_generation_model_id("gemini-4-live"));
    assert!(!is_text_generation_model_id("gemini-2.5-flash-image"));
    assert!(!is_text_generation_model_id("text-embedding-004"));
    let statics = [
        "gemini-2.5-flash",
        "gemini-3-flash-preview",
        "gemini-3.1-pro-preview",
    ];
    assert_eq!(
        resolve_static_model_id("gemini-2.5-flash-preview-09-25", &statics).as_deref(),
        Some("gemini-2.5-flash")
    );
    assert_eq!(
        resolve_static_model_id("gemini-flash-latest", &statics).as_deref(),
        Some("gemini-3-flash-preview")
    );
    assert_eq!(resolve_static_model_id("gemini-9-pro", &statics), None);
    assert_eq!(live_model_input("gemma-3-1b-it"), vec!["text".to_string()]);
}
