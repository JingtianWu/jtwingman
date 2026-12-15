//! What calamine's readers would hold in memory for a workbook, measured before they open it.
//! The XLS and ODS readers build each sheet whole, from its first to its last filled cell, when
//! the workbook opens; the XLS reader copies a shared string into each cell that shows it, and
//! the ODS reader a repeated cell's text once per repeat; the XLSX and XLSB readers hold every
//! shared string; and every reader buffers an XML node or record whole. So a small crafted file
//! can ask for more memory than the Mac has. The measures follow the readers' own record and
//! element walks, and count cells and bytes.

use std::io::Cursor;
use std::io::Read;
use std::time::Instant;

use quick_xml::events::BytesStart;
use quick_xml::events::Event;

#[path = "xml_bounds.rs"]
mod xml_bounds;

use xml_bounds::XmlScan;
pub(crate) use xml_bounds::check_xlsx;

/// Cells the whole workbook may build in memory; past this it is refused unread.
pub(crate) const MAX_BUILT_CELLS: u64 = 5_000_000;
/// Bytes of text a workbook read may hold in any one place: the strings calamine builds when it
/// opens the workbook, one XML node, cell or shared string, and the text the read gives. The same
/// as the largest document file read.
pub(crate) const MAX_TEXT_BYTES: u64 = crate::MAX_FILE_BYTES as u64;
/// Sheets a workbook may list: LibreOffice Calc's maximum. Excel's is set only by memory, and
/// calamine keeps every sheet listed and finds each by searching the list.
pub(crate) const MAX_SHEETS: u64 = 10_000;
/// Cell formats, and number formats, a workbook may define: Excel's limit on unique cell formats.
pub(crate) const MAX_STYLES: u64 = 65_490;
/// Relationships one part may list: Excel's limit on hyperlinks in a worksheet, each of which can
/// be a relationship of its own, the most any part Excel writes holds.
pub(crate) const MAX_RELATIONSHIPS: u64 = 65_530;

/// Why a workbook is not opened.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// A sheet would be built larger than [`MAX_BUILT_CELLS`].
    TooManyCells,
    /// Text would pass the byte limit; `measured` is what was counted when the measure stopped.
    TooMuchText { measured: u64 },
    /// A part lists more sheets, cell formats or relationships than a spreadsheet application
    /// makes ([`MAX_SHEETS`], [`MAX_STYLES`], [`MAX_RELATIONSHIPS`]); the reader keeps each one.
    TooManyElements,
    /// The bytes could not be measured, so they are not given to the reader.
    Unmeasurable,
    /// The measure ran past the deadline.
    TimedOut,
}

/// Counts one more element of a kind, refusing past `cap`.
fn count(counted: &mut u64, cap: u64) -> Result<(), Refusal> {
    *counted += 1;
    if *counted > cap {
        Err(Refusal::TooManyElements)
    } else {
        Ok(())
    }
}

/// Refuses text measured past `limit`.
fn within(measured: u64, limit: u64) -> Result<(), Refusal> {
    if measured > limit {
        Err(Refusal::TooMuchText { measured })
    } else {
        Ok(())
    }
}

const CFB_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
/// How many records or elements pass between deadline checks.
const CHECK_EVERY: u32 = 4096;

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The records of a BIFF stream from `start`: type, data and the `CONTINUE` records that follow
/// it, as calamine's `RecordIter` appends them to the record (`xls.rs`). `None` ends the walk, as
/// calamine's errors do.
fn records(stream: &[u8], start: usize) -> impl Iterator<Item = (u16, &[u8], &[u8])> {
    let mut rest = stream.get(start..).unwrap_or_default();
    std::iter::from_fn(move || {
        loop {
            let typ = read_u16(rest, 0)?;
            let len = usize::from(read_u16(rest, 2)?);
            let data = rest.get(4..4 + len)?;
            rest = &rest[4 + len..];
            if typ == 0x003C {
                continue;
            }
            let mut continued = 0;
            while rest.len() - continued > 4 && read_u16(rest, continued) == Some(0x003C) {
                let len = usize::from(read_u16(rest, continued + 2)?);
                if rest.len() < continued + 4 + len {
                    return None;
                }
                continued += 4 + len;
            }
            let (continues, after) = rest.split_at(continued);
            rest = after;
            return Some((typ, data, continues));
        }
    })
}

/// A record's data read on into the `CONTINUE` records after it, as calamine's `Record` reads it.
struct Continued<'a> {
    data: &'a [u8],
    continues: &'a [u8],
}

impl Continued<'_> {
    fn next_continue(&mut self) -> bool {
        let Some(end) = read_u16(self.continues, 2).map(|len| 4 + usize::from(len)) else {
            return false;
        };
        let Some(data) = self.continues.get(4..end) else {
            return false;
        };
        self.data = data;
        self.continues = &self.continues[end..];
        true
    }

    fn skip(&mut self, mut len: usize) -> Option<()> {
        while len > 0 {
            if self.data.is_empty() && !self.next_continue() {
                return None;
            }
            let skipped = len.min(self.data.len());
            self.data = &self.data[skipped..];
            len -= skipped;
        }
        Some(())
    }
}

/// The XLS shared-string table calamine builds: each string's UTF-8 length, which every `LabelSst`
/// cell copies, and the bytes the table holds. `None` when calamine would fail to read it, which
/// fails the workbook.
fn xls_shared_strings(
    data: &[u8],
    continues: &[u8],
    utf16: bool,
    deadline: Instant,
    text_limit: u64,
) -> Result<Option<(Vec<u64>, u64)>, Refusal> {
    let Some(strings) = data.get(8..) else {
        return Ok(None);
    };
    let mut record = Continued {
        data: strings,
        continues,
    };
    let mut lengths = Vec::new();
    let mut held = 0u64;
    while !record.data.is_empty() || record.next_continue() {
        if (lengths.len() as u32).is_multiple_of(CHECK_EVERY) && Instant::now() > deadline {
            return Err(Refusal::TimedOut);
        }
        let Some((capacity, length)) = read_xls_string(&mut record, utf16) else {
            return Ok(None);
        };
        held = held
            .saturating_add(std::mem::size_of::<String>() as u64)
            .saturating_add(capacity);
        within(held, text_limit)?;
        lengths.push(length);
    }
    Ok(Some((lengths, held)))
}

/// One string of the table, as calamine's `read_rich_extended_string` and `read_dbcs` read it:
/// the capacity of the `String` it builds and its length. In the workbook's usual UTF-16 code
/// page the string is decoded as calamine decodes it; in another, each byte given to the decoder
/// is counted as three bytes of text, the most any decoder makes of it.
fn read_xls_string(record: &mut Continued<'_>, utf16: bool) -> Option<(u64, u64)> {
    if record.data.is_empty() {
        return Some((0, 0));
    }
    let chars = usize::from(read_u16(record.data, 0)?);
    let flags = *record.data.get(2)?;
    record.data = &record.data[3..];
    let mut high_byte = flags & 0x1 != 0;
    let mut runs = 0;
    let mut extension = 0;
    if flags & 0x8 != 0 {
        runs = usize::from(read_u16(record.data, 0)?);
        record.data = &record.data[2..];
    }
    if flags & 0x4 != 0 {
        // Calamine reads the size as an `i32` and casts it, so a negative one becomes huge.
        extension = read_u32(record.data, 0)? as i32 as usize;
        record.data = &record.data[4..];
    }
    let mut text = String::with_capacity(chars);
    let mut counted = 0u64;
    let mut left = chars;
    while left > 0 {
        let (units, used) = if high_byte {
            let units = (record.data.len() / 2).min(left);
            (units, 2 * units)
        } else {
            let units = record.data.len().min(left);
            (units, units)
        };
        let bytes = &record.data[..used];
        if utf16 {
            if high_byte {
                text.push_str(&encoding_rs::UTF_16LE.decode(bytes).0);
            } else {
                // A compressed string's bytes are the low bytes of UTF-16 code units.
                let wide = bytes.iter().flat_map(|&byte| [byte, 0]).collect::<Vec<_>>();
                text.push_str(&encoding_rs::UTF_16LE.decode(&wide).0);
            }
        } else {
            let given = if high_byte { used } else { 2 * used };
            counted = counted.saturating_add(3 * given as u64);
        }
        record.data = &record.data[used..];
        left -= units;
        if left > 0 {
            if !record.next_continue() {
                return None;
            }
            high_byte = *record.data.first()? & 0x1 != 0;
            record.data = &record.data[1..];
        }
    }
    record.skip(runs * 4)?;
    record.skip(extension)?;
    if utf16 {
        Some((text.capacity() as u64, text.len() as u64))
    } else {
        // The string grows from its first capacity by doubling at most.
        let capacity = if counted <= chars as u64 {
            chars as u64
        } else {
            counted.saturating_mul(2)
        };
        Some((capacity, counted))
    }
}

/// The bounding box of a sheet's cells.
#[derive(Default)]
struct Bounds {
    rows: Option<(u32, u32)>,
    cols: Option<(u32, u32)>,
}

impl Bounds {
    fn add(&mut self, row: u32, col: u32) {
        self.rows = Some(
            self.rows
                .map_or((row, row), |(lo, hi)| (lo.min(row), hi.max(row))),
        );
        self.cols = Some(
            self.cols
                .map_or((col, col), |(lo, hi)| (lo.min(col), hi.max(col))),
        );
    }

    fn cells(&self) -> u64 {
        match (self.rows, self.cols) {
            (Some((r0, r1)), Some((c0, c1))) => {
                (u64::from(r1 - r0) + 1).saturating_mul(u64::from(c1 - c0) + 1)
            }
            _ => 0,
        }
    }
}

/// The cells calamine's XLS reader would reserve or build for the sheets of a compound file, and
/// the bytes of its shared strings with the copy each `LabelSst` cell makes of one. A file
/// without a workbook stream is no XLS and builds nothing.
pub(crate) fn check_xls(bytes: &[u8], deadline: Instant) -> Result<(), Refusal> {
    check_xls_within(bytes, deadline, MAX_TEXT_BYTES)
}

fn check_xls_within(bytes: &[u8], deadline: Instant, text_limit: u64) -> Result<(), Refusal> {
    if !bytes.starts_with(&CFB_SIGNATURE) {
        return Ok(());
    }
    let mut file =
        cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| Refusal::Unmeasurable)?;
    // Calamine searches directory names regardless of their containing storage. Measure every
    // candidate, including duplicate names in different storages, before it selects one.
    let streams = file
        .walk()
        .filter(|entry| {
            entry.is_stream() && matches!(entry.name(), "Workbook" | "Book" | "WORKBOOK" | "BOOK")
        })
        .map(|entry| entry.path().to_path_buf())
        .collect::<Vec<_>>();
    for path in streams {
        let mut stream = Vec::new();
        file.open_stream(path)
            .and_then(|mut found| found.read_to_end(&mut stream))
            .map_err(|_| Refusal::Unmeasurable)?;
        check_xls_stream(&stream, deadline, text_limit)?;
    }
    Ok(())
}

fn check_xls_stream(stream: &[u8], deadline: Instant, text_limit: u64) -> Result<(), Refusal> {
    // The globals: where each sheet's records start, the code page and the shared strings. A
    // password stops calamine before any sheet.
    let mut sheets = Vec::new();
    let mut utf16 = true;
    let mut shared = (Vec::new(), 0u64);
    let mut listed = 0u64;
    let mut formats = 0u64;
    for (typ, data, continues) in records(stream, 0) {
        match typ {
            0x002F if read_u16(data, 0).is_some_and(|value| value != 0) => return Ok(()),
            // CodePage: calamine starts from 1200, UTF-16.
            0x0042 => utf16 = read_u16(data, 0) == Some(1200),
            0x00FC => match xls_shared_strings(data, continues, utf16, deadline, text_limit)? {
                Some(strings) => shared = strings,
                None => return Ok(()),
            },
            0x0085 => {
                if let Some(position) = read_u32(data, 0) {
                    sheets.push(position as usize);
                }
                // calamine keeps each BoundSheet's sheet.
                count(&mut listed, MAX_SHEETS)?;
            }
            // XF: calamine keeps each cell format.
            0x00E0 => count(&mut formats, MAX_STYLES)?,
            0x000A => break,
            _ => {}
        }
    }

    let (lengths, mut text) = shared;
    let mut checked = 0u32;
    let mut total = 0u64;
    for start in sheets {
        let mut cells = Bounds::default();
        let mut reserved = 0u64;
        let mut formula_position = (0, 0);
        for (typ, data, _) in records(stream, start) {
            checked = checked.wrapping_add(1);
            if checked.is_multiple_of(CHECK_EVERY) && Instant::now() > deadline {
                return Err(Refusal::TimedOut);
            }
            let row = || read_u16(data, 0).map(u32::from);
            let col = |at| read_u16(data, at).map(u32::from);
            match typ {
                // Dimensions: calamine reserves room for the whole area they declare.
                0x0200 => reserved = reserved.max(dimensions_reserve(data)),
                // Number, Label, RString, BoolErr, Rk, LabelSst and Formula hold one cell.
                0x0203 | 0x0204 | 0x00D6 | 0x0205 | 0x027E | 0x00FD | 0x0006 => {
                    if let (Some(row), Some(col)) = (row(), col(2)) {
                        cells.add(row, col);
                        if typ == 0x0006 {
                            formula_position = (row, col);
                        }
                    }
                    // LabelSst: the cell holds its own copy of the shared string.
                    if typ == 0x00FD
                        && let Some(length) = read_u32(data, 6)
                            .and_then(|index| lengths.get(usize::try_from(index).ok()?))
                    {
                        text = text.saturating_add(*length);
                        within(text, text_limit)?;
                    }
                }
                // A cached string uses the last formula's position, initially A1.
                0x0207 => cells.add(formula_position.0, formula_position.1),
                // MulRk: a run of cells from its first column to the last, given at the end.
                0x00BD => {
                    if let (Some(row), Some(first), Some(last)) =
                        (row(), col(2), data.len().checked_sub(2).and_then(col))
                    {
                        cells.add(row, first);
                        cells.add(row, last);
                    }
                }
                0x000A => break,
                _ => {}
            }
        }
        total = total.saturating_add(cells.cells()).saturating_add(reserved);
        if total > MAX_BUILT_CELLS {
            return Err(Refusal::TooManyCells);
        }
    }
    Ok(())
}

/// The cells a Dimensions record makes calamine reserve, with its arithmetic (`parse_dimensions`
/// and the reservation in `xls.rs`), wrapping as the released reader's does.
fn dimensions_reserve(data: &[u8]) -> u64 {
    let fields = match data.len() {
        10 => (
            read_u16(data, 0).map(u32::from),
            read_u16(data, 2).map(u32::from),
            read_u16(data, 4).map(u32::from),
            read_u16(data, 6).map(u32::from),
        ),
        14 => (
            read_u32(data, 0),
            read_u32(data, 4),
            read_u16(data, 8).map(u32::from),
            read_u16(data, 10).map(u32::from),
        ),
        _ => return 0,
    };
    let (Some(first_row), Some(last_row), Some(mut first_col), Some(last_col)) = fields else {
        return 0;
    };
    if 0xFF < first_col || last_col < first_col {
        first_col = 0;
    }
    if last_row < 1 || last_col < 1 {
        return 1;
    }
    let rows = (last_row - 1).wrapping_sub(first_row).wrapping_add(1);
    let cols = (last_col - 1).wrapping_sub(first_col).wrapping_add(1);
    u64::from(rows).saturating_mul(u64::from(cols))
}

/// ODS's sheet limits, as calamine's reader caps repeated rows and columns (`ods.rs`).
const ODS_MAX_ROWS: u64 = 1_048_576;
const ODS_MAX_COLUMNS: u64 = 16_384;

/// The cells calamine's ODS reader would build: each row element's cells up to its last filled
/// one, then each named sheet's area from its first to its last filled cell with repeated rows
/// expanded. Also the bytes of their text: a cell's value and formula are copied once for each
/// repeated column as its row is read, and the row once more for each repeat as the sheet is
/// rebuilt. A file that is no ODS builds nothing here.
pub(crate) fn check_ods(bytes: &[u8], deadline: Instant) -> Result<(), Refusal> {
    check_ods_within(bytes, deadline, MAX_TEXT_BYTES)
}

fn check_ods_within(bytes: &[u8], deadline: Instant, text_limit: u64) -> Result<(), Refusal> {
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return Ok(());
    };
    if ods_reader_stops_first(&mut zip, deadline, text_limit)? {
        return Ok(());
    }
    let Ok(content) = zip.by_name("content.xml") else {
        return Ok(());
    };
    let mut scan = XmlScan::new(content, text_limit, deadline);
    let mut buf = Vec::new();
    let mut row_buf = Vec::new();
    let mut total = 0u64;
    let mut text = 0u64;
    let mut sheet: Option<OdsSheet> = None;
    let mut sheets = 0u64;
    let mut styled = false;
    let mut styles = 0u64;
    loop {
        let event = scan.next(&mut buf)?;
        // calamine keeps every named table as a sheet, and every table style by its name, once
        // a style has been named (it never forgets the last name).
        if let Event::Start(e) | Event::Empty(e) = &event {
            match e.name().as_ref() {
                b"table:table" if e.try_get_attribute(b"table:name").ok().flatten().is_some() => {
                    count(&mut sheets, MAX_SHEETS)?;
                }
                b"style:style" => styled = true,
                b"style:table-properties" if styled => count(&mut styles, MAX_STYLES)?,
                _ => {}
            }
        }
        match event {
            Event::Start(e) if e.name().as_ref() == b"table:table" => {
                sheet = attribute(&e, b"table:name").map(|_| OdsSheet::default());
            }
            Event::End(e) if e.name().as_ref() == b"table:table" => {
                if let Some(done) = sheet.take() {
                    total = total.saturating_add(done.built());
                }
            }
            Event::Start(ref e) | Event::Empty(ref e)
                if e.name().as_ref() == b"table:table-row" =>
            {
                let has_cells = matches!(event, Event::Start(_));
                let Some(current) = sheet.as_mut() else {
                    continue;
                };
                let repeats = attribute(e, b"table:number-rows-repeated")
                    .map_or(Some(1), |value| value.parse::<u64>().ok())
                    .ok_or(Refusal::Unmeasurable)?;
                let row = if has_cells {
                    read_ods_row(&mut scan, &mut row_buf, text_limit)?
                } else {
                    OdsRow::default()
                };
                let row_text = row.text;
                let kept_repeats = current.add_row(repeats, row);
                if current.pushed > MAX_BUILT_CELLS {
                    return Err(Refusal::TooManyCells);
                }
                text = text.saturating_add(row_text.saturating_mul(kept_repeats.saturating_add(1)));
                within(text, text_limit)?;
            }
            Event::Eof => break,
            _ => {}
        }
        if total > MAX_BUILT_CELLS {
            return Err(Refusal::TooManyCells);
        }
    }
    if total > MAX_BUILT_CELLS {
        return Err(Refusal::TooManyCells);
    }
    Ok(())
}

/// Whether calamine's ODS reader refuses the package before it reads any sheet: a mimetype
/// other than a spreadsheet's, no manifest, an unreadable manifest, or an encrypted one (its
/// `check_for_password_protected`, `ods.rs`). A manifest node past the text limit is refused, as
/// the reader would buffer it.
fn ods_reader_stops_first<R: Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    deadline: Instant,
    text_limit: u64,
) -> Result<bool, Refusal> {
    const MIMETYPE: &[u8] = b"application/vnd.oasis.opendocument.spreadsheet";
    let mut mimetype = [0u8; 46];
    let read = zip
        .by_name("mimetype")
        .is_ok_and(|mut file| file.read_exact(&mut mimetype).is_ok());
    if !read || mimetype != MIMETYPE {
        return Ok(true);
    }
    let Ok(manifest) = zip.by_name("META-INF/manifest.xml") else {
        return Ok(true);
    };
    let mut scan = XmlScan::new(manifest, text_limit, deadline);
    let mut buf = Vec::new();
    let mut after_first_entry = false;
    loop {
        match scan.next(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) => match e.name().as_ref() {
                b"manifest:file-entry" => after_first_entry = true,
                b"manifest:encryption-data" if after_first_entry => return Ok(true),
                _ => {}
            },
            Ok(Event::Eof) => return Ok(false),
            Err(Refusal::Unmeasurable) => return Ok(true),
            Err(refusal) => return Err(refusal),
            Ok(_) => {}
        }
    }
}

fn attribute(element: &BytesStart<'_>, name: &[u8]) -> Option<String> {
    element
        .try_get_attribute(name)
        .ok()
        .flatten()
        .and_then(|attribute| String::from_utf8(attribute.value.into_owned()).ok())
}

/// One row element: the cells calamine pushes for it, where its filled cells lie, and the bytes
/// of the text it pushes.
#[derive(Default)]
struct OdsRow {
    pushed: u64,
    filled: Option<(u64, u64)>,
    text: u64,
}

/// Reads one row element's cells as calamine's `read_row` counts them: a run of empty cells is
/// pushed only when a cell follows it, a row holds at most 16,384 columns, and a filled cell's
/// value and formula are pushed once per repeated column.
fn read_ods_row<R: Read>(
    scan: &mut XmlScan<R>,
    buf: &mut Vec<u8>,
    text_limit: u64,
) -> Result<OdsRow, Refusal> {
    let mut row = OdsRow::default();
    let mut pending = 0u64;
    loop {
        let event = scan.next(buf)?;
        let (element, has_children) = match event {
            Event::Start(e) => (e.into_owned(), true),
            Event::Empty(e) => (e.into_owned(), false),
            Event::End(e) if e.name().as_ref() == b"table:table-row" => return Ok(row),
            Event::Eof => return Err(Refusal::Unmeasurable),
            _ => continue,
        };
        let name = element.name();
        if name.as_ref() != b"table:table-cell" && name.as_ref() != b"table:covered-table-cell" {
            if has_children {
                scan.skip(buf)?;
            }
            continue;
        }
        let repeats = attribute(&element, b"table:number-columns-repeated")
            .map_or(Some(1), |value| value.parse::<u64>().ok())
            .ok_or(Refusal::Unmeasurable)?;
        // Calamine creates a value from these attributes, including an empty string for a
        // string-typed cell. Children alone do not turn Data::Empty into a value.
        let filled = [
            b"office:value".as_slice(),
            b"office:string-value",
            b"office:date-value",
            b"office:time-value",
            b"office:boolean-value",
        ]
        .iter()
        .any(|key| attribute(&element, key).is_some())
            || attribute(&element, b"office:value-type").as_deref() == Some("string")
            || attribute(&element, b"table:formula").is_some_and(|value| !value.is_empty());
        let cell = OdsCell::of(&element)?;
        let content = if has_children {
            read_ods_cell_content(scan, buf, text_limit, cell.content_is_value)?
        } else {
            0
        };
        let empty_run = pending.min(ODS_MAX_COLUMNS.saturating_sub(row.pushed));
        row.pushed += empty_run;
        pending = 0;
        let run = repeats.min(ODS_MAX_COLUMNS.saturating_sub(row.pushed));
        if filled {
            if run > 0 {
                let first = row.filled.map_or(row.pushed, |(first, _)| first);
                row.filled = Some((first, row.pushed + run - 1));
            }
            row.pushed += run;
            let text = cell
                .value
                .saturating_add(content)
                .saturating_add(cell.formula);
            row.text = row.text.saturating_add(text.saturating_mul(run));
            within(row.text, text_limit)?;
        } else {
            pending = run;
        }
    }
}

/// What calamine's `get_datatype` takes from a cell's attributes, in their order: the bytes of a
/// text value given there and of the formula, and whether the cell's content is its value (a
/// string-typed cell with no value attribute).
struct OdsCell {
    value: u64,
    formula: u64,
    content_is_value: bool,
}

impl OdsCell {
    fn of(element: &BytesStart<'_>) -> Result<Self, Refusal> {
        let mut value_set = false;
        let mut string = false;
        let mut cell = OdsCell {
            value: 0,
            formula: 0,
            content_is_value: false,
        };
        for attribute in element.attributes().with_checks(false) {
            let attribute = attribute.map_err(|_| Refusal::Unmeasurable)?;
            match attribute.key.as_ref() {
                b"office:value" | b"office:boolean-value" if !value_set => value_set = true,
                b"office:string-value" | b"office:date-value" | b"office:time-value"
                    if !value_set =>
                {
                    value_set = true;
                    cell.value = attribute.value.len() as u64;
                }
                b"office:value-type" if !value_set => {
                    string = attribute.value.as_ref() == b"string"
                }
                b"table:formula" => cell.formula = attribute.value.len() as u64,
                _ => {}
            }
        }
        cell.content_is_value = !value_set && string;
        Ok(cell)
    }
}

/// Reads a cell's content to its end. When the content is the cell's value, it gives the bytes
/// calamine builds from it: its text outside annotations, a line break between paragraphs and
/// the spaces each `text:s` stands for. Calamine gathers that text, and an annotation's raw
/// content, across tags, so the content may not pass the text limit in all.
fn read_ods_cell_content<R: Read>(
    scan: &mut XmlScan<R>,
    buf: &mut Vec<u8>,
    text_limit: u64,
    content_is_value: bool,
) -> Result<u64, Refusal> {
    let start = scan.position();
    let mut depth = 0u32;
    let mut annotations = 0u32;
    let mut paragraphs = 0u64;
    let mut text = 0u64;
    loop {
        let event = scan.next(buf)?;
        let opened = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                match e.name().as_ref() {
                    b"office:annotation" if opened => annotations += 1,
                    b"text:p" if annotations == 0 => paragraphs += 1,
                    b"text:s" if annotations == 0 => {
                        // Calamine reads the count as an `i32`.
                        let spaces = attribute(&e, b"text:c")
                            .map_or(Some(1), |value| value.parse::<i32>().ok())
                            .ok_or(Refusal::Unmeasurable)?;
                        text = text.saturating_add(u64::try_from(spaces).unwrap_or(0));
                    }
                    _ => {}
                }
                if opened {
                    depth += 1;
                }
            }
            Event::End(_) if depth == 0 => break,
            Event::End(e) => {
                depth -= 1;
                if e.name().as_ref() == b"office:annotation" {
                    annotations = annotations.saturating_sub(1);
                }
            }
            Event::Text(t) if annotations == 0 => text = text.saturating_add(t.len() as u64),
            // A character or entity reference is at most four bytes of text.
            Event::GeneralRef(_) if annotations == 0 => text = text.saturating_add(4),
            Event::Eof => return Err(Refusal::Unmeasurable),
            _ => {}
        }
        within(scan.position() - start, text_limit)?;
        if content_is_value {
            within(text, text_limit)?;
        }
    }
    if !content_is_value {
        return Ok(0);
    }
    Ok(text.saturating_add(paragraphs.saturating_sub(1)))
}

/// One named sheet as it is read.
#[derive(Default)]
struct OdsSheet {
    pushed: u64,
    rows: u64,
    /// Rows counted with their repeats, at the first and last row element holding a filled cell.
    filled_rows: Option<(u64, u64)>,
    columns: Option<(u64, u64)>,
}

impl OdsSheet {
    /// Adds a row element, giving how many times the rebuilt sheet repeats it.
    fn add_row(&mut self, repeats: u64, row: OdsRow) -> u64 {
        let repeats = repeats.min(ODS_MAX_ROWS.saturating_sub(self.rows));
        self.pushed = self.pushed.saturating_add(row.pushed);
        if let Some((first, last)) = row.filled {
            let top = self.filled_rows.map_or(self.rows, |(top, _)| top);
            self.filled_rows = Some((top, self.rows + repeats.max(1) - 1));
            self.columns = Some(
                self.columns
                    .map_or((first, last), |(lo, hi)| (lo.min(first), hi.max(last))),
            );
        }
        self.rows = self.rows.saturating_add(repeats);
        repeats
    }

    /// The larger of what its rows push and the area it is rebuilt into.
    fn built(&self) -> u64 {
        let area = match (self.filled_rows, self.columns) {
            (Some((top, bottom)), Some((left, right))) => {
                (bottom - top + 1).saturating_mul(right - left + 1)
            }
            _ => 0,
        };
        area.max(self.pushed)
    }
}

#[cfg(test)]
#[path = "workbook_bounds_tests.rs"]
mod tests;
