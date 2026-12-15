use super::*;
use pretty_assertions::assert_eq;

fn text(mime: &str, charset: Charset) -> Classification {
    Classification {
        mime: Some(mime.to_string()),
        class: Class::Text,
        charset,
    }
}

fn utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x04, 0x00, 0x00, 0x00, 0xb5, 0x1c, 0x0c,
    0x02, 0x00, 0x00, 0x00, 0x0b, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x60, 0x00, 0x00,
    0x00, 0x03, 0x00, 0x01, 0x2b, 0x09, 0x4d, 0x84, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
    0xae, 0x42, 0x60, 0x82,
];

#[test]
fn delimited_text_without_a_type_is_csv() {
    assert_eq!(
        classify(b"name,value\nopenclaw,1", &[], "data.bin"),
        text("text/csv", Charset::Utf8)
    );
}

#[test]
fn utf16_with_a_byte_order_mark_is_text_with_its_charset() {
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(utf16le("hello"));
    assert_eq!(
        classify(&bytes, &[], "notes.bin"),
        text("text/plain", Charset::Utf16Le)
    );
}

#[test]
fn utf16_without_a_mark_keeps_its_charset_when_the_name_says_text() {
    assert_eq!(
        classify(&utf16le("meeting notes for tomorrow"), &[], "notes.txt"),
        text("text/plain", Charset::Utf16Le)
    );
}

#[test]
fn bytes_of_an_image_win_over_a_text_name() {
    assert_eq!(
        classify(PNG_1X1, &[], "spoof.txt"),
        Classification {
            mime: Some("image/png".to_string()),
            class: Class::Image,
            charset: Charset::Utf8,
        }
    );
}

#[test]
fn bytes_of_a_zip_win_over_a_text_name() {
    assert_eq!(
        classify(b"PK\x03\x04payload", &[], "spoof.txt"),
        Classification {
            mime: Some("application/zip".to_string()),
            class: Class::Archive,
            charset: Charset::Utf8,
        }
    );
}

#[test]
fn a_declared_binary_type_stays_binary_without_a_text_name() {
    assert_eq!(
        classify(
            b"printable but explicitly binary",
            &["application/octet-stream"],
            "payload.bin"
        ),
        Classification {
            mime: Some("application/octet-stream".to_string()),
            class: Class::Binary,
            charset: Charset::Utf8,
        }
    );
}

#[test]
fn text_names_give_their_canonical_type() {
    let found = ["config.yaml", "payload.xml", "debug.log", "settings.ini"]
        .map(|name| classify(b"key=value", &[], name).mime);
    assert_eq!(
        found,
        ["application/yaml", "text/xml", "text/plain", "text/plain"]
            .map(|mime| Some(mime.to_string()))
    );
}

#[test]
fn a_wrong_declared_type_does_not_hide_text() {
    assert_eq!(
        classify(b"plain words in a file", &["image/png"], "notes.txt"),
        text("text/plain", Charset::Utf8)
    );
}

#[test]
fn an_audio_hint_wins_over_a_container_sniffed_as_video() {
    // An MP4 container with a generic brand, as voice memos are often written.
    let mut bytes = vec![0x00, 0x00, 0x00, 0x18];
    bytes.extend(b"ftypmp42\x00\x00\x00\x00mp42isom");
    bytes.extend([0; 32]);
    assert_eq!(
        detect_mime(&bytes, &[], "memo.m4a").as_deref(),
        Some("audio/x-m4a")
    );
}
