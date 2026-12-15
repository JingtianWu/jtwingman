use std::io::Write as _;
use std::time::Duration;

use calamine::Reader;
use pretty_assertions::assert_eq;

use super::xml_bounds::check_xlsx_within;
use super::*;

fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

fn record(typ: u16, data: &[u8]) -> Vec<u8> {
    let mut bytes = typ.to_le_bytes().to_vec();
    bytes.extend_from_slice(&(data.len() as u16).to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

fn number(row: u16, col: u16) -> Vec<u8> {
    let mut data = row.to_le_bytes().to_vec();
    data.extend_from_slice(&col.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&1.0f64.to_le_bytes());
    record(0x0203, &data)
}

/// A BIFF8 workbook stream with one sheet holding `sheet_records`, inside a compound file.
fn xls(sheet_records: &[Vec<u8>]) -> Vec<u8> {
    xls_with_globals(&[], sheet_records)
}

/// [`xls`], with `globals` (such as a code page or a shared-string table) before the sheet's
/// entry in the workbook globals.
fn xls_with_globals(globals: &[Vec<u8>], sheet_records: &[Vec<u8>]) -> Vec<u8> {
    let bof = |kind: u16| {
        let mut data = 0x0600u16.to_le_bytes().to_vec();
        data.extend_from_slice(&kind.to_le_bytes());
        data.extend_from_slice(&[0; 12]);
        record(0x0809, &data)
    };
    let name = b"Sheet1";
    let bound_sheet = |position: u32| {
        let mut data = position.to_le_bytes().to_vec();
        data.extend_from_slice(&[0, 0, name.len() as u8, 0]);
        data.extend_from_slice(name);
        record(0x0085, &data)
    };
    let globals_length = bof(0x0005).len()
        + globals.iter().map(Vec::len).sum::<usize>()
        + bound_sheet(0).len()
        + record(0x000A, &[]).len();
    let mut stream = bof(0x0005);
    for global in globals {
        stream.extend_from_slice(global);
    }
    stream.extend(bound_sheet(globals_length as u32));
    stream.extend(record(0x000A, &[]));
    stream.extend(bof(0x0010));
    for sheet_record in sheet_records {
        stream.extend_from_slice(sheet_record);
    }
    stream.extend(record(0x000A, &[]));
    // Past the mini-stream cutoff, so the stream lives in ordinary sectors.
    stream.resize(stream.len().max(5000), 0);
    // Version 3, with 512-byte sectors, as Excel writes XLS files. calamine's compound-file reader
    // refuses a version 4 file whose root holds no mini stream, which this one would be.
    let mut file =
        cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new()))
            .expect("compound file");
    file.create_stream("Workbook")
        .and_then(|mut created| created.write_all(&stream))
        .expect("workbook stream");
    file.flush().expect("flush");
    file.into_inner().into_inner()
}

/// An ODS package whose one sheet holds `rows`.
pub(crate) fn ods(rows: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("mimetype", options).expect("mimetype");
    zip.write_all(b"application/vnd.oasis.opendocument.spreadsheet")
        .expect("mimetype");
    zip.start_file("META-INF/manifest.xml", options)
        .expect("manifest");
    zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#)
        .expect("manifest");
    zip.start_file("content.xml", options).expect("content");
    write!(
        zip,
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="Sheet1">{rows}</table:table></office:spreadsheet></office:body></office:document-content>"#
    )
    .expect("content");
    zip.finish().expect("zip").into_inner()
}

#[test]
fn an_xls_sheet_is_measured_from_its_first_to_its_last_cell() {
    assert_eq!(
        (
            check_xls(&xls(&[number(0, 0), number(30, 4)]), later()),
            // 60,001 rows by 256 columns would be built from two cells.
            check_xls(&xls(&[number(0, 0), number(60_000, 255)]), later()),
        ),
        (Ok(()), Err(Refusal::TooManyCells))
    );
}

#[test]
fn xls_cached_strings_contribute_their_formula_position_to_the_bounds() {
    // Without a preceding Formula record, calamine places a cached String at A1.
    let cached = record(0x0207, &[1, 0, 0, b'x']);
    let small = xls(&[cached.clone(), number(2, 3)]);
    let mut workbook = calamine::open_workbook_from_rs::<calamine::Xls<_>, _>(Cursor::new(&small))
        .expect("workbook");
    let range = workbook.worksheet_range("Sheet1").expect("sheet");
    assert_eq!((range.start(), range.end()), (Some((0, 0)), Some((2, 3))));
    assert_eq!(
        (
            check_xls(&small, later()),
            check_xls(&xls(&[cached, number(60_000, 255)]), later()),
        ),
        (Ok(()), Err(Refusal::TooManyCells))
    );
}

#[test]
fn xls_workbook_streams_in_nested_storages_are_measured() {
    let nested = |row, col| {
        let bytes = xls(&[number(0, 0), number(row, col)]);
        let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).expect("compound file");
        let mut stream = Vec::new();
        file.open_stream("Workbook")
            .expect("stream")
            .read_to_end(&mut stream)
            .expect("read stream");
        file.remove_stream("Workbook").expect("remove stream");
        file.create_storage("Nested").expect("storage");
        file.create_stream("Nested/Workbook")
            .expect("nested stream")
            .write_all(&stream)
            .expect("write stream");
        file.flush().expect("flush");
        file.into_inner().into_inner()
    };
    let small = nested(2, 3);
    let mut workbook = calamine::open_workbook_from_rs::<calamine::Xls<_>, _>(Cursor::new(&small))
        .expect("workbook");
    let range = workbook.worksheet_range("Sheet1").expect("sheet");
    assert_eq!((range.start(), range.end()), (Some((0, 0)), Some((2, 3))));
    assert_eq!(
        (
            check_xls(&small, later()),
            check_xls(&nested(60_000, 255), later())
        ),
        (Ok(()), Err(Refusal::TooManyCells))
    );
}

#[test]
fn ods_string_typed_empty_cells_count_toward_the_bound() {
    let rows = |repeats| {
        format!(
            r#"<table:table-row table:number-rows-repeated="{repeats}"><table:table-cell office:value-type="string" table:number-columns-repeated="256"/></table:table-row>"#
        )
    };
    let small = ods(&rows(2));
    let mut workbook = calamine::open_workbook_from_rs::<calamine::Ods<_>, _>(Cursor::new(&small))
        .expect("workbook");
    let range = workbook.worksheet_range("Sheet1").expect("sheet");
    assert_eq!(range.get_size(), (2, 256));
    assert_eq!(
        check_ods(&ods(&rows(60_000)), later()),
        Err(Refusal::TooManyCells)
    );
}

#[tokio::test]
async fn ods_repeated_empty_elements_do_not_fill_the_sheet() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("empty.ods");
    for cell in [
        r#"<table:table-cell table:number-columns-repeated="16384"/>"#,
        r#"<table:table-cell table:number-columns-repeated="16384"></table:table-cell>"#,
        r#"<table:table-cell table:number-columns-repeated="16384" table:formula=""></table:table-cell>"#,
    ] {
        let bytes = ods(&format!(
            r#"<table:table-row table:number-rows-repeated="1048576">{cell}</table:table-row>"#
        ));
        std::fs::write(&path, bytes).expect("workbook");
        let document = crate::read_document(&path, None)
            .await
            .expect("read")
            .expect("document");
        assert_eq!(document.text, "# ── Sheet: Sheet1 ──\n(empty)\n");
    }
}

#[test]
fn an_xls_dimensions_record_is_measured_as_calamine_reserves_it() {
    let mut huge = 0u32.to_le_bytes().to_vec();
    huge.extend_from_slice(&4_000_000u32.to_le_bytes());
    huge.extend_from_slice(&0u16.to_le_bytes());
    huge.extend_from_slice(&200u16.to_le_bytes());
    huge.extend_from_slice(&0u16.to_le_bytes());
    // A last row before the first wraps, as the released reader's arithmetic does.
    let mut reversed = 9u32.to_le_bytes().to_vec();
    reversed.extend_from_slice(&3u32.to_le_bytes());
    reversed.extend_from_slice(&0u16.to_le_bytes());
    reversed.extend_from_slice(&2u16.to_le_bytes());
    reversed.extend_from_slice(&0u16.to_le_bytes());
    assert_eq!(
        (
            check_xls(&xls(&[record(0x0200, &huge), number(0, 0)]), later()),
            check_xls(&xls(&[record(0x0200, &reversed), number(0, 0)]), later()),
        ),
        (Err(Refusal::TooManyCells), Err(Refusal::TooManyCells))
    );
}

#[test]
fn ods_rows_are_measured_as_they_are_pushed_and_rebuilt() {
    let filled = r#"<table:table-cell office:value-type="float" office:value="1"/>"#;
    let wide = r#"<table:table-row><table:table-cell office:value-type="float" office:value="1" table:number-columns-repeated="16384"/></table:table-row>"#;
    let small = format!("<table:table-row>{filled}{filled}</table:table-row>").repeat(10);
    // LibreOffice's trailing rows: a million repeated rows of repeated empty cells.
    let trailing = r#"<table:table-row table:number-rows-repeated="1048000"><table:table-cell table:number-columns-repeated="1024"/></table:table-row>"#;
    let tall = format!(
        r#"<table:table-row>{filled}</table:table-row><table:table-row table:number-rows-repeated="1000000"><table:table-cell/></table:table-row><table:table-row><table:table-cell table:number-columns-repeated="300"/>{filled}</table:table-row>"#
    );
    assert_eq!(
        (
            check_ods(&ods(&format!("{small}{trailing}")), later()),
            // 400 rows of 16,384 filled cells each are pushed before the sheet is rebuilt.
            check_ods(&ods(&wide.repeat(400)), later()),
            // Two filled cells a million rows and 300 columns apart are rebuilt into that area.
            check_ods(&ods(&tall), later()),
        ),
        (
            Ok(()),
            Err(Refusal::TooManyCells),
            Err(Refusal::TooManyCells)
        )
    );
}

#[test]
fn real_workbooks_fit() {
    let fixtures: [&[u8]; 4] = [
        include_bytes!("../tests/fixtures/date.xls"),
        include_bytes!("../tests/fixtures/any_sheets.xls"),
        include_bytes!("../tests/fixtures/date.ods"),
        include_bytes!("../tests/fixtures/any_sheets.ods"),
    ];
    for bytes in fixtures {
        assert_eq!(
            (check_xls(bytes, later()), check_ods(bytes, later())),
            (Ok(()), Ok(()))
        );
    }
}

#[test]
fn a_measure_past_its_deadline_stops() {
    let rows = r#"<table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row>"#
        .repeat(10_000);
    assert_eq!(
        check_ods(&ods(&rows), Instant::now() - Duration::from_secs(1)),
        Err(Refusal::TimedOut)
    );
}

/// Through the document reader, a sheet too large to build is refused with that reason.
#[tokio::test]
async fn sheets_too_large_to_build_are_refused_unread() {
    let filled = r#"<table:table-row><table:table-cell office:value-type="float" office:value="1" table:number-columns-repeated="16384"/></table:table-row>"#;
    let dir = tempfile::tempdir().expect("temp dir");
    let mut refusals = Vec::new();
    for (name, bytes) in [
        ("wide.xls", xls(&[number(0, 0), number(60_000, 255)])),
        ("wide.ods", ods(&filled.repeat(400))),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("workbook");
        refusals.push(matches!(
            crate::read_document(&path, None).await,
            Err(crate::DocumentError::SheetTooLarge {
                limit: MAX_BUILT_CELLS
            })
        ));
    }
    assert_eq!(refusals, vec![true, true]);
}

const MIB: u64 = 1024 * 1024;

/// A package with the relationships calamine's XLSX and XLSB readers start from, and `parts`.
fn xlsx_parts(parts: &[(&str, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("_rels/.rels", options)
        .expect("relationships");
    zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)
        .expect("relationships");
    for (name, text) in parts {
        zip.start_file(*name, options).expect("part");
        zip.write_all(text.as_bytes()).expect("part");
    }
    zip.finish().expect("zip").into_inner()
}

fn shared_strings(attributes: &str, items: &str) -> Vec<u8> {
    xlsx_parts(&[(
        "xl/sharedStrings.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" {attributes}>{items}</sst>"#
        ),
    )])
}

fn sheet(sheet_data: &str) -> Vec<u8> {
    xlsx_parts(&[(
        "xl/worksheets/sheet1.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{sheet_data}</sheetData></worksheet>"#
        ),
    )])
}

/// Calamine copies a repeated cell's value and formula once per repeated column as it reads the
/// row, and the row once per repeat as it rebuilds the sheet. Within the cell bound, a cell of a
/// few hundred bytes, deflated, can ask for gigabytes of copies.
#[test]
fn ods_repeated_strings_are_measured_by_their_bytes() {
    let row = |repeats: u64, cell: &str| {
        format!(
            r#"<table:table-row table:number-rows-repeated="{repeats}">{cell}</table:table-row>"#
        )
    };
    let text = "x".repeat(100_000);
    let formula = format!("of:={}", "1".repeat(99_996));
    let tall = "y".repeat(60_000);
    let measures = [
        // A 100 KB string in 16,384 columns and 300 rows: 4.9 million cells.
        row(
            300,
            &format!(
                r#"<table:table-cell office:value-type="string" table:number-columns-repeated="16384"><text:p>{text}</text:p></table:table-cell>"#
            ),
        ),
        row(
            1,
            &format!(
                r#"<table:table-cell office:value-type="string" office:string-value="{text}" table:number-columns-repeated="16384"/>"#
            ),
        ),
        row(
            1,
            &format!(
                r#"<table:table-cell office:value-type="float" office:value="1" table:formula="{formula}" table:number-columns-repeated="16384"/>"#
            ),
        ),
        // Two billion spaces from one element.
        row(
            1,
            r#"<table:table-cell office:value-type="string"><text:p><text:s text:c="2000000000"/></text:p></table:table-cell>"#,
        ),
        // A 60 KB string in one column, its row pushed once and copied for each of 1,000 rows.
        row(
            1000,
            &format!(
                r#"<table:table-cell office:value-type="string"><text:p>{tall}</text:p></table:table-cell>"#
            ),
        ),
        row(
            100,
            &format!(
                r#"<table:table-cell office:value-type="string"><text:p>{tall}</text:p></table:table-cell>"#
            ),
        ),
    ]
    .map(|rows| check_ods(&ods(&rows), later()));
    let refused = |measured| Err(Refusal::TooMuchText { measured });
    assert_eq!(
        measures,
        [
            refused(100_000 * 16_384),
            refused(100_000 * 16_384),
            refused(100_000 * 16_384),
            refused(2_000_000_000),
            refused(60_000 * 1_001),
            Ok(()),
        ]
    );
}

/// A node, however many events it arrives in, is read no further than one byte past the limit:
/// a text node, a tag with a long attribute, entity references or comments between two tags.
#[test]
fn a_huge_xml_node_is_refused_before_it_is_read_whole() {
    let node = "x".repeat(2 * MIB as usize);
    let entities = "&amp;".repeat(300_000);
    let comments = "<!---->".repeat(200_000);
    let float_cell = ods(&format!(
        r#"<table:table-row><table:table-cell office:value-type="float" office:value="1"><text:p>{node}</text:p></table:table-cell></table:table-row>"#
    ));
    let attribute = ods(&format!(
        r#"<table:table-row><table:table-cell office:value-type="string" office:string-value="{node}"/></table:table-row>"#
    ));
    // Outside any cell, so only the node's own length counts.
    let ods_entities = ods(&format!("<text:p>{entities}</text:p>"));
    let inline = sheet(&format!(
        r#"<row r="1"><c r="A1" t="inlineStr"><is><t>{node}</t></is></c></row>"#
    ));
    let sheet_entities = sheet(&format!("<extLst>{entities}</extLst>"));
    let sheet_comments = sheet(&format!("<extLst>{comments}</extLst>"));
    let shared = shared_strings("", &format!("<si><t>{node}</t></si>"));
    let measures = vec![
        check_ods_within(&float_cell, later(), MIB),
        check_ods_within(&attribute, later(), MIB),
        check_ods_within(&ods_entities, later(), MIB),
        check_xlsx_within(&inline, later(), MIB),
        check_xlsx_within(&sheet_entities, later(), MIB),
        check_xlsx_within(&sheet_comments, later(), MIB),
        check_xlsx_within(&shared, later(), MIB),
    ];
    assert_eq!(
        measures,
        (0..7)
            .map(|_| Err(Refusal::TooMuchText { measured: MIB + 1 }))
            .collect::<Vec<_>>()
    );
}

/// Calamine gathers a cell's text across tags: an inline string's rich-text runs, an ODS string
/// cell's paragraphs. A cell's content may not pass the limit in all, however small its nodes.
#[test]
fn a_cells_content_is_bounded_across_its_tags() {
    let runs = "<r><t>xxxxxxxxxx</t></r>".repeat(100_000);
    let paragraphs = "<text:p>xxxxxxxxxx</text:p>".repeat(100_000);
    let measured = |result| match result {
        Err(Refusal::TooMuchText { measured }) => measured,
        other => panic!("not refused for its text: {other:?}"),
    };
    let rich = measured(check_xlsx_within(
        &sheet(&format!(
            r#"<row r="1"><c r="A1" t="inlineStr"><is>{runs}</is></c></row>"#
        )),
        later(),
        MIB,
    ));
    let ods_cell = measured(check_ods_within(
        &ods(&format!(
            r#"<table:table-row><table:table-cell office:value-type="string">{paragraphs}</table:table-cell></table:table-row>"#
        )),
        later(),
        MIB,
    ));
    // Each is refused at the first event past the limit; no event here is longer than 10 bytes.
    assert_eq!(
        [rich, ods_cell].map(|measured| (MIB + 1..=MIB + 10).contains(&measured)),
        [true, true]
    );
}

/// Calamine holds every shared string when an XLSX workbook opens, after reserving a `String`
/// for each item the `sst` element declares.
#[test]
fn xlsx_shared_strings_are_measured_before_calamine_holds_them() {
    let string = std::mem::size_of::<String>() as u64;
    let declared = shared_strings(r#"uniqueCount="1000000000000000""#, "<si><t>a</t></si>");
    let item = format!("<si><t>{}</t></si>", "x".repeat(1000));
    let many = shared_strings("", &item.repeat(2000));
    let held = match check_xlsx_within(&many, later(), MIB) {
        Err(Refusal::TooMuchText { measured }) => measured,
        other => panic!("not refused for its text: {other:?}"),
    };
    // Phonetic runs are not part of the string calamine keeps.
    let phonetic = shared_strings(
        "",
        &format!("<si><t>a</t><rPh><t>{}</t></rPh></si>", "x".repeat(1000)).repeat(2000),
    );
    assert_eq!(
        (
            check_xlsx(&declared, later()),
            held > MIB && held <= MIB + 1000 + string,
            check_xlsx_within(&phonetic, later(), MIB),
            check_xlsx(
                &shared_strings(r#"count="3" uniqueCount="3""#, &item.repeat(3)),
                later()
            ),
        ),
        (
            Err(Refusal::TooMuchText {
                measured: 1_000_000_000_000_000 * string
            }),
            true,
            Ok(()),
            Ok(()),
        )
    );
}

#[test]
fn real_xlsx_and_xlsb_workbooks_fit() {
    let fixtures: [&[u8]; 8] = [
        include_bytes!("../tests/fixtures/any_sheets.xlsx"),
        include_bytes!("../tests/fixtures/any_sheets.xlsb"),
        include_bytes!("../tests/fixtures/date.xlsx"),
        include_bytes!("../tests/fixtures/date_1904.xlsx"),
        include_bytes!("../tests/fixtures/errors.xlsx"),
        include_bytes!("../tests/fixtures/issue3.xlsm"),
        include_bytes!("../tests/fixtures/issue221.xlsm"),
        include_bytes!("../tests/fixtures/pass_protected.xlsx"),
    ];
    assert_eq!(
        fixtures.map(|bytes| check_xlsx(bytes, later())),
        [(); 8].map(|()| Ok(()))
    );
}

#[test]
fn xlsx_sheet_targets_are_bounded_regardless_of_extension() {
    for target in ["worksheets/sheet1.dat", "/XL/WORKSHEETS/SHEET1.DAT"] {
        let text = "x".repeat(2048);
        let bytes = xlsx_parts(&[
            ("xl/workbook.xml", r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#.to_string()),
            ("xl/_rels/workbook.xml.rels", format!(r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="{target}"/></Relationships>"#)),
            ("xl/worksheets/sheet1.dat", format!(r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{text}</t></is></c></row></sheetData></worksheet>"#)),
        ]);
        // The reader follows this relationship even though its target has no XML suffix.
        let mut workbook =
            calamine::open_workbook_from_rs::<calamine::Xlsx<_>, _>(Cursor::new(&bytes))
                .expect("workbook");
        assert_eq!(
            workbook
                .worksheet_range("Sheet1")
                .expect("sheet")
                .get_value((0, 0)),
            Some(&calamine::Data::String(text))
        );
        assert_eq!(
            check_xlsx_within(&bytes, later(), 1024),
            Err(Refusal::TooMuchText { measured: 1025 })
        );
    }
}

/// Through the document reader, a workbook whose text would pass the limit is refused as too
/// large before calamine opens it.
#[tokio::test]
async fn workbooks_whose_text_is_too_large_are_refused_unread() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut refusals = Vec::new();
    for (name, bytes) in [
        // A 60 KB string in 1,024 repeated columns: 61 MB of copies.
        (
            "repeated.ods",
            ods(&format!(
                r#"<table:table-row><table:table-cell office:value-type="string" office:string-value="{}" table:number-columns-repeated="1024"/></table:table-row>"#,
                "x".repeat(60_000)
            )),
        ),
        // Room for three million shared strings, reserved before any is read.
        (
            "declared.xlsx",
            shared_strings(r#"uniqueCount="3000000""#, "<si><t>a</t></si>"),
        ),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("workbook");
        refusals.push(match crate::read_document(&path, None).await {
            Err(crate::DocumentError::TooLarge { size, limit }) => Some((size, limit)),
            _ => None,
        });
    }
    assert_eq!(
        refusals,
        vec![
            Some((60_000 * 1024, crate::MAX_FILE_BYTES)),
            Some((
                3_000_000 * std::mem::size_of::<String>() as u64,
                crate::MAX_FILE_BYTES
            )),
        ]
    );
}

/// An SST record of compressed (one byte per character) strings.
fn sst(strings: &[&str]) -> Vec<u8> {
    let mut data = (strings.len() as u32).to_le_bytes().to_vec();
    data.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    for string in strings {
        data.extend_from_slice(&(string.len() as u16).to_le_bytes());
        data.push(0);
        data.extend_from_slice(string.as_bytes());
    }
    record(0x00FC, &data)
}

fn label_sst(row: u16, index: u32) -> Vec<u8> {
    let mut data = row.to_le_bytes().to_vec();
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&index.to_le_bytes());
    record(0x00FD, &data)
}

/// Calamine's XLS reader copies a shared string into every `LabelSst` cell that shows it, as it
/// builds the sheet when the workbook opens. A 60,000-character string shown in 900 cells is
/// 54 MB of copies from a file of 73 KB.
#[test]
fn xls_shared_strings_are_measured_with_each_cell_that_copies_them() {
    let long = "x".repeat(60_000);
    let cells = |count: u16| (0..count).map(|row| label_sst(row, 0)).collect::<Vec<_>>();
    // The table holds the string in a `String` of its length; each cell adds a copy.
    let table = std::mem::size_of::<String>() as u64 + 60_000;
    let short = "y".repeat(10_000);
    let code_page_1252 = record(0x0042, &1252u16.to_le_bytes());
    // Read back by calamine, the table and its cells are what the measure assumes.
    let small = xls_with_globals(&[sst(&["abc"])], &cells(3));
    let mut workbook = calamine::open_workbook_from_rs::<calamine::Xls<_>, _>(Cursor::new(&small))
        .expect("workbook");
    let range = workbook.worksheet_range("Sheet1").expect("sheet");
    assert_eq!(
        range
            .used_cells()
            .map(|(.., cell)| cell.to_string())
            .collect::<Vec<_>>(),
        vec!["abc"; 3]
    );
    assert_eq!(
        [
            check_xls(&xls_with_globals(&[sst(&[&long])], &cells(900)), later()),
            check_xls(&xls_with_globals(&[sst(&[&long])], &cells(800)), later()),
            check_xls(&xls_with_globals(&[sst(&[&short])], &cells(1000)), later()),
        ],
        [
            // Refused at the 873rd copy, the first past the limit.
            Err(Refusal::TooMuchText {
                measured: table + 873 * 60_000
            }),
            Ok(()),
            Ok(()),
        ]
    );
    // In another code page each byte the decoder is given counts as three bytes of text, two
    // bytes per character: 60,000 for each copy of the 10,000-character string.
    assert!(matches!(
        check_xls(
            &xls_with_globals(&[code_page_1252, sst(&[&short])], &cells(1000)),
            later()
        ),
        Err(Refusal::TooMuchText { .. })
    ));
}

/// A record type or length as an XLSB part writes it: seven bits a byte, low bits first.
fn xlsb_number(mut value: u32, bytes: usize) -> Vec<u8> {
    let mut written = Vec::new();
    for at in 0..bytes {
        let more = at + 1 < bytes;
        written.push((value & 0x7F) as u8 | if more { 0x80 } else { 0 });
        value >>= 7;
    }
    written
}

/// An XLSB package whose shared strings declare `count` items and hold `items`, each given as
/// its declared length and its data. The XLSB reader opens the shared strings first, needing no
/// package relationships.
fn xlsb_shared_strings(count: u32, items: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut part = xlsb_number(0x009F, 2);
    part.extend(xlsb_number(8, 1));
    part.extend_from_slice(&count.to_le_bytes());
    part.extend_from_slice(&count.to_le_bytes());
    for (len, data) in items {
        part.extend(xlsb_number(0x0013, 1));
        part.extend(xlsb_number(*len, 4));
        part.extend_from_slice(data);
    }
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("xl/sharedStrings.bin", options)
        .expect("shared strings");
    zip.write_all(&part).expect("shared strings");
    zip.finish().expect("zip").into_inner()
}

/// One shared-string item: no rich text or phonetics, then the characters as UTF-16.
fn xlsb_item(text: &str) -> (u32, Vec<u8>) {
    let mut data = vec![0];
    data.extend_from_slice(&(text.len() as u32).to_le_bytes());
    data.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    (data.len() as u32, data)
}

/// Calamine's XLSB reader holds every shared string when it opens a workbook, and sizes its
/// buffer to each record's declared length before reading the record.
#[test]
fn xlsb_shared_strings_are_measured_before_the_workbook_opens() {
    let text = "x".repeat(1000);
    let items = vec![xlsb_item(&text); 2000];
    // Each string is held in the `String` UTF-16 decoding gives it.
    let wide = text
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let item = std::mem::size_of::<String>() as u64
        + encoding_rs::UTF_16LE
            .decode(&wide)
            .0
            .into_owned()
            .capacity() as u64;
    let held = match check_xlsx_within(&xlsb_shared_strings(2000, &items), later(), MIB) {
        Err(Refusal::TooMuchText { measured }) => measured,
        other => panic!("not refused for its text: {other:?}"),
    };
    assert_eq!(
        (
            held,
            // Only as many items as the table declares are read.
            check_xlsx_within(&xlsb_shared_strings(3, &items), later(), MIB),
            // A 100 MB record announced in a file of a few hundred bytes.
            check_xlsx(
                &xlsb_shared_strings(1, &[(100_000_000, Vec::new())]),
                later()
            ),
            check_xlsx(&xlsb_shared_strings(3, &items[..3]), later()),
        ),
        (
            (MIB / item + 1) * item,
            Ok(()),
            Err(Refusal::TooMuchText {
                measured: 100_000_000
            }),
            Ok(()),
        )
    );
}

/// A package holding `parts` as they are given, with no added package relationships.
fn workbook_parts(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, bytes) in parts {
        zip.start_file(*name, options).expect("part");
        zip.write_all(bytes).expect("part");
    }
    zip.finish().expect("zip").into_inner()
}

/// XLSB records of `typ` with no data, `times` over.
fn xlsb_records(typ: u32, times: u64) -> Vec<u8> {
    let mut one = xlsb_number(typ, if typ < 0x80 { 1 } else { 2 });
    one.extend(xlsb_number(0, 1));
    one.repeat(times as usize)
}

#[test]
fn xlsb_style_scans_check_the_deadline_between_unrecognized_types() {
    let bytes = workbook_parts(&[(
        "xl/styles.bin",
        xlsb_records(0x0000, u64::from(CHECK_EVERY)),
    )]);
    let past = Instant::now() - Duration::from_secs(1);
    assert_eq!(check_xlsx(&bytes, past), Err(Refusal::TimedOut));
    assert_eq!(check_xlsx(&bytes, later()), Ok(()));
}

#[test]
fn ods_sheet_counts_include_names_in_the_declared_xml_encoding() {
    let mut content = br#"<?xml version="1.0" encoding="ISO-8859-1"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet>"#.to_vec();
    for index in 0..=MAX_SHEETS {
        content.extend_from_slice(b"<table:table table:name=\"caf\xe9");
        content.extend_from_slice(format!("{index}\"/>").as_bytes());
    }
    content.extend_from_slice(b"</office:spreadsheet></office:body></office:document-content>");
    let bytes = workbook_parts(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet".to_vec(),
        ),
        (
            "META-INF/manifest.xml",
            br#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#.to_vec(),
        ),
        ("content.xml", content),
    ]);
    let workbook = calamine::open_workbook_from_rs::<calamine::Ods<_>, _>(Cursor::new(&bytes))
        .expect("calamine reads the declared encoding");
    assert_eq!(workbook.sheets_metadata().len() as u64, MAX_SHEETS + 1);
    assert_eq!(workbook.sheets_metadata()[0].name, "café0");
    assert_eq!(check_ods(&bytes, later()), Err(Refusal::TooManyElements));
}

/// Calamine keeps every sheet and every cell format a workbook lists, and finds each sheet by
/// searching the list. Past the most a spreadsheet application makes (10,000 sheets, LibreOffice
/// Calc's maximum; 65,490 cell formats, Excel's), a workbook is refused before it opens, in each
/// format calamine reads.
#[test]
fn workbooks_listing_more_sheets_or_formats_than_applications_make_are_refused() {
    let xml = |name: &str, body: String| xlsx_parts(&[(name, body)]);
    let workbook = |sheets: u64| {
        xml(
            "xl/workbook.xml",
            format!(
                "<workbook><sheets>{}</sheets></workbook>",
                "<sheet/>".repeat(sheets as usize)
            ),
        )
    };
    let styles = |block: &str, element: &str, times: u64| {
        xml(
            "xl/styles.xml",
            format!(
                "<styleSheet><{block}>{}</{block}></styleSheet>",
                element.repeat(times as usize)
            ),
        )
    };
    let relationships = |name: &str, times: u64| {
        xml(
            name,
            format!(
                "<Relationships>{}</Relationships>",
                "<Relationship/>".repeat(times as usize)
            ),
        )
    };
    let xlsb_workbook = |sheets: u64| {
        let mut part = xlsb_records(0x009C, sheets);
        part.extend(xlsb_records(0x0090, 1));
        workbook_parts(&[("xl/workbook.bin", part)])
    };
    let xlsb_styles = |formats: u64| {
        let mut part = xlsb_number(0x0269, 2);
        part.extend(xlsb_number(4, 1));
        part.extend_from_slice(&(formats as u32).to_le_bytes());
        part.extend(xlsb_records(0x002F, formats));
        workbook_parts(&[("xl/styles.bin", part)])
    };
    // BoundSheets placed past the stream's end, so no sheet's records are walked; the workbook
    // already lists one.
    let bound_sheet = record(0x0085, &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 1, 0, b'x']);
    let xls_sheets = |extra: u64| xls_with_globals(&vec![bound_sheet.clone(); extra as usize], &[]);
    let xls_formats =
        |formats: u64| xls_with_globals(&vec![record(0x00E0, &[0; 20]); formats as usize], &[]);
    // Tables and table styles outside the helper's own table, which closes before them.
    let ods_around = |middle: String| {
        ods(&format!(
            "</table:table>{middle}<table:table table:name=\"t\">"
        ))
    };
    let ods_sheets =
        |extra: u64| ods_around(r#"<table:table table:name="s"/>"#.repeat(extra as usize));
    let ods_styles = |styles: u64| {
        ods_around(format!(
            "<style:style style:name=\"ta\"/>{}",
            "<style:table-properties/>".repeat(styles as usize)
        ))
    };
    let refused = || Err(Refusal::TooManyElements);
    assert_eq!(
        [
            check_xlsx(&workbook(MAX_SHEETS + 1), later()),
            check_xlsx(&styles("cellXfs", "<xf/>", MAX_STYLES + 1), later()),
            check_xlsx(&styles("numFmts", "<numFmt/>", MAX_STYLES + 1), later()),
            check_xlsx(
                &relationships("xl/_rels/workbook.xml.rels", MAX_RELATIONSHIPS + 1),
                later()
            ),
            check_xlsx(&xlsb_workbook(MAX_SHEETS + 1), later()),
            check_xlsx(&xlsb_styles(MAX_STYLES + 1), later()),
            // The helper's own sheet makes one more.
            check_xls(&xls_sheets(MAX_SHEETS), later()),
            check_xls(&xls_formats(MAX_STYLES + 1), later()),
            // With the helper's two tables.
            check_ods(&ods_sheets(MAX_SHEETS - 1), later()),
            check_ods(&ods_styles(MAX_STYLES + 1), later()),
        ],
        [
            refused(),
            refused(),
            refused(),
            refused(),
            refused(),
            refused(),
            refused(),
            refused(),
            refused(),
            refused(),
        ]
    );
    // At the limits, and where calamine keeps nothing: style formats outside `cellXfs`, and a
    // worksheet's own relationships (one per hyperlink), which calamine does not read.
    assert_eq!(
        [
            check_xlsx(&workbook(MAX_SHEETS), later()),
            check_xlsx(&styles("cellXfs", "<xf/>", MAX_STYLES), later()),
            check_xlsx(&styles("cellStyleXfs", "<xf/>", MAX_STYLES + 1), later()),
            check_xlsx(
                &relationships("xl/worksheets/_rels/sheet1.xml.rels", MAX_RELATIONSHIPS + 1),
                later()
            ),
            check_xlsx(&xlsb_workbook(MAX_SHEETS), later()),
            check_xls(&xls_sheets(MAX_SHEETS - 1), later()),
            check_ods(&ods_sheets(MAX_SHEETS - 2), later()),
        ],
        [Ok(()), Ok(()), Ok(()), Ok(()), Ok(()), Ok(()), Ok(())]
    );
}
