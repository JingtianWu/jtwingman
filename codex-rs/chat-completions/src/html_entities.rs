//! HTML entity decoding of tool-call arguments for models that encode them
//! (`toolCallArgumentsEncoding: "html-entities"`).
//! Named references come from WHATWG's HTML entity list
//! (`html_entities.json`; © WHATWG, BSD 3-Clause as incorporated into source).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex_lite::Captures;
use regex_lite::Regex;
use serde_json::Map;
use serde_json::Value;

static NAMED: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| serde_json::from_str(include_str!("html_entities.json")).unwrap_or_default());

static ENTITY: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)&(?:#x([0-9a-f]+)|#(\d+)|([a-z][a-z0-9]+));").ok());

fn is_unicode_scalar(code_point: u32) -> bool {
    code_point <= 0x10FFFF && !(0xD800..=0xDFFF).contains(&code_point)
}

/// Decodes semicolon-terminated named and numeric references once, so decoded ampersands are
/// not decoded again. `amp`, `quot`, `apos`, `lt` and `gt` match in any case.
pub(crate) fn decode_html_entities(text: &str) -> String {
    let Some(entity) = ENTITY.as_ref().filter(|_| text.contains('&')) else {
        return text.to_string();
    };
    entity
        .replace_all(text, |captures: &Captures| {
            let whole = captures.get(0).map_or("", |whole| whole.as_str());
            if let Some(name) = captures.get(3).map(|name| name.as_str()) {
                if let Some(decoded) = NAMED.get(name) {
                    return decoded.clone();
                }
                let lower = name.to_lowercase();
                if matches!(lower.as_str(), "amp" | "quot" | "apos" | "lt" | "gt")
                    && let Some(decoded) = NAMED.get(&lower)
                {
                    return decoded.clone();
                }
                return whole.to_string();
            }
            let code_point = match (captures.get(1), captures.get(2)) {
                (Some(hex), _) => u32::from_str_radix(hex.as_str(), 16).ok(),
                (_, Some(decimal)) => decimal.as_str().parse::<u32>().ok(),
                _ => None,
            };
            code_point
                .filter(|code_point| is_unicode_scalar(*code_point))
                .and_then(char::from_u32)
                .map_or_else(|| whole.to_string(), String::from)
        })
        .into_owned()
}

fn decode_value(value: &mut Value) {
    match value {
        Value::String(text) => *text = decode_html_entities(text),
        Value::Array(items) => items.iter_mut().for_each(decode_value),
        Value::Object(entries) => entries.values_mut().for_each(decode_value),
        _ => {}
    }
}

/// Decodes every string in a call's arguments.
pub(crate) fn decode_arguments(arguments: &mut Map<String, Value>) {
    arguments.values_mut().for_each(decode_value);
}

#[cfg(test)]
#[path = "html_entities_tests.rs"]
mod tests;
