//! The model a request names and the Gemini families its rules depend on.

use std::sync::LazyLock;

use regex_lite::Regex;

/// A Gemini model and where it is served.
#[derive(Debug, Clone, PartialEq)]
pub struct GoogleModel {
    pub provider: String,
    pub id: String,
    /// `google-generative-ai` or `google-vertex`.
    pub api: String,
    pub base_url: String,
    pub reasoning: bool,
    /// The kinds of input the model takes: `text`, `image`.
    pub input: Vec<String>,
}

impl GoogleModel {
    pub fn takes_images(&self) -> bool {
        self.input.iter().any(|kind| kind == "image")
    }
}

fn pattern(source: &str) -> Option<Regex> {
    Regex::new(source).ok()
}

static GEMINI3_PRO: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?:^|/)gemini-(?:3(?:\.\d+)?-pro|pro-latest)(?:-|$)"));
static GEMINI3_FLASH: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?:^|/)gemini-(?:3(?:\.\d+)?-flash|flash(?:-lite)?-latest)(?:-|$)"));
static GEMINI3_FLASH_MINOR: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?:^|/)gemini-3\.(\d+)-flash(?:-|$)"));
static GEMINI4: LazyLock<Option<Regex>> = LazyLock::new(|| pattern(r"(?:^|/)gemini-4(?:\.\d+)?-"));
static GEMINI4_XHIGH: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?:^|/)gemini-4-(?:neon|hydrogen)(?:-|$)"));
static GEMINI25_BUDGET: LazyLock<Option<Regex>> = LazyLock::new(|| pattern(r"(?:^|/)gemini-2\.5-"));
static GEMINI_MAJOR: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?:^|/)gemini(?:-live)?-(\d+)"));

fn matches(regex: &LazyLock<Option<Regex>>, model_id: &str) -> bool {
    regex
        .as_ref()
        .is_some_and(|regex| regex.is_match(&model_id.to_lowercase()))
}

pub fn is_gemini3_pro(model_id: &str) -> bool {
    matches(&GEMINI3_PRO, model_id)
}

pub fn is_gemini3_flash(model_id: &str) -> bool {
    matches(&GEMINI3_FLASH, model_id)
}

/// A Gemini 4 model: it always thinks, from `LOW` up.
pub fn is_gemini4(model_id: &str) -> bool {
    matches(&GEMINI4, model_id)
}

/// Whether a Gemini 4 model takes `XHIGH` (Neon and Hydrogen; Carbon stops at `HIGH`).
pub fn gemini4_supports_xhigh_thinking(model_id: &str) -> bool {
    matches(&GEMINI4_XHIGH, model_id)
}

/// A Gemini 3 or 4 model, which takes a thinking level rather than a budget.
pub fn is_gemini3_thinking_level(model_id: &str) -> bool {
    is_gemini3_pro(model_id) || is_gemini3_flash(model_id) || is_gemini4(model_id)
}

/// A Gemini 2.5 model, which takes a thinking budget.
pub fn is_gemini25_thinking_budget(model_id: &str) -> bool {
    matches(&GEMINI25_BUDGET, model_id)
}

/// Gemini 2.5 Pro only works in thinking mode and rejects a zero budget.
pub fn is_thinking_required(model_id: &str) -> bool {
    model_id.to_lowercase().contains("gemini-2.5-pro")
}

/// Whether a Gemini 3 Flash model takes `MINIMAL` (3.7 and later reject it).
pub fn flash_supports_minimal_thinking(model_id: &str) -> bool {
    let lowered = model_id.to_lowercase();
    match GEMINI3_FLASH_MINOR
        .as_ref()
        .and_then(|regex| regex.captures(&lowered))
        .and_then(|captures| captures.get(1))
    {
        Some(minor) => minor.as_str().parse::<u32>().unwrap_or(0) < 7,
        None => true,
    }
}

/// Gemini's major version, when the id names one.
pub fn gemini_major_version(model_id: &str) -> Option<u32> {
    let lowered = model_id.to_lowercase();
    GEMINI_MAJOR
        .as_ref()?
        .captures(&lowered)?
        .get(1)?
        .as_str()
        .parse()
        .ok()
}

/// Models served through Gemini that need their tool-call ids sent back.
pub fn requires_tool_call_id(model_id: &str) -> bool {
    model_id.starts_with("claude-") || model_id.starts_with("gpt-oss-")
}

/// Gemini 3 and 4 models need a thought signature on every replayed tool call.
pub fn requires_tool_call_signature(model_id: &str) -> bool {
    is_gemini3_thinking_level(model_id)
}

/// The id without the `google/` provider prefix.
pub fn strip_provider_prefix(id: &str) -> &str {
    id.strip_prefix("google/").unwrap_or(id)
}

/// Retired and shorthand Gemini ids under the ids Google serves.
const MODEL_ALIASES: [(&str, &str); 8] = [
    ("gemini-3-pro", "gemini-3.1-pro-preview"),
    ("gemini-3-pro-preview", "gemini-3.1-pro-preview"),
    ("gemini-3-flash", "gemini-3-flash-preview"),
    ("gemini-3.1-pro", "gemini-3.1-pro-preview"),
    ("gemini-3.1-flash-lite-preview", "gemini-3.1-flash-lite"),
    ("gemini-3.1-flash", "gemini-3-flash-preview"),
    ("gemini-3.1-flash-preview", "gemini-3-flash-preview"),
    ("gemma-4-26b", "gemma-4-26b-a4b-it"),
];

/// The id Google serves for a model id, keeping a `google/` prefix.
pub fn normalize_model_id(id: &str) -> String {
    if let Some(unprefixed) = id.strip_prefix("google/") {
        return format!("google/{}", normalize_model_id(unprefixed));
    }
    MODEL_ALIASES
        .iter()
        .find(|(alias, _)| *alias == id)
        .map_or_else(|| id.to_string(), |(_, canonical)| (*canonical).to_string())
}

static GEMINI3_PRO_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"^gemini-3(?:\.\d+)?-pro(?:-|$)"));
static GEMINI3_FLASH_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"^gemini-3(?:\.\d+)?-flash(?:-|$)"));
static DATED_RELEASE: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?:-preview)?-\d{2}-\d{2}$"));

fn id_matches(regex: &LazyLock<Option<Regex>>, id: &str) -> bool {
    regex.as_ref().is_some_and(|regex| regex.is_match(id))
}

/// Whether an id names a Gemini or Gemma text model.
pub fn is_text_generation_model_id(id: &str) -> bool {
    let id = strip_provider_prefix(id);
    let lower = id.strip_prefix("models/").unwrap_or(id).to_lowercase();
    if ["-image", "-tts", "-live", "native-audio"]
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return false;
    }
    lower.starts_with("gemini-2.5-pro")
        || lower.starts_with("gemini-2.5-flash")
        || is_gemini4(&lower)
        || id_matches(&GEMINI3_PRO_ID, &lower)
        // The flash pattern covers the flash-lite models.
        || id_matches(&GEMINI3_FLASH_ID, &lower)
        || matches!(
            lower.as_str(),
            "gemini-pro-latest" | "gemini-flash-latest" | "gemini-flash-lite-latest"
        )
        || lower.starts_with("gemma-")
}

/// The bundled model a discovered id serves the same weights as: its canonical id, its dateless
/// release, or the newest family member a `-latest` alias tracks.
pub fn resolve_static_model_id(id: &str, static_ids: &[&str]) -> Option<String> {
    let canonical = normalize_model_id(id);
    if static_ids.contains(&canonical.as_str()) {
        return Some(canonical);
    }
    if let Some(regex) = DATED_RELEASE.as_ref() {
        let dateless = regex.replace(&canonical, "").to_string();
        if dateless != canonical {
            let dateless = normalize_model_id(&dateless);
            if static_ids.contains(&dateless.as_str()) {
                return Some(dateless);
            }
        }
    }
    let family: &[&str] = match canonical.as_str() {
        "gemini-pro-latest" => &["gemini-3.1-pro-preview", "gemini-3-pro-preview"],
        "gemini-flash-lite-latest" => &["gemini-3.1-flash-lite"],
        "gemini-flash-latest" => &["gemini-3-flash-preview", "gemini-2.5-flash"],
        _ => return None,
    };
    family
        .iter()
        .find(|template| static_ids.contains(template))
        .map(|template| (*template).to_string())
}

/// The inputs a discovered model takes: Gemini and multimodal Gemma take images; JT has no video
/// input.
pub fn live_model_input(id: &str) -> Vec<String> {
    let multimodal = !id.starts_with("gemma-")
        || pattern(r"^gemma-3-(?:4b|12b|27b)(?:-|$)").is_some_and(|regex| regex.is_match(id))
        || id.starts_with("gemma-3n-")
        || id.starts_with("gemma-4-");
    if multimodal {
        vec!["text".to_string(), "image".to_string()]
    } else {
        vec!["text".to_string()]
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
