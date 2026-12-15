//! What a podcast's feed says: its episodes, their titles and the transcripts they publish.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<item\b.*?</item>").expect("item pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<title>(.*?)</title>").expect("title pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static CDATA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<!\[CDATA\[|\]\]>").expect("cdata pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static TRANSCRIPT_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<podcast:transcript\b[^>]*\burl\s*=\s*(?:"([^'"]+)"|'([^'"]+)')[^>]*>"#)
        .expect("transcript tag pattern")
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static TYPE_ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\btype\s*=\s*(?:"([^'"]+)"|'([^'"]+)')"#).expect("type attribute pattern")
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static LATIN_MARKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\p{Script=Latin})\p{M}+").expect("latin marks pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static NOT_A_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{M}\p{N}]+").expect("separator pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static A_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]").expect("word pattern"));

/// The XML entities a feed's attribute values are decoded from, in the order they are decoded.
#[expect(clippy::expect_used, reason = "the patterns are constant")]
static XML_ENTITIES: LazyLock<[(Regex, &str); 6]> = LazyLock::new(|| {
    [
        (r"(?i)&amp;", "&"),
        ("&#38;", "&"),
        (r"(?i)&lt;", "<"),
        (r"(?i)&gt;", ">"),
        (r"(?i)&quot;", "\""),
        (r"(?i)&apos;", "'"),
    ]
    .map(|(pattern, text)| (Regex::new(pattern).expect("entity pattern"), text))
});

/// How far into a page the start of a feed is looked for.
const FEED_HEAD_CHARS: usize = 4096;

/// A transcript an episode publishes: where it is and its MIME type, as the feed names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) url: String,
    pub(super) mime: Option<String>,
}

/// Whether `xml` starts as an RSS or Atom feed.
pub(super) fn looks_like_feed(xml: &str) -> bool {
    let head = xml
        .chars()
        .take(FEED_HEAD_CHARS)
        .collect::<String>()
        .trim_start()
        .to_lowercase();
    head.contains("<rss") || head.contains("<feed")
}

/// Whether any episode in the feed publishes a transcript.
pub(super) fn publishes_transcripts(xml: &str) -> bool {
    xml.to_ascii_lowercase().contains("podcast:transcript")
}

/// The feed's episodes, each as its XML, in the feed's order.
pub(super) fn items(xml: &str) -> Vec<&str> {
    ITEM.find_iter(xml).map(|item| item.as_str()).collect()
}

/// The episode's title, without CDATA markers.
pub(super) fn item_title(item: &str) -> Option<String> {
    let raw = TITLE.captures(item)?.get(1)?.as_str();
    let title = CDATA.replace_all(raw, "").trim().to_string();
    (!title.is_empty()).then_some(title)
}

/// The transcripts the episode publishes, in the feed's order.
pub(super) fn candidates(item: &str) -> Vec<Candidate> {
    TRANSCRIPT_TAG
        .captures_iter(item)
        .filter_map(|captures| {
            let url = captures.get(1).or(captures.get(2))?.as_str().trim();
            if url.is_empty() {
                return None;
            }
            let tag = captures.get(0)?.as_str();
            let mime = TYPE_ATTRIBUTE.captures(tag).and_then(|attribute| {
                attribute
                    .get(1)
                    .or(attribute.get(2))
                    .map(|mime| mime.as_str().trim().to_string())
            });
            Some(Candidate {
                url: decode_xml_entities(url),
                mime,
            })
        })
        .collect()
}

/// `value` with XML's predefined entities decoded.
pub(super) fn decode_xml_entities(value: &str) -> String {
    XML_ENTITIES
        .iter()
        .fold(value.to_string(), |text, (entity, character)| {
            entity.replace_all(&text, *character).into_owned()
        })
}

/// A title as titles are compared: lower case, Latin accents dropped, every run of anything but
/// letters, marks and digits one space; empty when it has no letter or digit.
pub(super) fn normalize_title(value: &str) -> String {
    let decomposed = value.to_lowercase().nfkd().collect::<String>();
    let folded = LATIN_MARKS.replace_all(&decomposed, "${1}");
    let spaced = NOT_A_WORD.replace_all(&folded, " ");
    let normalized = spaced.trim();
    if A_WORD.is_match(normalized) {
        normalized.to_string()
    } else {
        String::new()
    }
}
