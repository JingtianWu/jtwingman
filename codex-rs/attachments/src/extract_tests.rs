use super::*;
use calamine::ExcelDateTime;
use calamine::ExcelDateTimeType;
use pretty_assertions::assert_eq;

macro_rules! fixture {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!("../tests/fixtures/", $name)).as_slice(),
        )
    };
}

/// Reads `bytes` as a file on disk, under a name that tells nothing about it.
async fn read(bytes: &[u8]) -> Result<Option<Document>, DocumentError> {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("workbook");
    std::fs::write(&path, bytes).expect("fixture");
    read_document(&path, None).await
}

async fn read_workbook(name: &str, bytes: &[u8]) -> (DocumentFormat, String) {
    match read(bytes).await {
        Ok(Some(document)) => (document.format, document.text),
        other => panic!("{name}: {other:?}"),
    }
}

fn sheet_headers(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| line.starts_with("# ── Sheet: "))
        .collect()
}

/// The first cell of each row under the first sheet's header.
fn first_cells(text: &str) -> Vec<&str> {
    text.lines()
        .skip(1)
        .take_while(|line| !line.is_empty())
        .map(|line| line.split('\t').next().unwrap_or_default())
        .collect()
}

const VISIBLE_SHEET: &str = "# ── Sheet: Visible ──\n1\t2\n3\t4\n5\t6\n\nThis workbook contains 4 sheets: Visible, Hidden, VeryHidden and Chart\n";

#[tokio::test]
async fn reads_xlsx_xls_and_ods_with_calamine() {
    let mut read_back = Vec::new();
    for (name, bytes) in [
        fixture!("any_sheets.xlsx"),
        fixture!("any_sheets.xlsb"),
        fixture!("any_sheets.xls"),
        fixture!("any_sheets.ods"),
    ] {
        let (format, text) = read_workbook(name, bytes).await;
        read_back.push((format, text.starts_with(VISIBLE_SHEET)));
    }
    let (name, bytes) = fixture!("issue3.xlsm");
    let xlsm = read_workbook(name, bytes).await;
    assert_eq!(
        (read_back, xlsm),
        (
            vec![
                (DocumentFormat::Spreadsheet("XLSX"), true),
                (DocumentFormat::Spreadsheet("XLSB"), true),
                (DocumentFormat::Spreadsheet("XLS"), true),
                (DocumentFormat::Spreadsheet("ODS"), true),
            ],
            (
                DocumentFormat::Spreadsheet("XLSX"),
                "# ── Sheet: Sheet1 ──\n1\ta\n\n# ── Sheet: Sheet2 ──\n(empty)\n\n# ── Sheet: Sheet3 ──\n(empty)\n"
                    .to_string()
            ),
        )
    );
}

#[tokio::test]
async fn reads_a_workbook_whose_signature_only_identifies_a_zip() {
    let (name, bytes) = fixture!("issue221.xlsm");
    assert_eq!(
        read_workbook(name, bytes).await,
        (
            DocumentFormat::Spreadsheet("XLSX"),
            "# ── Sheet: Sheet1 ──\nCell_A1\tCell_B1\nCell_A2\tCell_B2\n".to_string(),
        )
    );
}

#[tokio::test]
async fn a_spreadsheet_shows_only_its_visible_sheets() {
    let mut headers = Vec::new();
    for (name, bytes) in [
        fixture!("any_sheets.xlsx"),
        fixture!("any_sheets.xlsb"),
        fixture!("any_sheets.xls"),
        fixture!("any_sheets.ods"),
    ] {
        let (_, text) = read_workbook(name, bytes).await;
        headers.push(
            sheet_headers(&text)
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>(),
        );
    }
    let visible = "# ── Sheet: Visible ──".to_string();
    assert_eq!(
        headers,
        vec![
            // Hidden and very hidden sheets are left out, and so is a chart sheet, which has no
            // cells.
            vec![visible.clone()],
            vec![visible.clone()],
            vec![visible.clone()],
            // OpenDocument has no chart sheets: "Chart" is a visible worksheet there.
            vec![visible, "# ── Sheet: Chart ──".to_string()],
        ]
    );
}

#[tokio::test]
async fn spreadsheet_dates_read_as_dates() {
    let (name, bytes) = fixture!("date.xlsx");
    let xlsx = read_workbook(name, bytes).await.1;
    let (name, bytes) = fixture!("date_1904.xlsx");
    let xlsx_1904 = read_workbook(name, bytes).await.1;
    let (name, bytes) = fixture!("date.xls");
    let xls = read_workbook(name, bytes).await.1;
    let (name, bytes) = fixture!("date.ods");
    let ods = read_workbook(name, bytes).await.1;
    let excel = "# ── Sheet: Sheet1 ──\n2021-01-01\t15\n2021-01-02\t16\n255:10:10\t17\n";
    let xls_cells = first_cells(&xls);
    assert_eq!(
        (
            xlsx.as_str(),
            xlsx_1904.as_str(),
            (xls_cells.first().copied(), xls_cells.get(2).copied()),
            first_cells(&ods),
        ),
        (
            excel,
            excel,
            (Some("2021-01-01"), Some("255:10:10")),
            vec![
                "2021-01-01",
                "2021-01-01T10:10:10",
                "PT10H10M10S",
                "PT10H10M10.123456S"
            ],
        )
    );
}

#[test]
fn date_cells_show_their_date_and_time() {
    let cell = |value, kind| Data::DateTime(ExcelDateTime::new(value, kind, false));
    assert_eq!(
        [
            cell(45943.541, ExcelDateTimeType::DateTime),
            cell(45943.0, ExcelDateTimeType::DateTime),
            cell(0.5, ExcelDateTimeType::DateTime),
            cell(1.5, ExcelDateTimeType::TimeDelta),
            Data::Bool(true),
            Data::Float(2.5),
            Data::Int(-3),
        ]
        .iter()
        .map(cell_text)
        .collect::<Vec<_>>(),
        vec![
            "2025-10-13 12:59:02.400",
            "2025-10-13",
            "12:00:00",
            "36:00:00",
            "TRUE",
            "2.5",
            "-3",
        ]
    );
}

#[tokio::test]
async fn spreadsheet_error_cells_show_their_error() {
    let (name, bytes) = fixture!("errors.xlsx");
    assert_eq!(
        read_workbook(name, bytes).await.1,
        "# ── Sheet: Feuil1 ──\n#DIV/0!\n#NAME?\n#VALUE!\n#NULL!\n#REF!\n#NUM!\n#N/A\n\n# ── Sheet: Feuil2 ──\n(empty)\n\n# ── Sheet: Feuil3 ──\n(empty)\n"
    );
}

#[test]
fn a_sheet_shows_at_most_its_row_and_column_caps_from_column_a() {
    let mut tall: Range<Data> = Range::new((0, 0), (5_100, 0));
    tall.set_value((5_100, 0), Data::Int(1));
    tall.set_value((0, 0), Data::Int(1));
    let mut wide: Range<Data> = Range::new((0, 0), (0, 300));
    wide.set_value((0, 0), Data::String("first".to_string()));
    wide.set_value((0, 255), Data::String("last shown".to_string()));
    wide.set_value((0, 256), Data::String("left out".to_string()));
    let mut offset: Range<Data> = Range::new((2, 3), (2, 3));
    offset.set_value((2, 3), Data::String("x".to_string()));

    let tall_rows = sheet_rows(&tall);
    let wide_rows = sheet_rows(&wide);
    let wide_cells = wide_rows
        .first()
        .map(|row| row.split('\t').collect::<Vec<_>>())
        .unwrap_or_default();
    assert_eq!(
        (
            tall_rows.len(),
            wide_cells.len(),
            wide_cells.first().copied(),
            wide_cells.last().copied(),
            sheet_rows(&offset),
        ),
        (
            1,
            256,
            Some("first"),
            Some("last shown"),
            vec!["\t\t\tx".to_string()],
        )
    );
}

#[tokio::test]
async fn a_password_protected_workbook_says_so() {
    let mut errors = Vec::new();
    for (name, bytes) in [
        fixture!("pass_protected.xlsx"),
        fixture!("pass_protected.ods"),
    ] {
        errors.push((
            name,
            matches!(read(bytes).await, Err(DocumentError::Password)),
        ));
    }
    assert_eq!(
        errors,
        vec![("pass_protected.xlsx", true), ("pass_protected.ods", true)]
    );
}

/// A minimal XLSX package whose one sheet holds `sheet_data`.
fn xlsx(sheet_data: &str) -> Vec<u8> {
    xlsx_with_shared_strings(None, sheet_data)
}

/// A minimal XLSX package whose one sheet holds `sheet_data`, with the shared string items
/// `shared_strings` when given.
fn xlsx_with_shared_strings(shared_strings: Option<&str>, sheet_data: &str) -> Vec<u8> {
    xlsx_sheets(shared_strings, &[("Sheet1", sheet_data)])
}

/// A minimal XLSX package with a sheet for each name and its data in `sheets`, in order, with the
/// shared string items `shared_strings` when given.
fn xlsx_sheets(shared_strings: Option<&str>, sheets: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write as _;
    let numbered = || (1..).zip(sheets.iter());
    let mut parts = vec![
        (
            "[Content_Types].xml".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>{}</Types>"#,
                numbered()
                    .map(|(n, _)| format!(r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#))
                    .collect::<String>()
            ),
        ),
        (
            "_rels/.rels".to_string(),
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_string(),
        ),
        (
            "xl/workbook.xml".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{}</sheets></workbook>"#,
                numbered()
                    .map(|(n, (name, _))| format!(r#"<sheet name="{name}" sheetId="{n}" r:id="rId{n}"/>"#))
                    .collect::<String>()
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
                numbered()
                    .map(|(n, _)| format!(r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#))
                    .collect::<String>()
            ),
        ),
    ];
    for (n, (_, sheet_data)) in numbered() {
        parts.push((
            format!("xl/worksheets/sheet{n}.xml"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{sheet_data}</sheetData></worksheet>"#
            ),
        ));
    }
    if let Some(items) = shared_strings {
        parts.push((
            "xl/sharedStrings.xml".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{items}</sst>"#
            ),
        ));
    }
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .expect("part");
        zip.write_all(text.as_bytes()).expect("part");
    }
    zip.finish().expect("zip").into_inner()
}

/// Two cells at the far corners of a sheet are read one by one; the sheet is never built from
/// the first to the last.
#[tokio::test]
async fn a_workbook_with_far_apart_cells_is_read_without_building_its_sheet() {
    let bytes = xlsx(
        r#"<row r="1"><c r="A1"><v>7</v></c></row><row r="1048576"><c r="XFD1048576"><v>9</v></c></row>"#,
    );
    assert_eq!(
        read_workbook("far apart", &bytes).await,
        (
            DocumentFormat::Spreadsheet("XLSX"),
            "# ── Sheet: Sheet1 ──\n7\n[Sheet cut: showing 5000 of 1048576 rows and 256 of 16384 columns.]\n"
                .to_string()
        )
    );
}

/// A sheet past the row or column cap ends with a note of where it was cut, and the document
/// says a sheet was cut; a sheet within the caps has neither.
#[tokio::test]
async fn a_cut_sheet_says_where_it_was_cut() {
    let cut = xlsx(
        r#"<row r="1"><c r="A1"><v>7</v></c><c r="IW1"><v>8</v></c></row><row r="6000"><c r="A6000"><v>9</v></c></row>"#,
    );
    let within = xlsx(r#"<row r="2"><c r="B2"><v>7</v></c></row>"#);
    let read_cut = read(&cut).await.ok().flatten().expect("cut workbook");
    let read_within = read(&within).await.ok().flatten().expect("workbook");
    assert_eq!(
        (
            read_cut.text,
            read_cut.sheets_cut,
            read_within.text,
            read_within.sheets_cut,
        ),
        (
            "# ── Sheet: Sheet1 ──\n7\n[Sheet cut: showing 5000 of 6000 rows and 256 of 257 columns.]\n"
                .to_string(),
            true,
            "# ── Sheet: Sheet1 ──\n\t7\n".to_string(),
            false,
        )
    );
}

const MIB: u64 = 1024 * 1024;

/// A shared string is copied into each cell that shows it. The text a read keeps is bounded by
/// bytes, so a megabyte string in 64 cells is refused at the cell that passes the limit rather
/// than copied 64 times.
#[tokio::test]
async fn a_shared_string_shown_in_many_cells_is_refused_past_the_text_limit() {
    let string = "x".repeat(MIB as usize);
    let rows = (1..=64)
        .map(|row| format!(r#"<row r="{row}"><c r="A{row}" t="s"><v>0</v></c></row>"#))
        .collect::<String>();
    let bytes = xlsx_with_shared_strings(Some(&format!("<si><t>{string}</t></si>")), &rows);
    let refused = match read(&bytes).await {
        Err(DocumentError::TooLarge { size, limit }) => Some((size, limit)),
        _ => None,
    };
    // Fifty copies fit the 50 MB limit; the fifty-first passes it.
    assert_eq!(refused, Some((51 * MIB, MAX_FILE_BYTES)));
}

/// The limit covers the text a read gives, tabs and line breaks included, not only its cells.
#[test]
fn a_workbooks_text_is_bounded_with_its_separators() {
    // One cell in the last column shown, in each of 100 rows: 100 bytes of cells, and a row of
    // 255 tabs and the cell after each line break.
    let rows = (1..=100)
        .map(|row| format!(r#"<row r="{row}"><c r="IV{row}"><v>1</v></c></row>"#))
        .collect::<String>();
    let bytes = xlsx(&rows);
    let header = "# ── Sheet: Sheet1 ──".len() as u64;
    let text = header + 100 * (1 + 255 + 1) + 1;
    let deadline = Instant::now() + EXTRACTION_TIMEOUT;
    let refused = match spreadsheet_within(&bytes, deadline, 10_000) {
        Err(DocumentError::TooLarge { size, limit }) => Some((size, limit)),
        _ => None,
    };
    assert_eq!(
        (
            refused,
            spreadsheet_within(&bytes, deadline, text)
                .map(|(_, read, _)| read.len() as u64)
                .ok(),
        ),
        (Some((text, 10_000)), Some(text))
    );
}

#[test]
fn a_sheet_byte_count_releases_dropped_and_replaced_cells() {
    let text = "x".repeat(1024);
    for first_row in [6001, 1] {
        let bytes = xlsx(&format!(
            r#"<row r="{first_row}"><c r="A{first_row}" t="inlineStr"><is><t>{text}</t></is></c></row><row r="1"><c r="A1" t="inlineStr"><is><t>{text}</t></is></c></row>"#
        ));
        let deadline = Instant::now() + EXTRACTION_TIMEOUT;
        let expected = spreadsheet_within(&bytes, deadline, u64::MAX).expect("unbounded read");
        assert!(expected.1.len() < 2000);
        assert_eq!(
            spreadsheet_within(&bytes, deadline, 2000).expect("only retained text counts"),
            expected
        );
    }
}

/// Calamine finds each sheet by searching the workbook's list, so the read keeps to its
/// deadline between sheets, not only within one.
#[test]
fn a_read_past_its_deadline_stops_before_the_next_sheet() {
    let bytes = xlsx(r#"<row r="1"><c r="A1"><v>1</v></c></row>"#);
    let past = Instant::now() - Duration::from_secs(1);
    assert!(matches!(
        spreadsheet_within(&bytes, past, MAX_TEXT_BYTES),
        Err(DocumentError::TimedOut)
    ));
}

/// The deadline is checked between sheets, not only before the first: a deadline that passes
/// while sheet 1 is read stops the read before sheet 2, which is neither read nor shown.
#[test]
fn a_deadline_that_passes_during_a_sheet_stops_before_the_next() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let bytes = xlsx_sheets(
        None,
        &[
            ("First", r#"<row r="1"><c r="A1"><v>1</v></c></row>"#),
            ("Second", r#"<row r="1"><c r="A1"><v>2</v></c></row>"#),
        ],
    );
    let deadline = Instant::now() + EXTRACTION_TIMEOUT;
    // Within its deadline the workbook gives both sheets.
    let whole = spreadsheet_within(&bytes, deadline, MAX_TEXT_BYTES)
        .map(|(_, text, _)| text)
        .expect("both sheets");
    let read = Rc::new(RefCell::new(Vec::new()));
    clock::after_sheet({
        let read = Rc::clone(&read);
        move |name| {
            read.borrow_mut().push(name.to_string());
            if name == "First" {
                clock::move_ahead(EXTRACTION_TIMEOUT * 2);
            }
        }
    });
    let stopped = spreadsheet_within(&bytes, deadline, MAX_TEXT_BYTES);
    let second_shown = match &stopped {
        Ok((_, text, _)) => text.contains("# ── Sheet: Second ──"),
        Err(_) => false,
    };
    assert_eq!(
        (
            sheet_headers(&whole),
            matches!(stopped, Err(DocumentError::TimedOut)),
            second_shown,
            read.borrow().clone(),
        ),
        (
            vec!["# ── Sheet: First ──", "# ── Sheet: Second ──"],
            true,
            false,
            vec!["First".to_string()],
        )
    );
}

/// A deck or workbook is read against the read's own deadline, not a fresh one inside it, so its
/// blocking thread stops when the read gives up.
#[tokio::test]
async fn a_deck_or_workbook_read_keeps_to_the_reads_deadline() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut deck = zip::ZipWriter::new(Cursor::new(Vec::new()));
    deck.start_file(
        "ppt/presentation.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .expect("part");
    let deck_path = dir.path().join("deck");
    std::fs::write(&deck_path, deck.finish().expect("deck").into_inner()).expect("deck");
    let workbook_path = dir.path().join("workbook");
    std::fs::write(
        &workbook_path,
        xlsx(r#"<row r="1"><c r="A1"><v>1</v></c></row>"#),
    )
    .expect("workbook");
    let past = Instant::now() - Duration::from_secs(1);
    let deck = read_format(&deck_path, DocumentFormat::Presentation, None, past).await;
    let workbook = read_format(
        &workbook_path,
        DocumentFormat::Spreadsheet("XLSX"),
        None,
        past,
    )
    .await;
    assert!(
        matches!(
            (&deck, &workbook),
            (Err(DocumentError::TimedOut), Err(DocumentError::TimedOut))
        ),
        "{deck:?} {workbook:?}"
    );
}
