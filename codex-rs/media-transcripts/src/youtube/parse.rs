//! What YouTube's answers say: a watch page's details and a timed-text document's lines.

use std::collections::HashMap;
use std::sync::LazyLock;

use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::Event;
use regex::Regex;
use scraper::Html;
use scraper::Selector;
use serde_json::Value;

use super::Snippet;
use super::TranscriptError;
use super::VideoDetails;

/// The page metadata attributes that name a value, in the order they are looked for.
const METADATA_KEYS: [&str; 3] = ["itemprop", "property", "name"];

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static INITIAL_DATA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"var ytInitialData = (\{.*?\});").expect("initial data pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("tag pattern"));

#[expect(clippy::expect_used, reason = "the selector is constant")]
static TITLE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("title").expect("title"));

#[expect(clippy::expect_used, reason = "the selector is constant")]
static META: LazyLock<Selector> = LazyLock::new(|| Selector::parse("meta").expect("meta"));

#[expect(clippy::expect_used, reason = "the selector is constant")]
static SCRIPT: LazyLock<Selector> = LazyLock::new(|| Selector::parse("script").expect("script"));

/// The lines of a timed-text document: each element under the root with text, its markup
/// removed.
pub(super) fn parse_transcript(xml: &str) -> Result<Vec<Snippet>, TranscriptError> {
    let unparsable =
        |why: String| TranscriptError::Unparsable(format!("the transcript's timed text: {why}"));
    let mut reader = Reader::from_str(xml);
    let mut snippets = Vec::new();
    let mut depth = 0usize;
    // The line being read: its start and duration as written, and its text up to any element
    // inside it.
    let mut line: Option<(Option<String>, Option<String>, String)> = None;
    let mut text_ended = false;
    loop {
        let event = reader
            .read_event()
            .map_err(|error| unparsable(error.to_string()))?;
        match event {
            Event::Start(element) => {
                depth += 1;
                if depth == 2 {
                    let attribute = |name: &str| -> Result<Option<String>, TranscriptError> {
                        element
                            .try_get_attribute(name)
                            .map_err(|error| unparsable(error.to_string()))?
                            .map(|attribute| {
                                attribute
                                    .normalized_value(XmlVersion::Implicit1_0)
                                    .map(std::borrow::Cow::into_owned)
                                    .map_err(|error| unparsable(error.to_string()))
                            })
                            .transpose()
                    };
                    line = Some((attribute("start")?, attribute("dur")?, String::new()));
                    text_ended = false;
                } else if depth > 2 {
                    text_ended = true;
                }
            }
            Event::Empty(_) if depth >= 2 => text_ended = true,
            Event::End(_) => {
                if depth == 2
                    && let Some((start, duration, text)) = line.take()
                    && !text.is_empty()
                {
                    let seconds = |value: Option<String>, default: Option<f64>| {
                        match value {
                            Some(value) => value.trim().parse::<f64>().ok(),
                            None => default,
                        }
                        .ok_or_else(|| unparsable("a line's time is not a number".to_string()))
                    };
                    snippets.push(Snippet {
                        text: TAG.replace_all(&decode_references(&text), "").into_owned(),
                        start: seconds(start, None)?,
                        duration: seconds(duration, Some(0.0))?,
                    });
                }
                depth = depth.saturating_sub(1);
            }
            Event::Text(text) if depth == 2 && !text_ended => {
                if let Some((_, _, line_text)) = line.as_mut() {
                    let text = text
                        .xml10_content()
                        .map_err(|error| unparsable(error.to_string()))?;
                    line_text.push_str(&text);
                }
            }
            Event::CData(text) if depth == 2 && !text_ended => {
                if let Some((_, _, line_text)) = line.as_mut() {
                    let text = text
                        .decode()
                        .map_err(|error| unparsable(error.to_string()))?;
                    line_text.push_str(&text);
                }
            }
            Event::GeneralRef(reference) if depth == 2 && !text_ended => {
                let resolved = if reference.is_char_ref() {
                    reference
                        .resolve_char_ref()
                        .ok()
                        .flatten()
                        .map(String::from)
                } else {
                    reference.decode().ok().and_then(|name| {
                        quick_xml::escape::resolve_predefined_entity(&name).map(str::to_string)
                    })
                };
                let resolved =
                    resolved.ok_or_else(|| unparsable("an unknown entity".to_string()))?;
                if let Some((_, _, line_text)) = line.as_mut() {
                    line_text.push_str(&resolved);
                }
            }
            Event::Eof => {
                if depth != 0 {
                    return Err(unparsable(
                        "the document ended before its closing tag".to_string(),
                    ));
                }
                break;
            }
            _ => {}
        }
    }
    Ok(snippets)
}

/// The details a watch page gives in its title, its metadata and its initial data.
pub(super) fn page_details(html: &str) -> VideoDetails {
    let document = Html::parse_document(html);
    let mut metadata: HashMap<String, String> = HashMap::new();
    if let Some(title) = document.select(&TITLE).next() {
        let title: String = title.text().collect();
        if !title.is_empty() {
            metadata.insert("title".to_string(), title);
        }
    }
    for meta in document.select(&META) {
        let meta = meta.value();
        if let Some(key) = METADATA_KEYS
            .iter()
            .find_map(|attribute| meta.attr(attribute))
        {
            let content = meta.attr("content").unwrap_or_default();
            if !key.is_empty() && !content.is_empty() {
                metadata.insert(key.to_string(), content.to_string());
            }
        }
    }
    if let Some(description) = initial_description(&document) {
        metadata.insert("description".to_string(), description);
    }
    let first = |keys: &[&str]| keys.iter().find_map(|key| metadata.get(*key).cloned());
    VideoDetails {
        title: first(&["title", "og:title", "name"]),
        description: first(&["description", "og:description"]),
        views: first(&["interactionCount"]),
        keywords: first(&["keywords"]),
        runtime: first(&["duration"]),
    }
}

/// The full description in the page's initial data, from the first script that has that data.
fn initial_description(document: &Html) -> Option<String> {
    let script: String = document
        .select(&SCRIPT)
        .map(|script| script.text().collect::<String>())
        .find(|script| !script.is_empty() && script.contains("ytInitialData"))?;
    let data = INITIAL_DATA.captures(&script)?.get(1)?;
    let data: Value = serde_json::from_str(data.as_str()).ok()?;
    let description = find_key(&data, "attributedDescriptionBodyText")?;
    let content = description
        .as_object()
        .filter(|description| !description.is_empty())?
        .get("content");
    Some(match content {
        Some(Value::String(content)) => content.clone(),
        Some(content) => content.to_string(),
        None => String::new(),
    })
}

/// The first value under `key` anywhere in `value`, depth first.
fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Array(items) => items.iter().find_map(|item| find_key(item, key)),
        Value::Object(fields) => fields.iter().find_map(|(name, field)| {
            if name == key {
                Some(field)
            } else {
                find_key(field, key).filter(|found| is_truthy(found))
            }
        }),
        _ => None,
    }
}

/// Whether a found value counts as found: not null, false, zero or empty.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

/// `text` with its HTML character references decoded as a browser reads them in text, and
/// nothing else changed.
pub(super) fn decode_references(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    Html::parse_fragment(&text.replace('<', "&lt;"))
        .root_element()
        .text()
        .collect()
}
