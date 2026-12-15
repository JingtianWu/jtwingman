//! Which Z.AI endpoint a key is for: a one-token chat request with each endpoint's model, global
//! and China first, then the coding plans, falling back to an older model where an endpoint only
//! lacks the newer one.

use std::time::Duration;

use serde_json::Value;
use serde_json::json;

use super::form::http_client;

pub const ZAI_PROVIDER_ID: &str = "zai";
const ZAI_GLOBAL_BASE_URL: &str = "https://api.z.ai/api/paas/v4";
const ZAI_CN_BASE_URL: &str = "https://open.bigmodel.cn/api/paas/v4";
const ZAI_CODING_GLOBAL_BASE_URL: &str = "https://api.z.ai/api/coding/paas/v4";
const ZAI_CODING_CN_BASE_URL: &str = "https://open.bigmodel.cn/api/coding/paas/v4";
/// The manifest's default model and the coding plans' (`ZAI_DEFAULT_MODEL_ID`,
/// `ZAI_CODING_DEFAULT_MODEL_ID`).
const ZAI_DEFAULT_MODEL_ID: &str = "glm-5.2";
const ZAI_CODING_DEFAULT_MODEL_ID: &str = "glm-5.3";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const ERROR_BODY_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Error codes Z.AI answers with for a model the plan does not serve.
const UNSUPPORTED_MODEL_ERROR_CODES: [&str; 2] = ["1211", "1311"];

/// The endpoint a key answered on, and the model it answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZaiEndpoint {
    /// `global`, `cn`, `coding-global` or `coding-cn`.
    pub endpoint: &'static str,
    pub base_url: String,
    pub model_id: &'static str,
}

struct Candidate {
    endpoint: &'static str,
    base_url: &'static str,
    model_id: &'static str,
    /// Tried only when every earlier try on the endpoint lacked its model.
    fallback: bool,
}

const fn candidate(
    endpoint: &'static str,
    base_url: &'static str,
    model_id: &'static str,
    fallback: bool,
) -> Candidate {
    Candidate {
        endpoint,
        base_url,
        model_id,
        fallback,
    }
}

const CANDIDATES: [Candidate; 8] = [
    candidate("global", ZAI_GLOBAL_BASE_URL, ZAI_DEFAULT_MODEL_ID, false),
    candidate("cn", ZAI_CN_BASE_URL, ZAI_DEFAULT_MODEL_ID, false),
    candidate(
        "coding-global",
        ZAI_CODING_GLOBAL_BASE_URL,
        ZAI_CODING_DEFAULT_MODEL_ID,
        false,
    ),
    candidate("coding-global", ZAI_CODING_GLOBAL_BASE_URL, "glm-5.1", true),
    candidate(
        "coding-cn",
        ZAI_CODING_CN_BASE_URL,
        ZAI_CODING_DEFAULT_MODEL_ID,
        false,
    ),
    candidate("coding-cn", ZAI_CODING_CN_BASE_URL, "glm-5.1", true),
    candidate("coding-global", ZAI_CODING_GLOBAL_BASE_URL, "glm-4.7", true),
    candidate("coding-cn", ZAI_CODING_CN_BASE_URL, "glm-4.7", true),
];

/// How one try ended.
enum Probe {
    Ok,
    Failed {
        status: Option<u16>,
        code: Option<String>,
        message: Option<String>,
    },
}

impl Probe {
    /// Whether the endpoint answered that it lacks the model.
    fn lacks_model(&self) -> bool {
        let Probe::Failed {
            status,
            code,
            message,
        } = self
        else {
            return false;
        };
        if *status == Some(404)
            || code
                .as_deref()
                .is_some_and(|code| UNSUPPORTED_MODEL_ERROR_CODES.contains(&code))
        {
            return true;
        }
        if *status != Some(400) {
            return false;
        }
        let detail = format!(
            "{} {}",
            code.as_deref().unwrap_or_default(),
            message.as_deref().unwrap_or_default()
        )
        .to_lowercase();
        let after = |marker: &str, phrases: &[&str]| {
            detail.find(marker).is_some_and(|at| {
                let rest = &detail[at + marker.len()..];
                phrases.iter().any(|phrase| rest.contains(phrase))
            })
        };
        after(
            "model",
            &["not found", "unavailable", "unsupported", "does not exist"],
        ) || after("模型", &["不存在", "不支持", "不可用"])
    }
}

fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// `base_url` with its scheme and host replaced by a stand-in's, for checks.
fn origin(base_url: &str, origin_override: Option<&str>) -> String {
    let Some(stand_in) = origin_override else {
        return base_url.to_string();
    };
    let path = url::Url::parse(base_url)
        .map(|url| url.path().to_string())
        .unwrap_or_default();
    format!("{}{path}", stand_in.trim_end_matches('/'))
}

async fn probe(base_url: &str, api_key: &str, model_id: &str) -> Probe {
    let response = http_client()
        .post(format!("{base_url}/chat/completions"))
        .timeout(PROBE_TIMEOUT)
        .bearer_auth(api_key)
        .json(&json!({
            "model": model_id,
            "stream": false,
            "max_tokens": 1,
            "messages": [{ "role": "user", "content": "ping" }],
        }))
        .send()
        .await;
    let Ok(mut response) = response else {
        return Probe::Failed {
            status: None,
            code: None,
            message: None,
        };
    };
    let status = response.status();
    if status.is_success() {
        return Probe::Ok;
    }
    // Oversized, stalled or non-UTF-8 JSON bodies say nothing about the endpoint.
    let body = tokio::time::timeout(PROBE_TIMEOUT, async {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > ERROR_BODY_MAX_BYTES - bytes.len() {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_str::<Value>(std::str::from_utf8(&bytes).ok()?).ok()
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(Value::Null);
    let error = body.get("error");
    Probe::Failed {
        status: Some(status.as_u16()),
        code: text(
            error
                .and_then(|error| error.get("code"))
                .filter(|value| !value.is_null())
                .or(body.get("code")),
        ),
        message: error
            .and_then(|error| error.get("message"))
            .filter(|value| !value.is_null())
            .or(body.get("msg"))
            .filter(|value| !value.is_null())
            .or(body.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

/// The endpoint `api_key` answers on: any of them, or only `endpoint` when the user chose one.
/// `origin_override` sends the tries to a stand-in.
pub async fn detect_endpoint(
    api_key: &str,
    endpoint: Option<&str>,
    origin_override: Option<&str>,
) -> Option<ZaiEndpoint> {
    let mut tried: Vec<(&'static str, Probe)> = Vec::new();
    for candidate in CANDIDATES
        .iter()
        .filter(|candidate| endpoint.is_none_or(|endpoint| candidate.endpoint == endpoint))
    {
        let skip = candidate.fallback && {
            let earlier: Vec<&Probe> = tried
                .iter()
                .filter(|(endpoint, _)| *endpoint == candidate.endpoint)
                .map(|(_, result)| result)
                .collect();
            earlier.is_empty() || !earlier.iter().all(|result| result.lacks_model())
        };
        if skip {
            continue;
        }
        let base_url = origin(candidate.base_url, origin_override);
        let result = probe(&base_url, api_key, candidate.model_id).await;
        if matches!(result, Probe::Ok) {
            return Some(ZaiEndpoint {
                endpoint: candidate.endpoint,
                base_url: candidate.base_url.to_string(),
                model_id: candidate.model_id,
            });
        }
        tried.push((candidate.endpoint, result));
    }
    None
}

#[cfg(test)]
#[path = "zai_tests.rs"]
mod tests;
