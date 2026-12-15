use super::voice_view as entry_voice_view;
use super::*;
use codex_history::entry::NewEntry;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::ResponseItem;
use pretty_assertions::assert_eq;
use serde_json::json;

/// The tests write items in Responses form; the view works on their entries.
fn entry(item: &ResponseItem) -> NewEntry {
    crate::history_entries::new_entries([item.clone()])
        .pop()
        .expect("entry")
}

fn item(entry: NewEntry) -> ResponseItem {
    crate::history_entries::new_entry_item(entry).expect("item")
}

fn voice_view(item_: &ResponseItem) -> ResponseItem {
    item(entry_voice_view(&entry(item_)))
}

fn mark_attachment_texts(item_: &mut ResponseItem, attachments: &[UserInput]) {
    let mut marked = entry(item_);
    super::mark_attachment_texts(&mut marked, attachments);
    *item_ = item(marked);
}

fn block(path: &str, text: &str) -> String {
    format!(
        "<file name=\"doc\" mime=\"text/plain\" path=\"{path}\">\n\n<<<EXTERNAL_UNTRUSTED_CONTENT id=\"00\">>>\nSource: External\n---\n{text}\n<<<END_EXTERNAL_UNTRUSTED_CONTENT id=\"00\">>>\n</file>"
    )
}

fn user_message(parts: &[(&str, serde_json::Value)]) -> ResponseItem {
    serde_json::from_value(json!({
        "type": "message",
        "role": "user",
        "content": parts.iter().map(|(_, part)| part.clone()).collect::<Vec<_>>(),
        "internal_chat_message_metadata_passthrough": {
            "content_item_kinds": parts.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        },
    }))
    .expect("message")
}

fn text(text: &str) -> serde_json::Value {
    json!({"type": "input_text", "text": text})
}

fn label(path: &str) -> serde_json::Value {
    text(&format!("<image name=[Image #1] path=\"{path}\">"))
}

fn image() -> serde_json::Value {
    // A 2x2 grey PNG.
    json!({"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAAAAABX3VL4AAAADklEQVR4nGNgYGBgYAAAAAUAAXpeqz8AAAAASUVORK5CYII=", "detail": "high"})
}

fn texts(item: &ResponseItem) -> Vec<String> {
    match item {
        ResponseItem::Message { content, .. } => content
            .iter()
            .map(|part| match part {
                ContentItem::InputText { text } => text.clone(),
                ContentItem::InputImage { .. } => "<image data>".to_string(),
                other => format!("{other:?}"),
            })
            .collect(),
        other => panic!("message expected: {other:?}"),
    }
}

#[test]
fn only_the_attachment_texts_are_marked() {
    let attachment = block("/data/a/notes.txt", "notes");
    let mut item = user_message(&[
        ("user.text", text("Read this")),
        ("user.text", text(&attachment)),
    ]);
    mark_attachment_texts(
        &mut item,
        &[UserInput::Text {
            text: attachment,
            text_elements: Vec::new(),
        }],
    );
    let kinds = match &item {
        ResponseItem::Message {
            internal_chat_message_metadata_passthrough: Some(metadata),
            ..
        } => metadata.content_item_kinds.clone(),
        _ => None,
    };
    assert_eq!(
        kinds,
        Some(vec![
            ContentItemKind("user.text".to_string()),
            ContentItemKind(ATTACHMENT_CONTENT_KIND.to_string()),
        ])
    );
}

#[test]
fn attachment_text_is_shortened_and_typed_text_is_not() {
    let typed = "x".repeat(4_000);
    let long = block("/data/a/long.txt", &"y".repeat(10_000));
    let item = user_message(&[
        ("user.text", text(&typed)),
        (ATTACHMENT_CONTENT_KIND, text(&long)),
    ]);
    let view = texts(&voice_view(&item));
    let budget = codex_utils_string::approx_bytes_for_tokens(ATTACHMENT_TEXT_TOKENS);
    assert_eq!(
        (
            view[0] == typed,
            view[1].len() < long.len(),
            view[1].len()
                - "<file name=\"doc\" mime=\"text/plain\" path=\"/data/a/long.txt\">\n".len()
                <= budget + 200,
            view[1].contains("characters. Full text: /data/a/long.txt]"),
        ),
        (true, true, true, true)
    );
}

#[test]
fn a_document_keeps_one_page_image_and_names_the_rest() {
    let pdf = "<file name=\"scan.pdf\" mime=\"application/pdf\" path=\"/data/a/scan.pdf\">\n[PDF content rendered to images]\n</file>";
    let item = user_message(&[
        ("user.text", text("What does it say?")),
        (ATTACHMENT_CONTENT_KIND, text(pdf)),
        ("user.text", label("/data/a/scan.pdf.page-1.png")),
        ("user.image", image()),
        ("user.text", text("</image>")),
        ("user.text", label("/data/a/scan.pdf.page-2.png")),
        ("user.image", image()),
        ("user.text", text("</image>")),
        ("user.text", label("/data/b/photo.png")),
        ("user.image", image()),
        ("user.text", text("</image>")),
    ]);
    assert_eq!(
        texts(&voice_view(&item)),
        vec![
            "What does it say?",
            pdf,
            "<image name=[Image #1] path=\"/data/a/scan.pdf.page-1.png\">",
            "<image data>",
            "</image>",
            "[Page images left out here: /data/a/scan.pdf.page-2.png]",
            "<image name=[Image #1] path=\"/data/b/photo.png\">",
            "<image data>",
            "</image>",
        ]
    );
}

#[test]
fn a_message_without_attachments_is_unchanged() {
    let item = user_message(&[
        ("user.text", text(&"z".repeat(10_000))),
        ("user.text", label("/data/a/scan.pdf.page-2.png")),
        ("user.image", image()),
        ("user.text", text("</image>")),
    ]);
    assert_eq!(voice_view(&item), item);
}

#[test]
fn a_tool_result_is_cut_and_its_images_kept() {
    let output: ResponseItem = serde_json::from_value(json!({
        "type": "function_call_output",
        "call_id": "c",
        "output": [
            {"type": "input_text", "text": "a".repeat(3_000)},
            {"type": "input_image", "image_url": "data:image/png;base64,AAAA"},
            {"type": "input_text", "text": "b".repeat(3_000)},
        ],
    }))
    .expect("output");
    let ResponseItem::FunctionCallOutput { output: view, .. } = voice_view(&output) else {
        panic!("function call output expected");
    };
    let items = view.content_items().unwrap_or_default();
    let text = match &items[0] {
        FunctionCallOutputContentItem::InputText { text } => text.clone(),
        _ => String::new(),
    };
    assert_eq!(
        (
            items.len(),
            text.len().div_ceil(4) <= TOOL_RESULT_TOKENS,
            text.starts_with('a') && text.ends_with('b'),
            matches!(items[1], FunctionCallOutputContentItem::InputImage { .. }),
        ),
        (2, true, true, true)
    );
}
