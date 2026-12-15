use super::*;
use crate::render::Cut;
use crate::render::DocumentPartial;
use crate::render::FileBlock;
use crate::render::Outcome;
use crate::render::TextExtent;
use pretty_assertions::assert_eq;
use std::path::Path;

fn document(name: &str, text: &str, cut: Option<Cut>) -> String {
    partial_document(name, text, cut, DocumentPartial::default())
}

fn partial_document(name: &str, text: &str, cut: Option<Cut>, partial: DocumentPartial) -> String {
    render::file_block(&FileBlock {
        name,
        mime: Some("text/plain"),
        path: &Path::new("/data").join(name),
        full_text: None,
        outcome: &Outcome::Extracted {
            text: text.to_string(),
            cut,
            partial,
        },
    })
}

fn wrapped_text(block: &str) -> &str {
    parts(block).expect("parts").text
}

#[test]
fn short_texts_stay_whole_and_a_long_one_keeps_its_start_within_the_rest() {
    let short = document("short.txt", "brief", None);
    let long = document("long.txt", &"x".repeat(5_000), None);
    let shortened = shorten_attachment_texts(&[&long, &short], 400);
    let long_shown = &shortened[0];
    let note = long_shown
        .lines()
        .rev()
        .nth(1)
        .expect("note before the close");
    let shown = wrapped_text(long_shown).trim_end_matches('\n');
    assert_eq!(
        (
            shortened[1].as_str(),
            shown.len() + note.len() <= 400 - "brief".len(),
            shown.chars().all(|c| c == 'x'),
            note.to_string(),
        ),
        (
            short.as_str(),
            true,
            true,
            format!(
                "[Shown: the first {} of 5000 characters. Full text: /data/long.txt]",
                shown.len()
            ),
        )
    );
}

#[test]
fn the_note_follows_the_untrusted_content() {
    let long = document("long.txt", &"x".repeat(5_000), None);
    let shortened = &shorten_attachment_texts(&[&long], 300)[0];
    let end_marker = shortened
        .find("\n<<<END_EXTERNAL_UNTRUSTED_CONTENT")
        .expect("end marker");
    let note = shortened.find("\n[Shown:").expect("note");
    assert_eq!(
        (end_marker < note, shortened.ends_with("]\n</file>")),
        (true, true)
    );
}

#[test]
fn a_record_already_cut_reports_the_whole_length_once() {
    let long = document(
        "long.txt",
        &"y".repeat(3_000),
        Some(Cut {
            shown_chars: 3_000,
            total_chars: 90_000,
            extent: TextExtent::Whole,
        }),
    );
    let shortened = &shorten_attachment_texts(&[&long], 500)[0];
    assert_eq!(
        (
            shortened.matches("[Shown:").count(),
            shortened.contains(" of 90000 characters. Full text: /data/long.txt]"),
        ),
        (1, true)
    );
}

#[test]
fn a_record_cut_at_the_extraction_cap_keeps_its_wording_once() {
    let long = partial_document(
        "book.pdf",
        &"y".repeat(3_000),
        Some(Cut {
            shown_chars: 3_000,
            total_chars: 200_000,
            extent: TextExtent::ExtractionCapped,
        }),
        DocumentPartial {
            text_truncated: true,
            ..DocumentPartial::default()
        },
    );
    let shortened = &shorten_attachment_texts(&[&long], 500)[0];
    assert_eq!(
        (
            shortened.matches("[Shown:").count(),
            shortened.contains(" of 200000 extracted characters. Extracted text: /data/book.pdf]"),
            shortened.contains("[Partial document: text truncated.]\n"),
        ),
        (1, true, true)
    );
}

#[test]
fn a_document_opening_with_its_partial_notice_is_still_shortened() {
    let long = partial_document(
        "scan.pdf",
        &"z".repeat(5_000),
        None,
        DocumentPartial {
            pages: Some((20, 45)),
            ..DocumentPartial::default()
        },
    );
    let shortened = &shorten_attachment_texts(&[&long], 400)[0];
    assert_eq!(
        (
            shortened.len() < long.len(),
            shortened.lines().nth(1),
            shortened.ends_with(" of 5000 characters. Full text: /data/scan.pdf]\n</file>"),
        ),
        (
            true,
            Some("[Partial document: 20 of 45 pages processed.]"),
            true
        )
    );
}

#[test]
fn a_transcript_is_cut_like_a_document_and_points_to_its_saved_text() {
    let block = render::file_block(&FileBlock {
        name: "memo.m4a",
        mime: Some("audio/x-m4a"),
        path: Path::new("/data/memo.m4a"),
        full_text: Some(Path::new("/data/memo.m4a.txt")),
        outcome: &Outcome::Transcript {
            text: render::transcript_section(&"word ".repeat(400), None),
            cut: None,
        },
    });
    let shortened = &shorten_attachment_texts(&[&block], 200)[0];
    assert_eq!(
        (
            shortened.starts_with(
                "<file name=\"memo.m4a\" mime=\"audio/x-m4a\" path=\"/data/memo.m4a\" full-text=\"/data/memo.m4a.txt\">\n[Audio]\nTranscript:\nword word"
            ),
            shortened.ends_with(" of 2000 characters. Full text: /data/memo.m4a.txt]\n</file>"),
        ),
        (true, true)
    );
}

#[test]
fn markers_and_other_text_come_back_unchanged() {
    let marker = render::file_block(&FileBlock {
        name: "clip.mov",
        mime: Some("video/quicktime"),
        path: Path::new("/data/clip.mov"),
        full_text: None,
        outcome: &Outcome::NoModel {
            capability: "video",
        },
    });
    let texts = [marker.as_str(), "<image [Image #1] path=\"/x.png\">"];
    assert_eq!(
        shorten_attachment_texts(&texts, 10),
        texts.map(str::to_string).to_vec()
    );
}

#[test]
fn a_block_names_its_stored_copy() {
    let block = document("a&b.txt", "text", None);
    assert_eq!(
        (block_path(&block), block_path("plain words")),
        (Some(PathBuf::from("/data/a&b.txt")), None)
    );
}
