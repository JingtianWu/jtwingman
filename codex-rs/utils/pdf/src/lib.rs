//! Text and page images from PDF documents through PDFium, and AcroForm inspection and filling.
//!
//! PDFium is a shared library loaded at runtime: from the package's resources folder when
//! packaged, next to the executable during development, or from the system library path.
//! Forms are read and written in Rust, without PDFium.

mod form;

pub use form::PdfFormError;
pub use form::PdfFormField;
pub use form::PdfFormFieldKind;
pub use form::PdfFormInspection;
pub use form::PdfFormValue;
pub use form::fill_form;
pub use form::inspect_form;

use codex_install_context::InstallContext;
use codex_utils_absolute_path::AbsolutePathBuf;
use pdfium_render::prelude::PdfPage;
use pdfium_render::prelude::PdfRenderConfig;
use pdfium_render::prelude::Pdfium;
use pdfium_render::prelude::PdfiumError;
use std::io::Cursor;
use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;

/// Text read from a document is capped here before callers apply their own limit.
const MAX_EXTRACTED_TEXT_CHARS: usize = 200_000;
/// Pages render at most at screen resolution.
const RENDER_DPI: f32 = 96.0;
const POINTS_PER_INCH: f32 = 72.0;
const MAX_RENDER_DIMENSION: u32 = 10_000;

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("the PDF reader library is not available")]
    Unavailable,
    #[error("PDF requires a password or password is incorrect.")]
    Password,
    #[error("the PDF could not be read: {0}")]
    Unreadable(String),
    #[error("PDF image extraction failed with no extractable text.")]
    NoContent,
    #[error("No requested PDF pages exist in this {page_count}-page document.")]
    NoRequestedPages { page_count: usize },
}

/// Limits for reading one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfLimits {
    /// Pages read: from the start of the document, or from a requested selection.
    pub max_pages: usize,
    /// A page with fewer characters of text than this is also rendered as an image.
    pub min_text_chars: usize,
    /// Pixels shared by all rendered pages.
    pub max_pixels: u64,
}

/// A page rendered as a PNG image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfPageImage {
    /// The page's number, from 1.
    pub page: usize,
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// What a document yielded: its text and the pages with little text as images.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfContent {
    /// Page texts in page order, separated by blank lines.
    pub text: String,
    pub images: Vec<PdfPageImage>,
    pub page_count: usize,
    /// The numbers of the pages read, from 1, in order.
    pub pages: Vec<usize>,
    /// Requested pages were left out: past the end of the document or over `max_pages`.
    pub pages_omitted: bool,
    /// The text stopped at the extraction cap.
    pub text_truncated: bool,
    /// A page that needed an image was rendered below screen resolution, or was not rendered.
    pub images_truncated: bool,
}

static PDFIUM: OnceLock<Option<Pdfium>> = OnceLock::new();

fn library_candidates(install: &InstallContext, current_exe: Option<&Path>) -> Vec<PathBuf> {
    let name = Pdfium::pdfium_platform_library_name();
    let mut candidates: Vec<PathBuf> = install
        .bundled_resource(&name)
        .map(AbsolutePathBuf::into_path_buf)
        .into_iter()
        .collect();
    if let Some(dir) = current_exe.and_then(Path::parent) {
        candidates.push(dir.join(&name));
        // Test binaries run from `deps/`, one level below the built executables.
        candidates.push(dir.join("..").join(&name));
    }
    candidates
}

/// Binds PDFium once per process; later calls reuse the first result.
fn pdfium() -> Option<&'static Pdfium> {
    PDFIUM
        .get_or_init(|| {
            let current_exe = std::env::current_exe().ok();
            library_candidates(InstallContext::current(), current_exe.as_deref())
                .into_iter()
                .filter(|path| path.exists())
                .find_map(|path| Pdfium::bind_to_library(path).ok())
                .or_else(|| Pdfium::bind_to_system_library().ok())
                .map(Pdfium::new)
        })
        .as_ref()
}

/// Whether the PDF reader library can be loaded.
pub fn is_available() -> bool {
    pdfium().is_some()
}

/// A page selection read from text such as "1-5" or "1,3,5-7".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRange {
    /// Page numbers from 1, sorted and without repeats.
    pub pages: Vec<usize>,
    /// The range held more pages than were kept.
    pub truncated: bool,
}

/// Largest page number accepted, the largest integer a double holds exactly.
const MAX_PAGE_NUMBER: u64 = (1 << 53) - 1;

fn read_page_number(value: &str, error_label: &str) -> Result<usize, String> {
    value
        .parse::<u64>()
        .ok()
        .filter(|number| (1..=MAX_PAGE_NUMBER).contains(number))
        .and_then(|number| usize::try_from(number).ok())
        .ok_or_else(|| format!("{error_label}: \"{value}\""))
}

fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Parses a page range into at most `max_pages` sorted, unique page numbers from 1. Every part
/// is checked, even past the pages kept.
pub fn parse_page_range(range: &str, max_pages: usize) -> Result<PageRange, String> {
    let mut ranges = Vec::new();
    for part in range.split(',').map(str::trim) {
        if part.is_empty() {
            continue;
        }
        let dashed = part
            .split_once('-')
            .map(|(start, end)| (start.trim(), end.trim()))
            .filter(|(start, end)| is_digits(start) && is_digits(end));
        if let Some((start, end)) = dashed {
            let start = read_page_number(start, "Invalid page range")?;
            let end = read_page_number(end, "Invalid page range")?;
            if end < start {
                return Err(format!("Invalid page range: \"{part}\""));
            }
            ranges.push((start, end));
        } else {
            if !is_digits(part) {
                return Err(format!("Invalid page number: \"{part}\""));
            }
            let number = read_page_number(part, "Invalid page number")?;
            ranges.push((number, number));
        }
    }
    ranges.sort_by_key(|(start, _)| *start);
    let mut pages: Vec<usize> = Vec::new();
    for (start, end) in ranges {
        let first = start.max(pages.last().map_or(1, |last| last + 1));
        for page in first..=end {
            if pages.len() >= max_pages {
                return Ok(PageRange {
                    pages,
                    truncated: true,
                });
            }
            pages.push(page);
        }
    }
    if pages.is_empty() {
        return Err(format!("No PDF pages matched requested range \"{range}\""));
    }
    Ok(PageRange {
        pages,
        truncated: false,
    })
}

/// Reads the text of the requested pages, or of the first pages when none are requested; a page
/// with little text is also rendered as an image, the images sharing `max_pixels`. Requested pages
/// past the end are left out, and none existing is an error.
pub fn extract(
    bytes: &[u8],
    limits: PdfLimits,
    requested: Option<&[usize]>,
) -> Result<PdfContent, PdfError> {
    let pdfium = pdfium().ok_or(PdfError::Unavailable)?;
    let document = pdfium
        .load_pdf_from_byte_slice(bytes, /*password*/ None)
        .map_err(|err| match err {
            PdfiumError::PdfiumLibraryInternalError(
                pdfium_render::prelude::PdfiumInternalError::PasswordError,
            ) => PdfError::Password,
            err => PdfError::Unreadable(err.to_string()),
        })?;
    let pages = document.pages();
    let page_count = usize::try_from(pages.len()).unwrap_or(0);
    let (selected, pages_omitted) = match requested {
        Some(requested) => {
            let selected = requested
                .iter()
                .copied()
                .filter(|number| (1..=page_count).contains(number))
                .take(limits.max_pages)
                .collect::<Vec<_>>();
            if !requested.is_empty() && selected.is_empty() {
                return Err(PdfError::NoRequestedPages { page_count });
            }
            let omitted = requested.len() > selected.len();
            (selected, omitted)
        }
        None => ((1..=page_count.min(limits.max_pages)).collect(), false),
    };
    let mut text = String::new();
    let mut text_chars = 0;
    let mut text_truncated = false;
    let mut image_pages = Vec::new();
    for &number in &selected {
        let page = pages
            .get(page_index(number)?)
            .map_err(|err| PdfError::Unreadable(err.to_string()))?;
        let page_text = page
            .text()
            .map_err(|err| PdfError::Unreadable(err.to_string()))?
            .all();
        let page_text = page_text.trim();
        if page_text.chars().count() < limits.min_text_chars {
            image_pages.push(number);
        }
        let separator = if text.is_empty() { "" } else { "\n\n" };
        let remaining = MAX_EXTRACTED_TEXT_CHARS.saturating_sub(text_chars + separator.len());
        let prefix = page_text
            .char_indices()
            .nth(remaining)
            .map_or(page_text, |(end, _)| &page_text[..end]);
        text_truncated |= prefix.len() < page_text.len();
        if !prefix.is_empty() {
            text.push_str(separator);
            text.push_str(prefix);
            text_chars += separator.len() + prefix.chars().count();
        }
    }
    let mut content = PdfContent {
        text,
        images: Vec::new(),
        page_count,
        pages: selected,
        pages_omitted,
        text_truncated,
        images_truncated: false,
    };
    if image_pages.is_empty() {
        return Ok(content);
    }

    // The remaining budget is shared only across the pages still needing an image, so an early
    // page cannot starve later ones.
    let mut remaining = limits.max_pixels;
    let rendered = (|| -> Result<(), String> {
        for (position, &number) in image_pages.iter().enumerate() {
            if remaining == 0 {
                content.images_truncated = true;
                break;
            }
            let page = pages
                .get(page_index(number).map_err(|err| err.to_string())?)
                .map_err(|err| err.to_string())?;
            let pages_left = (image_pages.len() - position) as u64;
            let page_budget = remaining.div_ceil(pages_left).max(1);
            let Some(plan) = render_size(page.width().value, page.height().value, page_budget)
            else {
                content.images_truncated = true;
                continue;
            };
            content.images_truncated |= plan.reduced;
            let image = render_page(&page, number, &plan)?;
            remaining = remaining.saturating_sub(u64::from(image.width) * u64::from(image.height));
            content.images.push(image);
        }
        Ok(())
    })();
    if let Err(err) = rendered {
        content.images_truncated = true;
        if content.text.trim().is_empty() {
            return Err(PdfError::NoContent);
        }
        tracing::warn!("PDF image extraction skipped, {err}");
        content.images.clear();
    }
    Ok(content)
}

/// PDFium's index of a page number from 1.
fn page_index(number: usize) -> Result<i32, PdfError> {
    number
        .checked_sub(1)
        .and_then(|index| i32::try_from(index).ok())
        .ok_or_else(|| PdfError::Unreadable(format!("page {number} is out of range")))
}

fn render_page(
    page: &PdfPage<'_>,
    number: usize,
    plan: &RenderPlan,
) -> Result<PdfPageImage, String> {
    let config = PdfRenderConfig::new()
        .set_target_size(plan.width as i32, plan.height as i32)
        .render_form_data(true);
    let image = page
        .render_with_config(&config)
        .and_then(|bitmap| bitmap.as_image())
        .map_err(|err| err.to_string())?;
    let (width, height) = (image.width(), image.height());
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|err| err.to_string())?;
    Ok(PdfPageImage {
        page: number,
        png,
        width,
        height,
    })
}

/// A page's rendered size, and whether it is below screen resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RenderPlan {
    width: u32,
    height: u32,
    reduced: bool,
}

/// The page's size at screen resolution, or the largest size with the same shape within
/// `max_pixels` and the edge limit.
fn render_size(width: f32, height: f32, max_pixels: u64) -> Option<RenderPlan> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let scale = RENDER_DPI / POINTS_PER_INCH;
    let default_width = (width * scale).ceil() as u32;
    let default_height = (height * scale).ceil() as u32;
    if default_width <= MAX_RENDER_DIMENSION
        && default_height <= MAX_RENDER_DIMENSION
        && u64::from(default_width) * u64::from(default_height) <= max_pixels
    {
        return Some(RenderPlan {
            width: default_width,
            height: default_height,
            reduced: false,
        });
    }
    let landscape = width >= height;
    let (longer, shorter) = if landscape {
        (width, height)
    } else {
        (height, width)
    };
    let mut low = 1;
    let mut high = MAX_RENDER_DIMENSION.min((longer * scale).ceil() as u32);
    let mut size = 1;
    let mut other_size = 1;
    while low <= high {
        let candidate = (low + high) / 2;
        let other = ((shorter * candidate as f32 / longer).ceil() as u32).max(1);
        if u64::from(candidate) * u64::from(other) <= max_pixels {
            size = candidate;
            other_size = other;
            low = candidate + 1;
        } else {
            high = candidate - 1;
        }
    }
    let (width, height) = if landscape {
        (size, other_size)
    } else {
        (other_size, size)
    };
    Some(RenderPlan {
        width,
        height,
        reduced: true,
    })
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "form_tests.rs"]
mod form_tests;
