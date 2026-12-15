use super::*;
use pretty_assertions::assert_eq;

const LIMITS: PdfLimits = PdfLimits {
    max_pages: 20,
    min_text_chars: 200,
    max_pixels: 4_000_000,
};

#[test]
fn a_page_renders_at_screen_resolution_when_it_fits() {
    // US Letter is 612 x 792 points; at 96 dpi that is 816 x 1056 pixels.
    assert_eq!(
        render_size(612.0, 792.0, 4_000_000),
        Some(RenderPlan {
            width: 816,
            height: 1056,
            reduced: false,
        })
    );
}

#[test]
fn a_page_over_its_share_keeps_its_shape_within_the_share() {
    let RenderPlan {
        width,
        height,
        reduced,
    } = render_size(612.0, 792.0, 300_000).expect("size");
    assert!(reduced);
    assert!(u64::from(width) * u64::from(height) <= 300_000);
    assert!(u64::from(width + 1) * u64::from(height + 1) > 300_000);
    assert_eq!(height, (792.0 * width as f32 / 612.0).floor() as u32);
}

#[test]
fn a_page_without_area_is_not_rendered() {
    assert_eq!(render_size(0.0, 792.0, 4_000_000), None);
}

#[test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
fn a_document_with_text_gives_its_text_only() {
    let bytes = include_bytes!("../tests/fixtures/invoice.pdf");
    let content = extract(
        bytes,
        PdfLimits {
            min_text_chars: 10,
            ..LIMITS
        },
        None,
    )
    .expect("PDF content");
    assert_eq!(
        content,
        PdfContent {
            text: "Invoice number: 88213\r\nTotal due: $412.50".to_string(),
            images: Vec::new(),
            page_count: 1,
            pages: vec![1],
            pages_omitted: false,
            text_truncated: false,
            images_truncated: false,
        }
    );
}

#[test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
fn a_document_with_little_text_also_gives_its_pages_as_images() {
    let bytes = include_bytes!("../tests/fixtures/invoice.pdf");
    let content = extract(bytes, LIMITS, None).expect("PDF content");
    assert_eq!((content.text.is_empty(), content.images.len()), (false, 1));
}

#[test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
fn a_scanned_document_gives_page_images_within_the_budget() {
    let bytes = include_bytes!("../tests/fixtures/scanned.pdf");
    let content = extract(
        bytes,
        PdfLimits {
            max_pixels: 20_000,
            ..LIMITS
        },
        None,
    )
    .expect("PDF content");
    let image = &content.images[0];
    let decoded = image::load_from_memory(&image.png).expect("PNG");
    assert_eq!(
        (
            content.text.as_str(),
            content.images.len(),
            (decoded.width(), decoded.height()) == (image.width, image.height),
            u64::from(image.width) * u64::from(image.height) <= 20_000,
            content.images_truncated,
        ),
        ("", 1, true, true, true)
    );
}

#[test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
fn pages_with_little_text_give_images_in_a_document_with_text() {
    let bytes = include_bytes!("../tests/fixtures/mixed.pdf");
    let content = extract(bytes, LIMITS, None).expect("PDF content");
    assert_eq!(
        (
            content.text.chars().count() >= LIMITS.min_text_chars,
            content.images.len(),
            content.images_truncated,
        ),
        (true, 2, false)
    );
}

#[test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
fn text_past_the_extraction_cap_is_cut_and_reported() {
    let bytes = include_bytes!("../tests/fixtures/long.pdf");
    let content = extract(bytes, LIMITS, None).expect("PDF content");
    assert_eq!(
        (
            content.text.chars().count(),
            content.text_truncated,
            content.pages.len(),
            content.page_count,
        ),
        (MAX_EXTRACTED_TEXT_CHARS, true, 13, 13)
    );
}

#[test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
fn rejects_bytes_that_are_not_a_pdf() {
    assert!(matches!(
        extract(b"not a pdf", LIMITS, None),
        Err(PdfError::Unreadable(_))
    ));
}

#[test]
fn a_packaged_backend_loads_the_library_from_its_resources_first() -> std::io::Result<()> {
    let package = tempfile::tempdir()?;
    let package_dir = package.path().canonicalize()?;
    std::fs::create_dir_all(package_dir.join("bin"))?;
    std::fs::create_dir_all(package_dir.join("codex-resources"))?;
    std::fs::write(
        package_dir.join("codex-package.json"),
        r#"{"layoutVersion":1,"version":"0.0.0"}"#,
    )?;
    let exe = package_dir.join("bin").join("codex-app-server");
    std::fs::write(&exe, "")?;
    let name = Pdfium::pdfium_platform_library_name();
    let bundled = package_dir.join("codex-resources").join(&name);
    std::fs::write(&bundled, "")?;

    let install = InstallContext::from_exe(Some(&exe));
    let bin = package_dir.join("bin");
    assert_eq!(
        library_candidates(&install, Some(&exe)),
        vec![bundled, bin.join(&name), bin.join("..").join(&name)]
    );
    Ok(())
}

fn range(pages: Vec<usize>, truncated: bool) -> Result<PageRange, String> {
    Ok(PageRange { pages, truncated })
}

#[test]
fn a_page_range_counts_pages_against_the_limit_not_page_numbers() {
    assert_eq!(parse_page_range("21", 20), range(vec![21], false));
    assert_eq!(
        parse_page_range("18-50", 20),
        range((18..38).collect(), true)
    );
}

#[test]
fn a_page_range_takes_pages_and_ranges_separated_by_commas() {
    assert_eq!(
        parse_page_range("1,3,5-7", 20),
        range(vec![1, 3, 5, 6, 7], false)
    );
    assert_eq!(parse_page_range("1 - 3", 20), range(vec![1, 2, 3], false));
    assert_eq!(parse_page_range("1,,3", 20), range(vec![1, 3], false));
}

#[test]
fn a_page_range_is_clamped_to_the_limit() {
    assert_eq!(
        parse_page_range("1-100", 5),
        range(vec![1, 2, 3, 4, 5], true)
    );
    let large = parse_page_range("1-1000001", 1_000_000).expect("range");
    assert_eq!(
        (
            large.pages.len(),
            large.pages.first(),
            large.pages.last(),
            large.truncated
        ),
        (1_000_000, Some(&1), Some(&1_000_000), true)
    );
}

#[test]
fn a_page_range_is_sorted_without_repeats() {
    assert_eq!(
        parse_page_range("5,3,1,3,5", 20),
        range(vec![1, 3, 5], false)
    );
    for overlapping in ["1-5,1-5", "3-5,1-4,2-3"] {
        assert_eq!(
            parse_page_range(overlapping, 5),
            range(vec![1, 2, 3, 4, 5], false),
            "{overlapping}"
        );
    }
    assert_eq!(parse_page_range("100,101,1-3", 2), range(vec![1, 2], true));
    assert_eq!(
        parse_page_range("40001-80000,1-40000", 40_000),
        range((1..=40_000).collect(), true)
    );
}

#[test]
fn a_page_range_rejects_what_is_not_a_page() {
    let unsafe_page = (1u64 << 53).to_string();
    let cases = [
        ("abc", "Invalid page number: \"abc\"".to_string()),
        ("1-100,abc", "Invalid page number: \"abc\"".to_string()),
        ("1.5", "Invalid page number: \"1.5\"".to_string()),
        ("1,2.5", "Invalid page number: \"2.5\"".to_string()),
        ("0", "Invalid page number: \"0\"".to_string()),
        ("5-3", "Invalid page range: \"5-3\"".to_string()),
        ("-3", "Invalid page number: \"-3\"".to_string()),
        (
            unsafe_page.as_str(),
            format!("Invalid page number: \"{unsafe_page}\""),
        ),
        (
            ",",
            "No PDF pages matched requested range \",\"".to_string(),
        ),
    ];
    for (input, message) in cases {
        assert_eq!(parse_page_range(input, 20), Err(message), "{input}");
    }
    assert_eq!(
        parse_page_range(&format!("1-{unsafe_page}"), 20),
        Err(format!("Invalid page range: \"{unsafe_page}\""))
    );
}

#[test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
fn extracts_only_the_selected_pages() {
    // Page 1 has text; pages 2 and 3 are drawings without text.
    let bytes = include_bytes!("../tests/fixtures/mixed.pdf");
    let summary = |content: PdfContent| {
        (
            content.text.starts_with("The quarterly report"),
            content.pages,
            content.page_count,
            content.pages_omitted,
            content
                .images
                .iter()
                .map(|image| image.page)
                .collect::<Vec<_>>(),
        )
    };
    let automatic = extract(bytes, LIMITS, None).expect("automatic");
    let third = extract(bytes, LIMITS, Some(&[3, 7])).expect("page 3");
    let first = extract(bytes, LIMITS, Some(&[1])).expect("page 1");
    let capped = extract(
        bytes,
        PdfLimits {
            max_pages: 2,
            ..LIMITS
        },
        Some(&[1, 2, 3]),
    )
    .expect("capped");
    assert_eq!(
        (
            summary(automatic),
            summary(third),
            summary(first),
            summary(capped),
        ),
        (
            (true, vec![1, 2, 3], 3, false, vec![2, 3]),
            (false, vec![3], 3, true, vec![3]),
            (true, vec![1], 3, false, Vec::new()),
            (true, vec![1, 2], 3, true, vec![2]),
        )
    );
    assert!(matches!(
        extract(bytes, LIMITS, Some(&[4, 9])),
        Err(PdfError::NoRequestedPages { page_count: 3 })
    ));
}
