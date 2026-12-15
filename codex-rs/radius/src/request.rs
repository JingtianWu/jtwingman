//! The request body: the model, the contract context and Pi's stream options.

use codex_protocol::conversation::Context;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::RadiusModel;

/// The options a request carries; absent ones are left out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestOptions {
    /// The thinking level; Pi represents disabled reasoning by leaving it out.
    pub reasoning: Option<String>,
    pub max_tokens: Option<u64>,
    pub session_id: Option<String>,
}

/// The JSON body.
pub fn build_request(
    model: &RadiusModel,
    context: &Context,
    options: &RequestOptions,
) -> Result<Value, String> {
    let mut stream_options = Map::new();
    if let Some(max_tokens) = options.max_tokens {
        stream_options.insert("maxTokens".to_string(), json!(max_tokens));
    }
    if let Some(reasoning) = options.reasoning.as_deref().filter(|level| *level != "off") {
        stream_options.insert("reasoning".to_string(), json!(reasoning));
    }
    if let Some(session_id) = &options.session_id {
        stream_options.insert("sessionId".to_string(), json!(session_id));
    }
    let context = serde_json::to_value(context).map_err(|error| error.to_string())?;
    Ok(json!({
        "model": model.id,
        "context": context,
        "options": stream_options,
    }))
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
