use super::*;
use pretty_assertions::assert_eq;

#[test]
fn the_chat_url_drops_an_openai_path() {
    assert_eq!(
        chat_url("http://127.0.0.1:11434/v1/"),
        "http://127.0.0.1:11434/api/chat"
    );
    assert_eq!(chat_url(""), "http://127.0.0.1:11434/api/chat");
    assert_eq!(
        chat_url("https://ollama.com"),
        "https://ollama.com/api/chat"
    );
}

#[test]
fn lines_split_across_chunks_and_respect_the_record_cap() {
    let mut lines = Lines::default();
    assert_eq!(lines.push(b"{\"a\":").ok(), Some(Vec::new()));
    assert_eq!(
        lines.push(b"1}\n{\"b\"").ok(),
        Some(vec!["{\"a\":1}".to_string()])
    );
    assert_eq!(lines.finish().ok().flatten(), Some("{\"b\"".to_string()));
    let mut capped = Lines::default();
    assert!(capped.push(&vec![b'x'; RECORD_MAX_BYTES + 1]).is_err());
}
