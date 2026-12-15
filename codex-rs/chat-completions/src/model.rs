//! The model a Chat Completions request names, with what its provider's registry entry and
//! endpoint say about it.

use std::collections::BTreeMap;

use codex_protocol::conversation::ModelRef;
use codex_protocol::openai_models::InputModality;
use serde_json::Map;
use serde_json::Value;

/// The contract's API name for Chat Completions.
pub const OPENAI_COMPLETIONS_API: &str = "openai-completions";

/// A Chat Completions model.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionsModel {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub reasoning: bool,
    pub input: Vec<InputModality>,
    /// The model's output limit, when its catalog names one.
    pub max_tokens: Option<u64>,
    /// The model's context window, when its catalog names one.
    pub context_window: Option<u64>,
    /// The model's request compatibility flags, as its provider's manifest gives them.
    pub compat: Map<String, Value>,
    /// The provider's value for each thinking level; `None` turns a level off.
    pub thinking_level_map: BTreeMap<String, Option<String>>,
    pub endpoint: Endpoint,
}

/// What the provider registry says about the endpoint a model is reached through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The base URL's endpoint class (`default`, `local`, `custom`, `deepseek-native`, ...).
    pub class: String,
    /// The provider's request family: its manifest's, `openai-family` for OpenAI's own
    /// providers, else the provider id.
    pub family: String,
    /// The provider's manifest says its Chat Completions stream reports usage.
    pub supports_streaming_usage: bool,
}

impl Default for Endpoint {
    fn default() -> Self {
        Self {
            class: "default".to_string(),
            family: "unknown".to_string(),
            supports_streaming_usage: false,
        }
    }
}

impl CompletionsModel {
    pub(crate) fn compat_bool(&self, key: &str) -> Option<bool> {
        self.compat.get(key).and_then(Value::as_bool)
    }

    pub(crate) fn compat_str(&self, key: &str) -> Option<&str> {
        self.compat.get(key).and_then(Value::as_str)
    }

    pub(crate) fn model_ref(&self) -> ModelRef {
        ModelRef {
            provider: self.provider.clone(),
            api: OPENAI_COMPLETIONS_API.to_string(),
            id: self.id.clone(),
            input: self.input.clone(),
        }
    }
}
