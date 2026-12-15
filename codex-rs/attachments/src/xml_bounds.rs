//! XML parts read as calamine's readers read them, with no node past a byte limit, and the
//! checks on an XLSX or XLSB package: its XML parts and its shared strings.

use std::collections::HashSet;
use std::io::BufReader;
use std::io::Cursor;
use std::io::Read;
use std::time::Instant;

use quick_xml::events::Event;

use super::CHECK_EVERY;
use super::MAX_RELATIONSHIPS;
use super::MAX_SHEETS;
use super::MAX_STYLES;
use super::MAX_TEXT_BYTES;
use super::Refusal;
use super::attribute;
use super::count;
use super::read_u32;
use super::within;

/// A part's bytes, given to the XML reader only as far as the scan allows, so a node past the
/// limit is never buffered whole.
struct Allowance<R> {
    part: R,
    given: u64,
    allowed: u64,
}

impl<R: Read> Read for Allowance<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let room = self.allowed.saturating_sub(self.given);
        if room == 0 {
            return Err(std::io::Error::other("an XML node passes the text limit"));
        }
        let len = buf.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        let read = self.part.read(&mut buf[..len])?;
        self.given += read as u64;
        Ok(read)
    }
}

/// One XML part read event by event, with the configuration calamine's readers use. A node is a
/// tag, or the content between two tags however many events it arrives in (calamine gathers a
/// text value across them); no node may pass the limit.
pub(super) struct XmlScan<R: Read> {
    reader: quick_xml::Reader<BufReader<Allowance<R>>>,
    limit: u64,
    deadline: Instant,
    events: u32,
}

impl<R: Read> XmlScan<R> {
    pub(super) fn new(part: R, limit: u64, deadline: Instant) -> Self {
        let mut reader = quick_xml::Reader::from_reader(BufReader::new(Allowance {
            part,
            given: 0,
            // One byte past the limit shows a node passed it.
            allowed: limit.saturating_add(1),
        }));
        reader.config_mut().check_end_names = false;
        Self {
            reader,
            limit,
            deadline,
            events: 0,
        }
    }

    /// Bytes of the part read so far.
    pub(super) fn position(&self) -> u64 {
        self.reader.buffer_position()
    }

    pub(super) fn next<'b>(&mut self, buf: &'b mut Vec<u8>) -> Result<Event<'b>, Refusal> {
        self.events = self.events.wrapping_add(1);
        if self.events.is_multiple_of(CHECK_EVERY) && Instant::now() > self.deadline {
            return Err(Refusal::TimedOut);
        }
        buf.clear();
        match self.reader.read_event_into(buf) {
            Ok(event) => {
                if matches!(event, Event::Start(_) | Event::End(_) | Event::Empty(_)) {
                    let next_node = self.reader.buffer_position();
                    self.reader.get_mut().get_mut().allowed =
                        next_node.saturating_add(self.limit).saturating_add(1);
                }
                Ok(event)
            }
            Err(_) => {
                let part = self.reader.get_ref().get_ref();
                if part.given >= part.allowed {
                    Err(Refusal::TooMuchText {
                        measured: self.limit.saturating_add(1),
                    })
                } else {
                    Err(Refusal::Unmeasurable)
                }
            }
        }
    }

    /// Reads past the element just started, to its end.
    pub(super) fn skip(&mut self, buf: &mut Vec<u8>) -> Result<(), Refusal> {
        let mut depth = 0u32;
        loop {
            match self.next(buf)? {
                Event::Start(_) => depth += 1,
                Event::End(_) if depth == 0 => return Ok(()),
                Event::End(_) => depth -= 1,
                Event::Eof => return Err(Refusal::Unmeasurable),
                _ => {}
            }
        }
    }
}

/// One XML part of an XLSX or XLSB package. A cell's content (an inline string gathered across
/// rich-text runs, a value, a formula) may not pass the text limit; in the shared strings, neither
/// may one string's content nor all the strings with the room reserved for their count. The
/// elements calamine keeps one of each are counted: sheets, cell formats in `cellXfs`, number
/// formats in `numFmts` and relationships. Workbook relationships also give the worksheet parts to
/// check, regardless of their filename suffix.
fn check_xlsx_part<R: Read>(
    part: R,
    deadline: Instant,
    text_limit: u64,
    name: &str,
) -> Result<Vec<String>, Refusal> {
    let mut scan = XmlScan::new(part, text_limit, deadline);
    let mut buf = Vec::new();
    let mut cell: Option<u64> = None;
    let mut strings = SharedStrings::default();
    let mut targets = Vec::new();
    let sheet_base = name.strip_suffix("_rels/workbook.xml.rels");
    let (mut sheets, mut formats, mut number_formats, mut relationships) = (0, 0, 0, 0);
    let (mut in_formats, mut in_number_formats) = (false, false);
    // The relationships calamine reads: the package's and the workbook's.
    let read_relationships =
        name == "_rels/.rels" || name.ends_with("workbook.xml.rels") || name == XLSB_RELATIONSHIPS;
    loop {
        let event = match scan.next(&mut buf) {
            Ok(event) => event,
            // Calamine stops reading the part where its XML breaks, as this scan does.
            Err(Refusal::Unmeasurable) => return Ok(targets),
            Err(refusal) => return Err(refusal),
        };
        let position = scan.position();
        match &event {
            Event::Start(e) if e.local_name().as_ref() == b"c" && cell.is_none() => {
                cell = Some(position);
            }
            Event::End(e) if e.local_name().as_ref() == b"c" => cell = None,
            Event::Eof => return Ok(targets),
            _ => {}
        }
        if let Some(start) = cell {
            within(position - start, text_limit)?;
        }
        match &event {
            Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                b"sheet" => count(&mut sheets, MAX_SHEETS)?,
                b"xf" if in_formats => count(&mut formats, MAX_STYLES)?,
                b"numFmt" if in_number_formats => count(&mut number_formats, MAX_STYLES)?,
                b"Relationship" if read_relationships => {
                    count(&mut relationships, MAX_RELATIONSHIPS)?;
                }
                b"cellXfs" => in_formats = matches!(event, Event::Start(_)),
                b"numFmts" => in_number_formats = matches!(event, Event::Start(_)),
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                b"cellXfs" => in_formats = false,
                b"numFmts" => in_number_formats = false,
                _ => {}
            },
            _ => {}
        }
        if name.ends_with("sharedstrings.xml") {
            strings.read(&event, position);
            if let Some(start) = strings.current {
                within(position - start, text_limit)?;
            }
            within(strings.held(), text_limit)?;
        }
        if let Some(base) = sheet_base
            && let Event::Start(e) | Event::Empty(e) = &event
            && e.local_name().as_ref() == b"Relationship"
            && attribute(e, b"Type").is_some_and(|typ| typ.ends_with("/worksheet"))
            && let Some(target) = e
                .attributes()
                .with_checks(false)
                .flatten()
                .find(|attr| attr.key.as_ref() == b"Target")
            && let Ok(target) = scan.reader.decoder().decode(&target.value)
        {
            targets.push(match target.strip_prefix('/') {
                Some(absolute) => absolute.to_string(),
                None => format!("{base}{target}"),
            });
        }
    }
}

/// The shared strings calamine's XLSX reader holds as it reads them: the text of each item's
/// `t` elements outside phonetic runs, and a `String` for each item or for the count the `sst`
/// element declares, whichever is more, since it reserves room for that count first.
#[derive(Default)]
struct SharedStrings {
    started: bool,
    reserved: u64,
    items: u64,
    text: u64,
    /// Where the item being read began.
    current: Option<u64>,
    in_text: bool,
    phonetic: bool,
}

impl SharedStrings {
    fn read(&mut self, event: &Event<'_>, position: u64) {
        if !self.started {
            if let Event::Start(e) | Event::Empty(e) = event
                && e.local_name().as_ref() == b"sst"
            {
                self.started = true;
                // Calamine parses the count as digits only, without a sign.
                self.reserved = attribute(e, b"uniqueCount")
                    .filter(|count| !count.starts_with('+'))
                    .and_then(|count| count.parse::<u64>().ok())
                    .unwrap_or(0);
            }
            return;
        }
        match event {
            Event::Start(e) => match e.local_name().as_ref() {
                b"si" if self.current.is_none() => self.current = Some(position),
                b"rPh" => self.phonetic = true,
                b"t" if !self.phonetic => self.in_text = true,
                _ => {}
            },
            Event::Empty(e) if e.local_name().as_ref() == b"si" && self.current.is_none() => {
                self.items += 1;
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"si" if self.current.is_some() => {
                    self.current = None;
                    self.items += 1;
                }
                b"rPh" => self.phonetic = false,
                b"t" => self.in_text = false,
                _ => {}
            },
            Event::Text(t) if self.in_text && self.current.is_some() => {
                self.text = self.text.saturating_add(t.len() as u64);
            }
            Event::CData(t) if self.in_text && self.current.is_some() => {
                self.text = self.text.saturating_add(t.len() as u64);
            }
            // A character or entity reference is at most four bytes of text.
            Event::GeneralRef(_) if self.in_text && self.current.is_some() => {
                self.text = self.text.saturating_add(4);
            }
            _ => {}
        }
    }

    /// Bytes held: each string's text and its `String`.
    fn held(&self) -> u64 {
        self.reserved
            .max(self.items)
            .saturating_mul(std::mem::size_of::<String>() as u64)
            .saturating_add(self.text)
    }
}

/// The parts calamine's XLSX and XLSB readers would read, checked before they open the package: no
/// XML node and no cell's content past the text limit, and the shared strings either reader holds
/// within it in all. The XLSX reader stops at once without the package relationships, so a package
/// without them has only the parts the XLSB reader opens on its own checked.
pub(crate) fn check_xlsx(bytes: &[u8], deadline: Instant) -> Result<(), Refusal> {
    check_xlsx_within(bytes, deadline, MAX_TEXT_BYTES)
}

pub(super) fn check_xlsx_within(
    bytes: &[u8],
    deadline: Instant,
    text_limit: u64,
) -> Result<(), Refusal> {
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return Ok(());
    };
    // Calamine finds parts by name regardless of case and slash direction.
    let normalized = |name: &str| name.replace('\\', "/").to_ascii_lowercase();
    let xlsx = zip
        .file_names()
        .any(|name| normalized(name) == "_rels/.rels");
    let parts = zip
        .file_names()
        .filter(|name| {
            let name = normalized(name);
            name == XLSB_SHARED_STRINGS
                || name == XLSB_WORKBOOK
                || name == XLSB_STYLES
                || name == XLSB_RELATIONSHIPS
                || (xlsx && (name.ends_with(".xml") || name.ends_with(".rels")))
        })
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut sheet_targets = HashSet::new();
    for name in parts {
        let normal = normalized(&name);
        // A part that cannot be opened is not read by calamine either.
        let Ok(part) = zip.by_name(&name) else {
            continue;
        };
        if normal == XLSB_SHARED_STRINGS {
            check_xlsb_shared_strings(part, deadline, text_limit)?;
        } else if normal == XLSB_WORKBOOK {
            check_xlsb_workbook(part, deadline, text_limit)?;
        } else if normal == XLSB_STYLES {
            check_xlsb_styles(part, deadline, text_limit)?;
        } else {
            sheet_targets.extend(
                check_xlsx_part(part, deadline, text_limit, &normal)?
                    .into_iter()
                    .map(|target| normalized(&target)),
            );
        }
    }
    // XML-suffixed targets were checked above. A worksheet's relationship can also name any
    // other ZIP part; the reader opens that part as XML too.
    let sheets = zip
        .file_names()
        .filter(|name| {
            let name = normalized(name);
            !name.ends_with(".xml") && !name.ends_with(".rels") && sheet_targets.contains(&name)
        })
        .map(str::to_string)
        .collect::<Vec<_>>();
    for name in sheets {
        if let Ok(part) = zip.by_name(&name) {
            check_xlsx_part(part, deadline, text_limit, &normalized(&name))?;
        }
    }
    Ok(())
}

/// The part calamine's XLSB reader takes its shared strings from, as its path cache names it.
const XLSB_SHARED_STRINGS: &str = "xl/sharedstrings.bin";
/// The XML part the XLSB reader reads its sheets' places from.
const XLSB_RELATIONSHIPS: &str = "xl/_rels/workbook.bin.rels";
/// The parts the XLSB reader lists its sheets in and takes its cell formats from.
const XLSB_WORKBOOK: &str = "xl/workbook.bin";
const XLSB_STYLES: &str = "xl/styles.bin";

/// The sheets calamine's XLSB reader keeps (`read_workbook`, `xlsb/mod.rs`): one for each
/// `BrtBundleSh` record before `BrtEndBundleShs`, every record's data read on the way.
fn check_xlsb_workbook<R: Read>(
    part: R,
    deadline: Instant,
    text_limit: u64,
) -> Result<(), Refusal> {
    let mut records = XlsbRecords {
        part,
        buf: Vec::new(),
        limit: text_limit,
        deadline,
        read: 0,
    };
    let mut sheets = 0;
    loop {
        let Some(typ) = records.record_type() else {
            return Ok(());
        };
        if records.fill()?.is_none() {
            return Ok(());
        }
        match typ {
            0x009C => count(&mut sheets, MAX_SHEETS)?,
            0x0090 => return Ok(()),
            _ => {}
        }
        records.buf.clear();
    }
}

/// The cell formats calamine's XLSB reader keeps: one for each `BrtXF` record of the cell-format
/// block, up to the count `BrtBeginCellXFs` declares. Like the reader, the walk reads the data only
/// of the records it looks for (the number-format block and the cell-format block), taking the
/// bytes of any other as the next record's type.
fn check_xlsb_styles<R: Read>(part: R, deadline: Instant, text_limit: u64) -> Result<(), Refusal> {
    let mut records = XlsbRecords {
        part,
        buf: Vec::new(),
        limit: text_limit,
        deadline,
        read: 0,
    };
    let mut formats = 0;
    let mut checked = 0u32;
    loop {
        // Unrecognized types do not call fill(), which checks the deadline for record bodies.
        checked = checked.wrapping_add(1);
        if checked.is_multiple_of(CHECK_EVERY) && Instant::now() > deadline {
            return Err(Refusal::TimedOut);
        }
        let Some(typ) = records.record_type() else {
            return Ok(());
        };
        if let block @ (0x0267 | 0x0269) = typ {
            // BrtBeginFmts or BrtBeginCellXFs, then the records it counts.
            if records.fill()?.is_none() {
                return Ok(());
            }
            let Some(declared) = read_u32(&records.buf, 0) else {
                return Ok(());
            };
            let wanted = if block == 0x0267 { 0x002C } else { 0x002F };
            for _ in 0..declared {
                if records.next_of(wanted, None)?.is_none() {
                    return Ok(());
                }
                if block == 0x0269 {
                    count(&mut formats, MAX_STYLES)?;
                }
            }
            if block == 0x0269 {
                return Ok(());
            }
        }
        records.buf.clear();
    }
}

/// The shared strings calamine's XLSB reader holds once it opens a workbook: as many items as the
/// `BrtBeginSst` record counts, each decoded from UTF-16 into a `String` as `wide_str` decodes it.
/// No record may pass the limit either, since the reader sizes its buffer to a record's declared
/// length before reading it.
fn check_xlsb_shared_strings<R: Read>(
    part: R,
    deadline: Instant,
    text_limit: u64,
) -> Result<(), Refusal> {
    let mut records = XlsbRecords {
        part,
        buf: Vec::new(),
        limit: text_limit,
        deadline,
        read: 0,
    };
    // Where calamine's reader fails, the workbook does not open and nothing more is held.
    if records.next_of(0x009F, None)?.is_none() {
        return Ok(());
    }
    let Some(count) = read_u32(&records.buf, 4) else {
        return Ok(());
    };
    let mut held = 0u64;
    for _ in 0..count {
        // Blocks of future records are skipped.
        if records.next_of(0x0013, Some((0x0023, 0x0024)))?.is_none() {
            return Ok(());
        }
        let Some(chars) = records.buf.get(1..).and_then(|item| read_u32(item, 0)) else {
            return Ok(());
        };
        let Some(wide) = records.buf.get(5..5 + 2 * chars as usize) else {
            return Ok(());
        };
        let string = encoding_rs::UTF_16LE.decode(wide).0.into_owned();
        held = held
            .saturating_add(std::mem::size_of::<String>() as u64)
            .saturating_add(string.capacity() as u64);
        within(held, text_limit)?;
    }
    Ok(())
}

/// An XLSB part's records, read as calamine's `RecordIter` reads them, into a buffer that only
/// grows.
struct XlsbRecords<R> {
    part: R,
    buf: Vec<u8>,
    limit: u64,
    deadline: Instant,
    read: u32,
}

impl<R: Read> XlsbRecords<R> {
    fn byte(&mut self) -> Option<u8> {
        let mut byte = [0];
        self.part.read_exact(&mut byte).ok()?;
        Some(byte[0])
    }

    fn record_type(&mut self) -> Option<u16> {
        let first = self.byte()?;
        if first & 0x80 == 0 {
            return Some(u16::from(first));
        }
        Some(u16::from(first & 0x7F) + (u16::from(self.byte()? & 0x7F) << 7))
    }

    /// Reads a record's data into the buffer. A declared length past the limit is refused before
    /// the buffer would grow to it.
    fn fill(&mut self) -> Result<Option<()>, Refusal> {
        self.read = self.read.wrapping_add(1);
        if self.read.is_multiple_of(CHECK_EVERY) && Instant::now() > self.deadline {
            return Err(Refusal::TimedOut);
        }
        let Some(mut byte) = self.byte() else {
            return Ok(None);
        };
        let mut len = usize::from(byte & 0x7F);
        for shift in 1..4 {
            if byte & 0x80 == 0 {
                break;
            }
            let Some(next) = self.byte() else {
                return Ok(None);
            };
            byte = next;
            len += usize::from(byte & 0x7F) << (7 * shift);
        }
        within(len as u64, self.limit)?;
        if self.buf.len() < len {
            self.buf.resize(len, 0);
        }
        Ok(self.part.read_exact(&mut self.buf[..len]).ok())
    }

    /// Reads on to the next record of `wanted`, skipping each block from a record of the first
    /// type in `blocks` to one of the second, as calamine's `next_skip_blocks` does.
    fn next_of(&mut self, wanted: u16, blocks: Option<(u16, u16)>) -> Result<Option<()>, Refusal> {
        loop {
            let Some(typ) = self.record_type() else {
                return Ok(None);
            };
            if self.fill()?.is_none() {
                return Ok(None);
            }
            if typ == wanted {
                return Ok(Some(()));
            }
            if let Some((start, end)) = blocks
                && typ == start
            {
                loop {
                    let Some(typ) = self.record_type() else {
                        return Ok(None);
                    };
                    if typ == end {
                        break;
                    }
                    if self.fill()?.is_none() {
                        return Ok(None);
                    }
                }
                if self.fill()?.is_none() {
                    return Ok(None);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "xml_bounds_tests.rs"]
mod tests;
