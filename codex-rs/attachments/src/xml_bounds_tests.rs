use std::io::Cursor;
use std::time::Duration;

use pretty_assertions::assert_eq;

use super::*;

/// Every event of `xml`, read with a node limit of 100 bytes.
fn scan(xml: &str) -> Result<(), Refusal> {
    let mut scan = XmlScan::new(
        Cursor::new(xml.as_bytes().to_vec()),
        100,
        Instant::now() + Duration::from_secs(60),
    );
    let mut buf = Vec::new();
    loop {
        if matches!(scan.next(&mut buf)?, Event::Eof) {
            return Ok(());
        }
    }
}

/// The limit moves on at every tag, so a document of many small nodes is read whole, while one
/// node past it stops the read, however many events it arrives in.
#[test]
fn a_node_is_read_no_further_than_one_byte_past_the_limit() {
    let refused = || Err(Refusal::TooMuchText { measured: 101 });
    assert_eq!(
        [
            scan(&format!("<r>{}</r>", "<c>xx</c>".repeat(10_000))),
            scan(&format!("<r>{}</r>", "x".repeat(1000))),
            scan(&format!("<r>{}</r>", "&amp;".repeat(100))),
            scan(&format!("<r>{}</r>", "<!---->".repeat(100))),
            scan(&format!(r#"<r a="{}"/>"#, "x".repeat(1000))),
        ],
        [Ok(()), refused(), refused(), refused(), refused(),]
    );
}
