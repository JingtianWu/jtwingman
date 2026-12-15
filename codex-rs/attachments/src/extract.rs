//! Text read from documents: plain text, PDF through PDFium, word-processor files through macOS
//! `textutil`, workbooks through calamine, and PowerPoint decks as Markdown. Attachments and files
//! read on disk share these readers.

use crate::MAX_FILE_BYTES;
use crate::classify;
use crate::presentation;
use crate::workbook_bounds;
use crate::workbook_bounds::MAX_TEXT_BYTES;
use crate::workbook_bounds::Refusal;
use calamine::Data;
use calamine::Ods;
use calamine::OdsError;
use calamine::Range;
use calamine::Reader;
use calamine::SheetType;
use calamine::SheetVisible;
use calamine::Sheets;
use calamine::Xls;
use calamine::XlsError;
use calamine::Xlsb;
use calamine::XlsbError;
use calamine::Xlsx;
use calamine::XlsxError;
use codex_utils_pdf::PageRange;
use codex_utils_pdf::PdfContent;
use codex_utils_pdf::PdfError;
use codex_utils_pdf::PdfLimits;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

/// How long reading one document may take.
pub const EXTRACTION_TIMEOUT: Duration = Duration::from_secs(10);
/// Pages of a PDF one read covers, from the start or from a requested selection.
pub(crate) const MAX_PDF_PAGES: usize = 20;
pub(crate) const PDF_LIMITS: PdfLimits = PdfLimits {
    max_pages: MAX_PDF_PAGES,
    min_text_chars: 200,
    max_pixels: 4_000_000,
};
/// Bytes of a file read to tell what it is.
const HEAD_BYTES: u64 = 1024 * 1024;
/// Rows of one sheet a workbook read shows.
const MAX_SHEET_ROWS: usize = 5_000;
/// Columns of one sheet a workbook read shows, counted from column A.
const MAX_SHEET_COLUMNS: usize = 256;
/// What the bytes of a PowerPoint deck show.
const PRESENTATION_MIME: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation";
/// What the bytes of an OLE compound file of no known kind show.
const COMPOUND_FILE_MIME: &str = "application/x-ole-storage";

/// Word-processor formats `textutil` reads, by the media type their bytes show.
pub(crate) fn textutil_format(mime: &str) -> Option<&'static str> {
    match mime {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Some("docx"),
        "application/msword" => Some("doc"),
        "application/rtf" | "text/rtf" => Some("rtf"),
        "application/vnd.oasis.opendocument.text" => Some("odt"),
        _ => None,
    }
}

#[derive(Debug)]
pub(crate) enum ReadError {
    Failed,
    TimedOut,
}

/// Reads the first pages of a PDF on a blocking thread, giving up after the extraction timeout.
pub(crate) async fn pdf(bytes: Vec<u8>) -> Result<Result<PdfContent, PdfError>, ReadError> {
    pdf_pages(bytes, None).await
}

/// Reads a PDF's requested pages, or its first pages, on a blocking thread, giving up after the
/// extraction timeout.
async fn pdf_pages(
    bytes: Vec<u8>,
    requested: Option<Vec<usize>>,
) -> Result<Result<PdfContent, PdfError>, ReadError> {
    let task = tokio::task::spawn_blocking(move || {
        codex_utils_pdf::extract(&bytes, PDF_LIMITS, requested.as_deref())
    });
    match tokio::time::timeout(EXTRACTION_TIMEOUT, task).await {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(_)) => Err(ReadError::Failed),
        Err(_) => Err(ReadError::TimedOut),
    }
}

/// The plain text of a word-processor file. The format is given rather than detected, so a
/// file that is not what its bytes claimed fails instead of being read as something else.
pub(crate) async fn textutil(path: &Path, format: &str) -> Result<String, ReadError> {
    let child = tokio::process::Command::new("/usr/bin/textutil")
        .args(["-format", format, "-convert", "txt", "-stdout"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| ReadError::Failed)?;
    let output = tokio::time::timeout(EXTRACTION_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| ReadError::TimedOut)?
        .map_err(|_| ReadError::Failed)?;
    // A mismatched format still exits successfully, with nothing on stdout and the reason on
    // stderr.
    if !output.status.success() || !output.stderr.is_empty() || output.stdout.is_empty() {
        return Err(ReadError::Failed);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A document format JT reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentFormat {
    Pdf,
    /// A word-processor file, by the format name `textutil` takes.
    WordProcessor(&'static str),
    /// A workbook, by its format's usual name ("XLSX", "XLSB", "XLS" or "ODS").
    Spreadsheet(&'static str),
    /// A PowerPoint deck (PPTX).
    Presentation,
}

impl DocumentFormat {
    /// The format's usual name, such as "PDF" or "DOCX".
    pub fn name(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::WordProcessor("docx") => "DOCX",
            Self::WordProcessor("doc") => "DOC",
            Self::WordProcessor("rtf") => "RTF",
            Self::WordProcessor("odt") => "ODT",
            Self::WordProcessor(_) => "word-processor",
            Self::Spreadsheet(name) => name,
            Self::Presentation => "PPTX",
        }
    }
}

/// What a file is, by its first bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileKind {
    Text,
    Document(DocumentFormat),
    /// An OLE compound file the sniffer cannot name, such as some DOC files or a
    /// password-protected Office file; read as a workbook or a DOC file when a reader takes it.
    CompoundFile,
    /// Anything else, with the media type its bytes show when they show one.
    Other(Option<String>),
}

/// Workbook formats, by the media type their bytes show. XLSM and XLSB show as XLSX.
fn spreadsheet_name(mime: &str) -> Option<&'static str> {
    match mime {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some("XLSX"),
        "application/vnd.ms-excel" => Some("XLS"),
        "application/vnd.oasis.opendocument.spreadsheet" => Some("ODS"),
        _ => None,
    }
}

/// A document's format comes from its signature. Other bytes are text unless they hold a NUL
/// byte outside UTF-16 text, so text that merely starts like a known format still reads as text.
pub(crate) fn file_kind(head: &[u8]) -> FileKind {
    let sniffed = classify::sniff_mime(head);
    if let Some(mime) = sniffed.as_deref() {
        if mime == "application/pdf" {
            return FileKind::Document(DocumentFormat::Pdf);
        }
        if let Some(format) = textutil_format(mime) {
            return FileKind::Document(DocumentFormat::WordProcessor(format));
        }
        if let Some(name) = spreadsheet_name(mime) {
            return FileKind::Document(DocumentFormat::Spreadsheet(name));
        }
        if mime == PRESENTATION_MIME {
            return FileKind::Document(DocumentFormat::Presentation);
        }
        if mime == COMPOUND_FILE_MIME {
            return FileKind::CompoundFile;
        }
        if classify::class_from_mime(Some(mime)) == classify::Class::Text {
            return FileKind::Text;
        }
    }
    let utf16_bom =
        head.len() >= 2 && matches!(u16::from_le_bytes([head[0], head[1]]), 0xfeff | 0xfffe);
    let binary = !utf16_bom
        && head.contains(&0)
        && (sniffed.is_some() || classify::utf16_charset(head).is_none());
    if binary {
        FileKind::Other(sniffed)
    } else {
        FileKind::Text
    }
}

/// What a document read from disk gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub format: DocumentFormat,
    pub text: String,
    /// Pages with little text, as PNG images in page order.
    pub page_images: Vec<PageImage>,
    /// What was read of a PDF's pages.
    pub pages: Option<PagesRead>,
    /// A workbook sheet was cut at the row or column cap; the sheet's text says where.
    pub sheets_cut: bool,
}

/// A page rendered as a PNG image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageImage {
    /// The page's number, from 1.
    pub page: usize,
    pub png: Vec<u8>,
}

/// What reading a PDF covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagesRead {
    /// The numbers of the pages read, from 1, in order.
    pub numbers: Vec<usize>,
    pub total: usize,
    /// The pages were a requested selection rather than the first pages.
    pub requested: bool,
    /// The requested range held more pages than one read covers, so only this many were kept.
    pub selection_limited_to: Option<usize>,
    /// Requested pages past the end of the document were left out.
    pub requested_pages_missing: bool,
    /// The text stopped at the reader's cap.
    pub text_truncated: bool,
    /// A page image was rendered below screen resolution, or left out.
    pub images_truncated: bool,
}

/// Why a file could not be read as a document.
#[derive(Debug, thiserror::Error)]
pub enum DocumentError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The file, or the text a workbook in it would expand to in memory, is over the limit;
    /// `size` is what was measured when it was refused.
    #[error("the document is {size} bytes, over the {limit}-byte limit")]
    TooLarge { size: u64, limit: usize },
    #[error("the document is password-protected")]
    Password,
    #[error("the document could not be read")]
    Unreadable,
    #[error("reading the document took too long")]
    TimedOut,
    #[error("the PDF reader library is not available")]
    ReaderUnavailable,
    /// The requested pages are not a page range; the reason says why.
    #[error("{0}")]
    InvalidPages(String),
    #[error("none of the requested pages exist in this {page_count}-page document")]
    NoRequestedPages { page_count: usize },
    /// A sheet would be built in memory with more than `limit` cells; it is refused unread.
    #[error("a sheet spans more than {limit} cells")]
    SheetTooLarge { limit: u64 },
    /// The bytes show a format no reader takes, named by its media type when known.
    #[error("the file is not in a format JT reads")]
    Unsupported { mime: Option<String> },
}

/// Reads the file at `path` as a document when its bytes show a format JT reads: PDF, DOC, DOCX,
/// RTF, ODT, XLSX, XLSM, XLSB, XLS, ODS or PPTX. `pdf_pages` selects a PDF's pages from text such as
/// "1-5" or "1,3,5-7"; other formats ignore it. `Ok(None)` means the bytes show text, to be read
/// as text.
pub async fn read_document(
    path: &Path,
    pdf_pages: Option<&str>,
) -> Result<Option<Document>, DocumentError> {
    let selection = pdf_pages
        .map(|range| codex_utils_pdf::parse_page_range(range, MAX_PDF_PAGES))
        .transpose()
        .map_err(DocumentError::InvalidPages)?;
    let deadline = tokio::time::Instant::now() + EXTRACTION_TIMEOUT;
    let owned = path.to_path_buf();
    let (size, head) = tokio::time::timeout_at(
        deadline,
        tokio::task::spawn_blocking(move || -> std::io::Result<(u64, Vec<u8>)> {
            let file = std::fs::File::open(&owned)?;
            let size = file.metadata()?.len();
            let mut head = Vec::new();
            file.take(HEAD_BYTES).read_to_end(&mut head)?;
            Ok((size, head))
        }),
    )
    .await
    .map_err(|_| DocumentError::TimedOut)?
    .map_err(|err| DocumentError::Io(std::io::Error::other(err)))??;
    let (format, container_mime) = match file_kind(&head) {
        FileKind::Text => return Ok(None),
        // ZIP entry order can keep the signature sniffer from identifying a workbook.
        FileKind::Other(Some(mime)) if mime == "application/zip" => {
            (DocumentFormat::Spreadsheet("XLSX"), Some("application/zip"))
        }
        FileKind::Other(mime) => return Err(DocumentError::Unsupported { mime }),
        FileKind::Document(format) => (format, None),
        FileKind::CompoundFile => (DocumentFormat::Spreadsheet("XLS"), Some(COMPOUND_FILE_MIME)),
    };
    if size > MAX_FILE_BYTES as u64 {
        return Err(DocumentError::TooLarge {
            size,
            limit: MAX_FILE_BYTES,
        });
    }
    // A file that is slow to arrive, such as one still downloading, counts against the same limit.
    let (read, container_mime) = tokio::time::timeout_at(deadline, async {
        // A bare ZIP holding a presentation part is a deck; any other is tried as a workbook.
        let (format, container_mime) = match container_mime {
            Some("application/zip") if is_deck_file(path, deadline.into_std()).await? => {
                (DocumentFormat::Presentation, None)
            }
            container_mime => (format, container_mime),
        };
        let read = match read_format(path, format, selection, deadline.into_std()).await {
            // A compound file that is no workbook may be a DOC file: `textutil` checks the format
            // it is given.
            Err(DocumentError::Unreadable) if container_mime == Some(COMPOUND_FILE_MIME) => {
                read_format(
                    path,
                    DocumentFormat::WordProcessor("doc"),
                    None,
                    deadline.into_std(),
                )
                .await
            }
            read => read,
        };
        Ok::<_, DocumentError>((read, container_mime))
    })
    .await
    .map_err(|_| DocumentError::TimedOut)??;
    match read {
        // A generic container no reader takes is not a damaged document.
        Err(DocumentError::Unreadable) if container_mime.is_some() => {
            Err(DocumentError::Unsupported {
                mime: container_mime.map(str::to_string),
            })
        }
        read => read.map(Some),
    }
}

/// Whether the ZIP file at `path` holds a deck's presentation part.
async fn is_deck_file(path: &Path, deadline: Instant) -> Result<bool, DocumentError> {
    let bytes = tokio::fs::read(path).await?;
    tokio::task::spawn_blocking(move || presentation::is_deck(&bytes, deadline))
        .await
        .map_err(|_| DocumentError::Unreadable)
}

/// Reads the file as `format`. A deck or workbook is read against `deadline`, the read's own, so
/// its blocking thread stops when the read gives up rather than a full timeout later.
async fn read_format(
    path: &Path,
    format: DocumentFormat,
    selection: Option<PageRange>,
    deadline: Instant,
) -> Result<Document, DocumentError> {
    match format {
        DocumentFormat::Pdf => {
            let bytes = tokio::fs::read(path).await?;
            let selection_limited_to = selection
                .as_ref()
                .filter(|selection| selection.truncated)
                .map(|selection| selection.pages.len());
            let requested = selection.map(|selection| selection.pages);
            let explicit = requested.is_some();
            let content = match pdf_pages(bytes, requested).await {
                Ok(Ok(content)) => content,
                Ok(Err(PdfError::Password)) => return Err(DocumentError::Password),
                Ok(Err(PdfError::Unavailable)) => return Err(DocumentError::ReaderUnavailable),
                Ok(Err(PdfError::NoRequestedPages { page_count })) => {
                    return Err(DocumentError::NoRequestedPages { page_count });
                }
                Ok(Err(err)) => {
                    tracing::warn!("PDF could not be read: {err}");
                    return Err(DocumentError::Unreadable);
                }
                Err(ReadError::TimedOut) => return Err(DocumentError::TimedOut),
                Err(ReadError::Failed) => return Err(DocumentError::Unreadable),
            };
            Ok(Document {
                format,
                pages: Some(PagesRead {
                    numbers: content.pages,
                    total: content.page_count,
                    requested: explicit,
                    selection_limited_to,
                    requested_pages_missing: content.pages_omitted,
                    text_truncated: content.text_truncated,
                    images_truncated: content.images_truncated,
                }),
                text: content.text,
                page_images: content
                    .images
                    .into_iter()
                    .map(|image| PageImage {
                        page: image.page,
                        png: image.png,
                    })
                    .collect(),
                sheets_cut: false,
            })
        }
        DocumentFormat::WordProcessor(name) => match textutil(path, name).await {
            Ok(text) => Ok(Document {
                format,
                text,
                page_images: Vec::new(),
                pages: None,
                sheets_cut: false,
            }),
            Err(ReadError::TimedOut) => Err(DocumentError::TimedOut),
            Err(ReadError::Failed) => Err(DocumentError::Unreadable),
        },
        DocumentFormat::Presentation => {
            let bytes = tokio::fs::read(path).await?;
            let text = tokio::task::spawn_blocking(move || presentation::read(&bytes, deadline))
                .await
                .map_err(|_| DocumentError::Unreadable)??;
            Ok(Document {
                format,
                text,
                page_images: Vec::new(),
                pages: None,
                sheets_cut: false,
            })
        }
        DocumentFormat::Spreadsheet(_) => {
            let bytes = tokio::fs::read(path).await?;
            let (name, text, sheets_cut) =
                tokio::task::spawn_blocking(move || spreadsheet(&bytes, deadline))
                    .await
                    .map_err(|_| DocumentError::Unreadable)??;
            Ok(Document {
                format: DocumentFormat::Spreadsheet(name),
                text,
                page_images: Vec::new(),
                pages: None,
                sheets_cut,
            })
        }
    }
}

/// A workbook opened from bytes, with its format's usual name.
type OpenedWorkbook<'a> = (Sheets<Cursor<&'a [u8]>>, &'static str);

fn refused(refusal: Refusal) -> DocumentError {
    match refusal {
        Refusal::TooManyCells => DocumentError::SheetTooLarge {
            limit: workbook_bounds::MAX_BUILT_CELLS,
        },
        Refusal::TooMuchText { measured } => too_much_text(measured, MAX_TEXT_BYTES),
        Refusal::TooManyElements => {
            tracing::warn!(
                "workbook lists more sheets, cell formats or relationships than a spreadsheet \
                 application makes"
            );
            DocumentError::Unreadable
        }
        Refusal::Unmeasurable => DocumentError::Unreadable,
        Refusal::TimedOut => DocumentError::TimedOut,
    }
}

/// A workbook whose text, as read or as a reader would hold it, passes `limit` bytes.
fn too_much_text(measured: u64, limit: u64) -> DocumentError {
    DocumentError::TooLarge {
        size: measured,
        limit: usize::try_from(limit).unwrap_or(usize::MAX),
    }
}

/// Opens a workbook by its content, trying each reader in turn, and stops at the first that
/// finds it password-protected. The XLS and ODS readers build every sheet in memory as they
/// open, so their sheets are measured first; the XLSX reader holds its shared strings, and every
/// reader buffers an XML node whole, so their parts are checked first.
fn open_workbook(bytes: &[u8], deadline: Instant) -> Result<OpenedWorkbook<'_>, DocumentError> {
    workbook_bounds::check_xls(bytes, deadline).map_err(refused)?;
    match calamine::open_workbook_from_rs::<Xls<_>, _>(Cursor::new(bytes)) {
        Ok(workbook) => return Ok((Sheets::Xls(workbook), "XLS")),
        Err(XlsError::Password) => return Err(DocumentError::Password),
        Err(_) => {}
    }
    workbook_bounds::check_xlsx(bytes, deadline).map_err(refused)?;
    match calamine::open_workbook_from_rs::<Xlsx<_>, _>(Cursor::new(bytes)) {
        Ok(workbook) => return Ok((Sheets::Xlsx(workbook), "XLSX")),
        Err(XlsxError::Password) => return Err(DocumentError::Password),
        Err(_) => {}
    }
    match calamine::open_workbook_from_rs::<Xlsb<_>, _>(Cursor::new(bytes)) {
        Ok(workbook) => return Ok((Sheets::Xlsb(workbook), "XLSB")),
        Err(XlsbError::Password) => return Err(DocumentError::Password),
        Err(_) => {}
    }
    workbook_bounds::check_ods(bytes, deadline).map_err(refused)?;
    match calamine::open_workbook_from_rs::<Ods<_>, _>(Cursor::new(bytes)) {
        Ok(workbook) => Ok((Sheets::Ods(workbook), "ODS")),
        Err(OdsError::Password) => Err(DocumentError::Password),
        Err(err) => {
            tracing::warn!("workbook could not be read: {err}");
            Err(DocumentError::Unreadable)
        }
    }
}

/// A workbook's visible worksheets, each under a header naming it, as tab-separated rows of
/// their cached values, a sheet cut at the caps ending with a note of where; and whether any was.
fn spreadsheet(
    bytes: &[u8],
    deadline: Instant,
) -> Result<(&'static str, String, bool), DocumentError> {
    spreadsheet_within(bytes, deadline, MAX_TEXT_BYTES)
}

/// [`spreadsheet`], refusing a workbook whose text passes `limit` bytes as it is read, so a
/// string repeated in many cells is never copied past the limit.
fn spreadsheet_within(
    bytes: &[u8],
    deadline: Instant,
    limit: u64,
) -> Result<(&'static str, String, bool), DocumentError> {
    let (mut workbook, name) = open_workbook(bytes, deadline)?;
    let sheets = workbook.sheets_metadata().to_vec();
    let mut text = String::new();
    let mut any_cut = false;
    for sheet in sheets
        .iter()
        .filter(|sheet| sheet.visible == SheetVisible::Visible && sheet.typ == SheetType::WorkSheet)
    {
        // Finding each sheet takes calamine a search of the list, so a long list is checked
        // against the read's deadline sheet by sheet.
        if now() > deadline {
            return Err(DocumentError::TimedOut);
        }
        let written = text.len() as u64;
        // A sheet that cannot be read is left out, as one that is not there.
        let Some(cells) = sheet_cells(&mut workbook, &sheet.name, deadline, written, limit)? else {
            continue;
        };
        #[cfg(test)]
        clock::sheet_read(&sheet.name);
        let mut lines = vec![format!("# ── Sheet: {} ──", sheet.name)];
        let rows = cells.rows();
        if rows.is_empty() {
            lines.push("(empty)".to_string());
        } else {
            lines.extend(rows);
        }
        if let Some(note) = cells.cut_note() {
            lines.push(note);
            any_cut = true;
        }
        lines.push(String::new());
        for line in lines {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&line);
        }
        if text.len() as u64 > limit {
            return Err(too_much_text(text.len() as u64, limit));
        }
    }
    Ok((name, text, any_cut))
}

/// The time a workbook read checks its deadline against: the real time, which a test may move
/// ahead while a sheet is read.
fn now() -> Instant {
    let now = Instant::now();
    #[cfg(test)]
    let now = now + clock::ahead();
    now
}

/// A workbook read's clock as a test moves it: how far ahead of the real time it runs, and what
/// runs once each sheet's cells are read.
#[cfg(test)]
mod clock {
    use std::cell::Cell;
    use std::cell::RefCell;
    use std::time::Duration;

    /// What runs with a sheet's name once its cells are read.
    type Hook = Box<dyn FnMut(&str)>;

    thread_local! {
        static AHEAD: Cell<Duration> = const { Cell::new(Duration::ZERO) };
        static AFTER_SHEET: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(super) fn ahead() -> Duration {
        AHEAD.get()
    }

    /// Moves the clock `by` further ahead.
    pub(super) fn move_ahead(by: Duration) {
        AHEAD.set(AHEAD.get() + by);
    }

    /// Runs `hook` with each sheet's name once its cells are read.
    pub(super) fn after_sheet(hook: impl FnMut(&str) + 'static) {
        AFTER_SHEET.set(Some(Box::new(hook)));
    }

    pub(super) fn sheet_read(name: &str) {
        AFTER_SHEET.with_borrow_mut(|hook| {
            if let Some(hook) = hook {
                hook(name);
            }
        });
    }
}

/// How many cells pass between deadline checks while a sheet is read.
const CELLS_PER_CHECK: usize = 4096;

/// A sheet's filled cells. XLSX and XLSB sheets are read cell by cell, keeping only what the
/// caps show, so a sheet is never built whole; XLS and ODS sheets were measured before opening.
/// The text kept may not take the workbook's text, `written` bytes so far, past `limit`.
fn sheet_cells(
    workbook: &mut Sheets<Cursor<&[u8]>>,
    sheet: &str,
    deadline: Instant,
    written: u64,
    limit: u64,
) -> Result<Option<SheetCells>, DocumentError> {
    let mut cells = SheetCells::new(limit.saturating_sub(written));
    let past_limit = |kept: u64| too_much_text(written.saturating_add(kept), limit);
    macro_rules! stream {
        ($reader:expr, $no_cells:expr) => {{
            let mut reader = match $reader {
                Ok(reader) => reader,
                // calamine's own range is empty for a sheet that holds no cells (a chart).
                Err(err) if $no_cells(&err) => return Ok(Some(cells)),
                Err(err) => {
                    tracing::warn!("workbook sheet could not be read: {err}");
                    return Ok(None);
                }
            };
            for read in 1usize.. {
                if read.is_multiple_of(CELLS_PER_CHECK) && now() > deadline {
                    return Err(DocumentError::TimedOut);
                }
                match reader.next_cell() {
                    Ok(Some(cell)) => {
                        let (row, column) = cell.get_position();
                        cells
                            .add(row, column, &Data::from(cell.get_value().clone()))
                            .map_err(past_limit)?;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!("workbook sheet could not be read: {err}");
                        return Ok(None);
                    }
                }
            }
        }};
    }
    match workbook {
        Sheets::Xlsx(xlsx) => stream!(xlsx.worksheet_cells_reader(sheet), |err: &XlsxError| {
            matches!(err, XlsxError::NotAWorksheet(_))
        }),
        Sheets::Xlsb(xlsb) => stream!(xlsb.worksheet_cells_reader(sheet), |_: &XlsbError| false),
        Sheets::Xls(_) | Sheets::Ods(_) => match workbook.worksheet_range(sheet) {
            Ok(range) => cells.add_range(&range).map_err(past_limit)?,
            Err(err) => {
                tracing::warn!("workbook sheet could not be read: {err}");
                return Ok(None);
            }
        },
    }
    Ok(Some(cells))
}

/// A sheet's filled cells within the caps, by row and column, and how far its cells reach.
struct SheetCells {
    kept: BTreeMap<u32, BTreeMap<u32, String>>,
    first_row: Option<u32>,
    last_row: u32,
    last_column: u32,
    /// Bytes of cell text kept, and how many may be.
    kept_bytes: u64,
    room: u64,
}

impl SheetCells {
    fn new(room: u64) -> Self {
        Self {
            kept: BTreeMap::new(),
            first_row: None,
            last_row: 0,
            last_column: 0,
            kept_bytes: 0,
            room,
        }
    }

    /// Adds a cell, failing with the bytes kept once they would pass the room.
    fn add(&mut self, row: u32, column: u32, value: &Data) -> Result<(), u64> {
        // As in calamine's ranges, an empty cell holds nothing.
        if matches!(value, Data::Empty) {
            return Ok(());
        }
        if self.first_row.is_none_or(|first| row < first) {
            self.first_row = Some(row);
            // Rows the caps no longer reach from the new first row are dropped.
            if let Ok(limit) = u32::try_from(u64::from(row) + MAX_SHEET_ROWS as u64) {
                for dropped in self.kept.split_off(&limit).into_values() {
                    for text in dropped.into_values() {
                        self.kept_bytes -= text.len() as u64;
                    }
                }
            }
        }
        self.last_row = self.last_row.max(row);
        self.last_column = self.last_column.max(column);
        let first = self.first_row.unwrap_or(row);
        if u64::from(row) < u64::from(first) + MAX_SHEET_ROWS as u64
            && (column as usize) < MAX_SHEET_COLUMNS
        {
            let text = cell_text(value);
            let kept = self.kept.entry(row).or_default();
            if let Some(previous) = kept.remove(&column) {
                self.kept_bytes -= previous.len() as u64;
            }
            self.kept_bytes = self.kept_bytes.saturating_add(text.len() as u64);
            if self.kept_bytes > self.room {
                return Err(self.kept_bytes);
            }
            kept.insert(column, text);
        }
        Ok(())
    }

    fn add_range(&mut self, range: &Range<Data>) -> Result<(), u64> {
        let Some((top, left)) = range.start() else {
            return Ok(());
        };
        for (row, column, value) in range.used_cells() {
            self.add(
                top.saturating_add(row as u32),
                left.saturating_add(column as u32),
                value,
            )?;
        }
        Ok(())
    }

    /// Where the caps cut the sheet, counting rows from the first filled one and columns from A.
    fn cut_note(&self) -> Option<String> {
        let first = self.first_row?;
        let rows = u64::from(self.last_row - first) + 1;
        let columns = u64::from(self.last_column) + 1;
        let mut cuts = Vec::new();
        if rows > MAX_SHEET_ROWS as u64 {
            cuts.push(format!("{MAX_SHEET_ROWS} of {rows} rows"));
        }
        if columns > MAX_SHEET_COLUMNS as u64 {
            cuts.push(format!("{MAX_SHEET_COLUMNS} of {columns} columns"));
        }
        (!cuts.is_empty()).then(|| format!("[Sheet cut: showing {}.]", cuts.join(" and ")))
    }

    /// The rows from the first filled one, with columns from A, trailing empty cells and rows
    /// left out.
    fn rows(&self) -> Vec<String> {
        let Some(first) = self.first_row else {
            return Vec::new();
        };
        let last = u64::from(self.last_row).min(u64::from(first) + MAX_SHEET_ROWS as u64 - 1);
        let mut rows = Vec::new();
        for row in u64::from(first)..=last {
            let mut cells = Vec::new();
            if let Some(kept) = u32::try_from(row).ok().and_then(|row| self.kept.get(&row)) {
                for (&column, text) in kept {
                    cells.resize(column as usize, String::new());
                    cells.push(text.clone());
                }
            }
            while cells.last().is_some_and(String::is_empty) {
                cells.pop();
            }
            rows.push(cells.join("\t"));
        }
        while rows.last().is_some_and(|row| row.trim().is_empty()) {
            rows.pop();
        }
        rows
    }
}

/// The rows a built sheet shows, as [`SheetCells::rows`] gives them.
#[cfg(test)]
fn sheet_rows(range: &Range<Data>) -> Vec<String> {
    let mut cells = SheetCells::new(u64::MAX);
    cells
        .add_range(range)
        .expect("a sheet within the room is kept");
    cells.rows()
}

fn cell_text(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(text) | Data::DateTimeIso(text) | Data::DurationIso(text) => text.clone(),
        Data::Int(value) => value.to_string(),
        Data::Float(value) => value.to_string(),
        Data::Bool(true) => "TRUE".to_string(),
        Data::Bool(false) => "FALSE".to_string(),
        Data::Error(error) => error.to_string(),
        Data::DateTime(value) if value.is_duration() => duration_text(value.as_f64()),
        Data::DateTime(value) => {
            let (year, month, day, hour, minute, second, milli) = value.to_ymd_hms_milli();
            let time = clock_text(hour.into(), minute, second, milli);
            let serial = value.as_f64();
            if (0.0..1.0).contains(&serial) {
                // A time of day alone.
                time
            } else if (hour, minute, second, milli) == (0, 0, 0, 0) {
                format!("{year:04}-{month:02}-{day:02}")
            } else {
                format!("{year:04}-{month:02}-{day:02} {time}")
            }
        }
    }
}

fn clock_text(hours: u64, minutes: u8, seconds: u8, millis: u16) -> String {
    if millis == 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
    }
}

/// A duration in days as hours, minutes and seconds, the hours not wrapping at a day.
fn duration_text(days: f64) -> String {
    let millis = (days * 86_400_000.0).round();
    let sign = if millis < 0.0 { "-" } else { "" };
    let millis = millis.abs() as u64;
    let text = clock_text(
        millis / 3_600_000,
        ((millis / 60_000) % 60) as u8,
        ((millis / 1_000) % 60) as u8,
        (millis % 1_000) as u16,
    );
    format!("{sign}{text}")
}

#[cfg(test)]
#[path = "extract_tests.rs"]
mod tests;
