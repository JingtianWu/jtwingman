//! Claude on Google Vertex AI (`extensions/anthropic-vertex`): the service region and project from
//! the environment or the ADC file, the region's endpoint, the models the region serves and their
//! thinking levels.

use codex_anthropic::model_contract::ClaudeModelRef;
use codex_anthropic::model_contract::requires_claude_mandatory_adaptive_thinking;
use codex_anthropic::model_contract::supports_claude_adaptive_thinking;
use codex_anthropic::model_contract::supports_claude_native_xhigh_effort;
use codex_protocol::openai_models::ReasoningEffort;

pub const ANTHROPIC_VERTEX_PROVIDER_ID: &str = "anthropic-vertex";
const DEFAULT_REGION: &str = "global";
/// Regions that serve Claude 5's Opus and Sonnet models.
const CLAUDE_5_REGIONS: [&str; 3] = ["global", "us", "eu"];

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The Vertex region: `GOOGLE_CLOUD_LOCATION`, else `CLOUD_ML_REGION`, else `global`.
pub fn region() -> String {
    env("GOOGLE_CLOUD_LOCATION")
        .or_else(|| env("CLOUD_ML_REGION"))
        .filter(|region| {
            region
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
        .unwrap_or_else(|| DEFAULT_REGION.to_string())
}

/// The region's endpoint.
pub fn base_url(region: &str) -> String {
    match region {
        "global" => "https://aiplatform.googleapis.com".to_string(),
        "us" | "eu" => format!("https://aiplatform.{region}.rep.googleapis.com"),
        _ => format!("https://{region}-aiplatform.googleapis.com"),
    }
}

/// The region a Vertex endpoint names, if it names one.
pub fn region_from_base_url(base_url: &str) -> Option<String> {
    let host = url::Url::parse(base_url.trim())
        .ok()?
        .host_str()?
        .to_lowercase();
    if host == "aiplatform.googleapis.com" {
        return Some("global".to_string());
    }
    if let Some(rest) = host.strip_prefix("aiplatform.")
        && let Some(region) = rest.strip_suffix(".rep.googleapis.com")
    {
        return Some(region.to_string());
    }
    host.strip_suffix("-aiplatform.googleapis.com")
        .map(str::to_string)
}

/// The Vertex project.
pub fn project_id() -> Option<String> {
    env("ANTHROPIC_VERTEX_PROJECT_ID")
        .or_else(|| env("GOOGLE_CLOUD_PROJECT"))
        .or_else(|| env("GOOGLE_CLOUD_PROJECT_ID"))
        .or_else(codex_google_auth::adc_project_id)
}

/// Whether the region serves the model: Claude 5's Opus and Sonnet only in the global and
/// multi-region endpoints.
pub fn region_serves(region: &str, model_id: &str) -> bool {
    !matches!(model_id, "claude-opus-5" | "claude-sonnet-5")
        || CLAUDE_5_REGIONS.contains(&region.to_lowercase().as_str())
}

/// A Claude model's thinking levels and default for the families the bundled Claude catalog does
/// not describe, with native `max`.
pub fn claude_thinking_levels(model_id: &str) -> (Vec<ReasoningEffort>, ReasoningEffort) {
    use ReasoningEffort::*;
    let model = ClaudeModelRef::new(model_id);
    let base = vec![None, Minimal, Low, Medium, High];
    let adaptive = || Custom("adaptive".to_string());
    if requires_claude_mandatory_adaptive_thinking(model) {
        let mut levels = base[1..].to_vec();
        levels.push(adaptive());
        return (levels, adaptive());
    }
    if supports_claude_native_xhigh_effort(model) {
        let mut levels = base;
        levels.extend([XHigh, adaptive(), Max]);
        return (levels, None);
    }
    if supports_claude_adaptive_thinking(model) {
        let mut levels = base;
        levels.extend([adaptive(), Max]);
        return (levels, adaptive());
    }
    (base, None)
}

#[cfg(test)]
#[path = "anthropic_vertex_tests.rs"]
mod tests;
