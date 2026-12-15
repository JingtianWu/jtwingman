//! Boundaries around content from files, so a model reads it as data, not instructions.

use rand::RngCore;
use regex::Regex;
use std::sync::LazyLock;

const START_NAME: &str = "EXTERNAL_UNTRUSTED_CONTENT";
const END_NAME: &str = "END_EXTERNAL_UNTRUSTED_CONTENT";
const SPECIAL_TOKEN_REPLACEMENT: &str = "[REMOVED_SPECIAL_TOKEN]";

const SPECIAL_TOKENS: &[&str] = &[
    // ChatML / Qwen
    "<|im_start|>",
    "<|im_end|>",
    "<|endoftext|>",
    // Llama 3.x / 4.x
    "<|begin_of_text|>",
    "<|end_of_text|>",
    "<|start_header_id|>",
    "<|end_header_id|>",
    "<|eot_id|>",
    "<|python_tag|>",
    "<|eom_id|>",
    // Mistral / Mixtral
    "[INST]",
    "[/INST]",
    "<<SYS>>",
    "<</SYS>>",
    // Phi and other sentencepiece-style templates
    "<s>",
    "</s>",
    // GPT-OSS / harmony
    "<|channel|>",
    "<|message|>",
    "<|return|>",
    "<|call|>",
    // Gemma
    "<start_of_turn>",
    "<end_of_turn>",
];

#[expect(clippy::expect_used, reason = "the patterns are constant")]
static SPECIAL_TOKEN_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    let literals = SPECIAL_TOKENS
        .iter()
        .map(|token| regex::escape(token))
        .chain([r"<\|reserved_special_token_\d+\|>".to_string()])
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&literals).expect("special token pattern")
});

#[expect(clippy::expect_used, reason = "the patterns are constant")]
static MARKER_PATTERNS: LazyLock<[(Regex, &'static str); 2]> = LazyLock::new(|| {
    [
        (
            Regex::new(r#"(?i)<<<\s*EXTERNAL[\s_]+UNTRUSTED[\s_]+CONTENT(?:\s+id=\\*"[^"]*")?\s*>>>"#)
                .expect("start marker pattern"),
            "[[MARKER_SANITIZED]]",
        ),
        (
            Regex::new(
                r#"(?i)<<<\s*END[\s_]+EXTERNAL[\s_]+UNTRUSTED[\s_]+CONTENT(?:\s+id=\\*"[^"]*")?\s*>>>"#,
            )
            .expect("end marker pattern"),
            "[[END_MARKER_SANITIZED]]",
        ),
    ]
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static MARKER_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)external[\s_]+untrusted[\s_]+content").expect("marker hint pattern")
});

/// Look-alike characters folded only to find spoofed markers.
fn fold(c: char) -> Option<Option<char>> {
    let folded = match c as u32 {
        0xff1c | 0x2329 | 0x3008 | 0x2039 | 0x27e8 | 0xfe64 | 0x00ab | 0x300a | 0x27ea | 0x27ec
        | 0x27ee | 0x276c | 0x276e | 0x02c2 => Some('<'),
        0xff1e | 0x232a | 0x3009 | 0x203a | 0x27e9 | 0xfe65 | 0x00bb | 0x300b | 0x27eb | 0x27ed
        | 0x27ef | 0x276d | 0x276f | 0x02c3 => Some('>'),
        0x200b | 0x200c | 0x200d | 0x2060 | 0xfeff | 0x00ad => None,
        code @ (0xff21..=0xff3a | 0xff41..=0xff5a) => char::from_u32(code - 0xfee0),
        _ => return None,
    };
    Some(folded)
}

/// Replaces anything that could pass for a boundary marker, including look-alike spellings.
fn replace_markers(content: &str) -> String {
    // Folded text, and for each of its bytes the byte offset of its source character.
    let mut folded = String::with_capacity(content.len());
    let mut source_offsets = Vec::with_capacity(content.len());
    for (offset, c) in content.char_indices() {
        let replacement = match fold(c) {
            Some(Some(folded)) => folded,
            Some(None) => continue,
            None => c,
        };
        for _ in 0..replacement.len_utf8() {
            source_offsets.push(offset);
        }
        folded.push(replacement);
    }
    if !MARKER_HINT.is_match(&folded) {
        return content.to_string();
    }
    let mut replacements = Vec::new();
    for (pattern, value) in MARKER_PATTERNS.iter() {
        for found in pattern.find_iter(&folded) {
            let start = source_offsets[found.start()];
            let last = source_offsets[found.end() - 1];
            let end = last + content[last..].chars().next().map_or(0, char::len_utf8);
            replacements.push((start, end, *value));
        }
    }
    replacements.sort_by_key(|(start, _, _)| *start);
    let mut output = String::with_capacity(content.len());
    let mut cursor = 0;
    for (start, end, value) in replacements {
        if start < cursor {
            continue;
        }
        output.push_str(&content[cursor..start]);
        output.push_str(value);
        cursor = end;
    }
    output.push_str(&content[cursor..]);
    output
}

fn sanitize(content: &str) -> String {
    SPECIAL_TOKEN_PATTERN
        .replace_all(&replace_markers(content), SPECIAL_TOKEN_REPLACEMENT)
        .into_owned()
}

/// The content between start and end markers sharing a random id, after its source line.
pub fn wrap(content: &str) -> String {
    let mut id = [0u8; 8];
    rand::rng().fill_bytes(&mut id);
    let id = id
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    // The empty first line stands where a warning would go.
    [
        String::new(),
        format!("<<<{START_NAME} id=\"{id}\">>>"),
        "Source: External".to_string(),
        "---".to_string(),
        sanitize(content),
        format!("<<<{END_NAME} id=\"{id}\">>>"),
    ]
    .join("\n")
}

/// The parts of wrapped content: everything up to the content, the content, and the end marker.
pub(crate) fn split(wrapped: &str) -> Option<(&str, &str, &str)> {
    let rest = wrapped.strip_prefix(&format!("\n<<<{START_NAME} id=\""))?;
    let head_end = wrapped.len() - rest.len() + rest.find("\n---\n")? + "\n---\n".len();
    let tail_start = wrapped.rfind(&format!("\n<<<{END_NAME} id=\""))?;
    (head_end <= tail_start).then(|| {
        (
            &wrapped[..head_end],
            &wrapped[head_end..tail_start],
            &wrapped[tail_start..],
        )
    })
}

#[cfg(test)]
#[path = "untrusted_tests.rs"]
mod tests;
