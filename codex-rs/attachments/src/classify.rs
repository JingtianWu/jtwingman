//! What an attached file is: its media type from its bytes, with the declared type and the file
//! name as hints, and the class of content that follows from it.

/// Bytes passed to the signature sniffer.
const SNIFF_MAX_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Text,
    Document,
    Image,
    Audio,
    Video,
    Archive,
    Binary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Charset {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Classification {
    pub mime: Option<String>,
    pub class: Class,
    pub charset: Charset,
}

const EXT_BY_MIME: &[(&str, &str)] = &[
    ("image/avif", ".avif"),
    ("image/heic", ".heic"),
    ("image/heic-sequence", ".heic"),
    ("image/heif", ".heif"),
    ("image/heif-sequence", ".heif"),
    ("image/bmp", ".bmp"),
    ("image/jpg", ".jpg"),
    ("image/jpeg", ".jpg"),
    ("image/png", ".png"),
    ("image/svg+xml", ".svg"),
    ("image/webp", ".webp"),
    ("image/gif", ".gif"),
    ("audio/aiff", ".aiff"),
    ("audio/x-aiff", ".aiff"),
    ("audio/ogg", ".ogg"),
    ("audio/mpeg", ".mp3"),
    ("audio/mp3", ".mp3"),
    ("audio/wav", ".wav"),
    ("audio/wave", ".wav"),
    ("audio/x-wav", ".wav"),
    ("audio/flac", ".flac"),
    ("audio/aac", ".aac"),
    ("audio/amr", ".amr"),
    ("audio/opus", ".opus"),
    ("audio/webm", ".webm"),
    ("audio/x-m4a", ".m4a"),
    ("audio/m4a", ".m4a"),
    ("audio/mp4", ".m4a"),
    ("audio/x-caf", ".caf"),
    ("video/x-msvideo", ".avi"),
    ("video/x-m4v", ".m4v"),
    ("video/mp4", ".mp4"),
    ("video/x-matroska", ".mkv"),
    ("video/webm", ".webm"),
    ("video/x-flv", ".flv"),
    ("video/x-ms-wmv", ".wmv"),
    ("video/quicktime", ".mov"),
    ("application/pdf", ".pdf"),
    ("application/json", ".json"),
    ("application/yaml", ".yaml"),
    ("application/zip", ".zip"),
    ("application/gzip", ".gz"),
    ("application/x-tar", ".tar"),
    ("application/x-7z-compressed", ".7z"),
    ("application/vnd.rar", ".rar"),
    ("application/msword", ".doc"),
    ("application/vnd.ms-excel", ".xls"),
    ("application/vnd.ms-powerpoint", ".ppt"),
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ".docx",
    ),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ".xlsx",
    ),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ".pptx",
    ),
    ("text/csv", ".csv"),
    ("text/plain", ".txt"),
    ("text/markdown", ".md"),
    ("text/html", ".html"),
    ("text/xml", ".xml"),
    ("text/css", ".css"),
    ("application/xml", ".xml"),
];

/// Extensions whose type differs from the first entry above, or that it lacks.
const EXTRA_MIME_BY_EXT: &[(&str, &str)] = &[
    (".jpg", "image/jpeg"),
    (".m2a", "audio/mpeg"),
    (".m4b", "audio/mp4"),
    (".mp3", "audio/mpeg"),
    (".oga", "audio/ogg"),
    (".wav", "audio/wav"),
    (".webm", "video/webm"),
    (".aif", "audio/aiff"),
    (".aifc", "audio/aiff"),
    (".jpeg", "image/jpeg"),
    (".cfg", "text/plain"),
    (".conf", "text/plain"),
    (".env", "text/plain"),
    (".ini", "text/plain"),
    (".js", "text/javascript"),
    (".log", "text/plain"),
    (".htm", "text/html"),
    (".tsv", "text/tab-separated-values"),
    (".xml", "text/xml"),
    (".yml", "application/yaml"),
];

/// Containers a sniffer reports as video without reading their tracks.
const AMBIGUOUS_VIDEO_MIME_BY_AUDIO_MIME: &[(&str, &str)] = &[
    ("audio/mp4", "video/mp4"),
    ("audio/x-m4a", "video/mp4"),
    ("audio/m4a", "video/mp4"),
    ("audio/webm", "video/webm"),
];

const ZIP_CONTAINER_MIMES: &[&str] = &[
    "application/java-archive",
    "application/vnd.android.package-archive",
    "application/vnd.apple.keynote",
    "application/vnd.apple.numbers",
    "application/vnd.apple.pages",
    "application/vnd.google-earth.kmz",
    "application/vnd.ms-excel.sheet.macroenabled.12",
    "application/vnd.ms-excel.template.macroenabled.12",
    "application/vnd.ms-powerpoint.presentation.macroenabled.12",
    "application/vnd.ms-powerpoint.slideshow.macroenabled.12",
    "application/vnd.ms-powerpoint.template.macroenabled.12",
    "application/vnd.ms-visio.drawing",
    "application/vnd.ms-visio.drawing.macroenabled.12",
    "application/vnd.ms-visio.stencil",
    "application/vnd.ms-visio.stencil.macroenabled.12",
    "application/vnd.ms-visio.template",
    "application/vnd.ms-visio.template.macroenabled.12",
    "application/vnd.ms-word.document.macroenabled.12",
    "application/vnd.ms-word.template.macroenabled.12",
    "application/vnd.oasis.opendocument.graphics",
    "application/vnd.oasis.opendocument.graphics-template",
    "application/vnd.oasis.opendocument.presentation",
    "application/vnd.oasis.opendocument.presentation-template",
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.oasis.opendocument.spreadsheet-template",
    "application/vnd.oasis.opendocument.text",
    "application/vnd.oasis.opendocument.text-template",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
    "application/vnd.openxmlformats-officedocument.presentationml.template",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
    "application/x-xpinstall",
    "model/3mf",
];

const MIME_SYNONYMS: &[(&str, &str)] = &[
    ("image/apng", "image/png"),
    ("text/yaml", "application/yaml"),
    ("application/x-yaml", "application/yaml"),
    ("application/xml", "text/xml"),
    ("video/vnd.avi", "video/x-msvideo"),
    ("video/matroska", "video/x-matroska"),
];

/// Drops parameters, lowercases and folds registered synonyms.
pub(crate) fn normalize_mime(mime: &str) -> Option<String> {
    let cleaned = mime.split(';').next()?.trim().to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    Some(
        MIME_SYNONYMS
            .iter()
            .find(|(synonym, _)| *synonym == cleaned)
            .map_or(cleaned, |(_, canonical)| (*canonical).to_string()),
    )
}

pub(crate) fn extension_for_mime(mime: &str) -> Option<&'static str> {
    EXT_BY_MIME
        .iter()
        .find(|(candidate, _)| *candidate == mime)
        .map(|(_, ext)| *ext)
}

fn file_extension(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next()?;
    let dot = base.rfind('.')?;
    (dot > 0).then(|| base[dot..].to_ascii_lowercase())
}

pub(crate) fn mime_from_file_name(name: &str) -> Option<String> {
    let ext = file_extension(name)?;
    EXTRA_MIME_BY_EXT
        .iter()
        .find(|(candidate, _)| *candidate == ext)
        .map(|(_, mime)| *mime)
        .or_else(|| {
            EXT_BY_MIME
                .iter()
                .find(|(_, candidate)| *candidate == ext)
                .map(|(mime, _)| *mime)
        })
        .map(str::to_string)
}

fn is_zip_container_mime(mime: &str) -> bool {
    mime.ends_with("+zip") || ZIP_CONTAINER_MIMES.contains(&mime)
}

/// The type the bytes alone show.
pub(crate) fn sniff_mime(bytes: &[u8]) -> Option<String> {
    let sample = &bytes[..bytes.len().min(SNIFF_MAX_BYTES)];
    infer::get(sample)
        .and_then(|kind| normalize_mime(kind.mime_type()))
        .or_else(|| {
            sample
                .starts_with(b"caff")
                .then(|| "audio/x-caf".to_string())
        })
}

/// The bytes' type wins; the declared type and then the file name refine generic containers
/// and fill in when the bytes say nothing.
pub(crate) fn detect_mime(bytes: &[u8], declared: &[&str], name: &str) -> Option<String> {
    let ext_mime = mime_from_file_name(name);
    let hints = declared
        .iter()
        .filter_map(|mime| normalize_mime(mime))
        .collect::<Vec<_>>();
    let sniffed = sniff_mime(bytes);
    let generic_container = matches!(
        sniffed.as_deref(),
        Some("application/octet-stream" | "application/zip")
    );
    let specific_ext_mime = ext_mime
        .as_ref()
        .filter(|ext| Some(ext.as_str()) != sniffed.as_deref() && !ext.starts_with("image/"));
    let inferred = if generic_container {
        let container = if sniffed.as_deref() == Some("application/zip") {
            ext_mime
                .iter()
                .chain(hints.iter())
                .find(|mime| is_zip_container_mime(mime))
                .cloned()
        } else {
            specific_ext_mime.cloned().or_else(|| {
                hints
                    .iter()
                    .find(|mime| *mime != "application/octet-stream")
                    .cloned()
            })
        };
        container.or(sniffed)
    } else {
        sniffed.or_else(|| ext_mime.clone())
    };
    if let Some(inferred) = &inferred
        && let Some(audio) = hints.iter().chain(ext_mime.iter()).find(|mime| {
            AMBIGUOUS_VIDEO_MIME_BY_AUDIO_MIME
                .iter()
                .any(|(audio, video)| audio == mime && video == inferred)
        })
    {
        return Some(audio.clone());
    }
    inferred.or_else(|| hints.into_iter().next())
}

fn is_document_mime(mime: &str) -> bool {
    let Some(subtype) = mime.strip_prefix("application/") else {
        return false;
    };
    matches!(subtype, "pdf" | "msword" | "x-cfb")
        || subtype.strip_prefix("vnd.").is_some_and(|vendor| {
            matches!(vendor, "apple.keynote" | "apple.numbers" | "apple.pages")
                || vendor.starts_with("ms-")
                || vendor.starts_with("oasis.opendocument.")
                || vendor.starts_with("openxmlformats-officedocument.")
        })
}

fn is_archive_mime(mime: &str) -> bool {
    matches!(
        mime,
        "application/gzip"
            | "application/vnd.rar"
            | "application/x-7z-compressed"
            | "application/x-gzip"
            | "application/x-rar-compressed"
            | "application/x-tar"
            | "application/x-zip-compressed"
            | "application/zip"
    )
}

pub(crate) fn class_from_mime(mime: Option<&str>) -> Class {
    let Some(mime) = mime.and_then(normalize_mime) else {
        return Class::Binary;
    };
    if mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json"
                | "application/javascript"
                | "application/xml"
                | "application/yaml"
                | "application/x-yaml"
        )
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
    {
        Class::Text
    } else if mime.starts_with("image/") {
        Class::Image
    } else if mime.starts_with("audio/") {
        Class::Audio
    } else if mime.starts_with("video/") {
        Class::Video
    } else if is_document_mime(&mime) {
        Class::Document
    } else if is_archive_mime(&mime) || is_zip_container_mime(&mime) {
        Class::Archive
    } else {
        Class::Binary
    }
}

pub(crate) fn utf16_charset(bytes: &[u8]) -> Option<Charset> {
    if bytes.len() < 2 {
        return None;
    }
    match u16::from_le_bytes([bytes[0], bytes[1]]) {
        0xfeff => return Some(Charset::Utf16Le),
        0xfffe => return Some(Charset::Utf16Be),
        _ => {}
    }
    let sample = &bytes[..bytes.len().min(2048)];
    let (mut zero_even, mut zero_odd) = (0, 0);
    for (index, byte) in sample.iter().enumerate() {
        if *byte == 0 {
            if index % 2 == 0 {
                zero_even += 1;
            } else {
                zero_odd += 1;
            }
        }
    }
    if (zero_even + zero_odd) as f64 / sample.len() as f64 <= 0.2 {
        return None;
    }
    Some(if zero_odd >= zero_even {
        Charset::Utf16Le
    } else {
        Charset::Utf16Be
    })
}

/// Shares of printable characters and of letters, digits and whitespace.
fn text_ratios(text: &str, include_wordish: bool) -> (f64, f64) {
    let (mut printable, mut wordish, mut total) = (0usize, 0usize, 0usize);
    for c in text.chars() {
        let code = c as u32;
        let whitespace = matches!(code, 9 | 10 | 13 | 32);
        let control = !whitespace && (code < 32 || (0x7f..=0x9f).contains(&code));
        total += 1;
        printable += usize::from(!control);
        wordish += usize::from(whitespace || (!control && include_wordish && c.is_alphanumeric()));
    }
    if total == 0 {
        return (0.0, 0.0);
    }
    (
        printable as f64 / total as f64,
        wordish as f64 / total as f64,
    )
}

fn sniff_text_charset(bytes: &[u8]) -> Option<Charset> {
    let sample = &bytes[..bytes.len().min(4096)];
    // Finish the last sampled UTF-8 sequence without starting a new one outside the window.
    let tail_start = sample.len().saturating_sub(4);
    let end = sample[tail_start..]
        .iter()
        .rposition(|byte| byte & 0xc0 != 0x80)
        .map_or(sample.len(), |lead_offset| {
            let lead = sample[tail_start + lead_offset];
            let width = match lead {
                0xf0.. => 4,
                0xe0.. => 3,
                0xc2.. => 2,
                _ => 1,
            };
            sample.len().max(tail_start + lead_offset + width)
        })
        .min(bytes.len());
    match std::str::from_utf8(&bytes[..end]) {
        Ok(text) => (text_ratios(text, false).0 > 0.85).then_some(Charset::Utf8),
        Err(_) => {
            let (text, _, _) = encoding_rs::WINDOWS_1252.decode(sample);
            let (printable, wordish) = text_ratios(&text, true);
            (printable > 0.95 && wordish > 0.3).then_some(Charset::Windows1252)
        }
    }
}

pub(crate) fn decode(bytes: &[u8], charset: Charset) -> String {
    let encoding = match charset {
        Charset::Utf8 => encoding_rs::UTF_8,
        Charset::Utf16Le => encoding_rs::UTF_16LE,
        Charset::Utf16Be => encoding_rs::UTF_16BE,
        Charset::Windows1252 => encoding_rs::WINDOWS_1252,
    };
    encoding.decode(bytes).0.into_owned()
}

pub(crate) fn classify(bytes: &[u8], declared: &[&str], name: &str) -> Classification {
    let mime = detect_mime(bytes, declared, name);
    let class = class_from_mime(mime.as_deref());
    let has_utf16_bom =
        bytes.len() >= 2 && matches!(u16::from_le_bytes([bytes[0], bytes[1]]), 0xfeff | 0xfffe);
    if mime.as_deref() == Some("application/octet-stream")
        || mime
            .as_deref()
            .is_some_and(|mime| mime.starts_with("application/vnd."))
        || (class != Class::Binary && !has_utf16_bom)
    {
        let charset = if class == Class::Text {
            utf16_charset(bytes).unwrap_or(Charset::Utf8)
        } else {
            Charset::Utf8
        };
        return Classification {
            mime,
            class,
            charset,
        };
    }
    if bytes.len() >= 4
        && matches!(
            u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            0x504b_0304 | 0x504b_0102 | 0x504b_0506
        )
    {
        return Classification {
            mime,
            class: Class::Archive,
            charset: Charset::Utf8,
        };
    }
    let Some(charset) = utf16_charset(bytes).or_else(|| sniff_text_charset(bytes)) else {
        return Classification {
            mime,
            class: Class::Binary,
            charset: Charset::Utf8,
        };
    };
    let ext_mime =
        mime_from_file_name(name).filter(|mime| class_from_mime(Some(mime)) == Class::Text);
    let text_mime = ext_mime.unwrap_or_else(|| {
        let head = decode(&bytes[..bytes.len().min(8192)], charset);
        let first_line = head.split('\n').next().unwrap_or_default();
        if first_line.contains(',') {
            "text/csv".to_string()
        } else if first_line.contains('\t') {
            "text/tab-separated-values".to_string()
        } else {
            "text/plain".to_string()
        }
    });
    Classification {
        mime: Some(text_mime),
        class: Class::Text,
        charset,
    }
}

#[cfg(test)]
#[path = "classify_tests.rs"]
mod tests;
