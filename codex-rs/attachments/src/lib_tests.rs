use super::*;
use pretty_assertions::assert_eq;
use std::sync::Mutex;

#[cfg(unix)]
#[tokio::test]
async fn document_timeout_includes_format_detection() {
    use std::io::Write;

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("arriving-file");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .expect("mkfifo")
            .success()
    );
    let writer_path = path.clone();
    let writer = std::thread::spawn(move || {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(writer_path)
            .expect("open writer");
        // The reader cannot identify the format until the bytes arrive.
        std::thread::sleep(EXTRACTION_TIMEOUT + std::time::Duration::from_millis(100));
        file.write_all(b"late text").expect("write");
    });

    let result = read_document(&path, None).await;
    // Release the blocking read even after its caller times out.
    writer.join().expect("writer");
    assert!(matches!(result, Err(DocumentError::TimedOut)), "{result:?}");
}

struct FakeTranscriber {
    result: Result<String, String>,
    calls: Mutex<Vec<AudioFile>>,
}

impl FakeTranscriber {
    fn new(result: Result<&str, &str>) -> Self {
        Self {
            result: result.map(str::to_string).map_err(str::to_string),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn call_names(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|audio| format!("{} {}", audio.file_name, audio.mime_type))
            .collect()
    }
}

impl Transcriber for FakeTranscriber {
    async fn transcribe(&self, audio: AudioFile) -> Result<String, TranscriptionError> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(audio);
        self.result.clone().map_err(TranscriptionError)
    }
}

fn attachment(name: &str, mime_type: &str, bytes: &[u8]) -> Attachment {
    Attachment {
        name: name.to_string(),
        mime_type: mime_type.to_string(),
        data: BASE64_STANDARD.encode(bytes),
    }
}

/// A WAV header followed by silence, large enough to be sent for transcription.
fn wav(bytes: usize) -> Vec<u8> {
    let mut wav = b"RIFF\x00\x00\x00\x00WAVEfmt ".to_vec();
    wav.resize(bytes, 0);
    wav
}

fn text_of(input: &UserInput) -> &str {
    match input {
        UserInput::Text { text, .. } => text,
        other => panic!("expected text, got {other:?}"),
    }
}

/// The block's body without its opening line.
fn body_of(input: &UserInput) -> &str {
    let text = text_of(input);
    text.split_once('\n')
        .and_then(|(_, rest)| rest.strip_suffix("\n</file>"))
        .expect("file block")
}

/// The opening line of a block, with the stored path made relative to `dir`.
fn head_of(input: &UserInput, dir: &Path) -> String {
    let head = text_of(input).lines().next().unwrap_or_default();
    let dir = format!("{}/", dir.display());
    let mut relative = String::new();
    let mut rest = head;
    while let Some(start) = rest.find(&dir) {
        relative.push_str(&rest[..start]);
        rest = &rest[start + dir.len()..];
        // Each attachment's folder is a fresh id.
        let id_end = rest.find('/').unwrap_or_default();
        relative.push_str("<id>");
        rest = &rest[id_end..];
    }
    relative.push_str(rest);
    relative
}

fn wrapped_content(body: &str) -> &str {
    untrusted::split(body)
        .map(|(_, text, _)| text)
        .unwrap_or(body)
}

async fn prepared(
    attachments: Vec<Attachment>,
    transcriber: &FakeTranscriber,
) -> (tempfile::TempDir, Vec<UserInput>) {
    let dir = tempfile::tempdir().expect("temp dir");
    let inputs = store(dir.path(), attachments)
        .await
        .expect("attachments stored")
        .understand(transcriber)
        .await;
    (dir, inputs)
}

#[tokio::test]
async fn malformed_payloads_are_rejected_and_nothing_is_kept() {
    let mut oversized = attachment("big.bin", "", b"");
    oversized.data = "A".repeat(MAX_FILE_BYTES / 3 * 4 + 8);
    let mut large_image = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    large_image.resize(MAX_IMAGE_BYTES + 1, 0);
    let cases = [
        (
            attachment("empty.txt", "text/plain", b""),
            "attachment empty.txt: empty payload".to_string(),
        ),
        (
            Attachment {
                data: "not base64!".to_string(),
                ..attachment("bad.txt", "text/plain", b"")
            },
            "attachment bad.txt: invalid base64 content".to_string(),
        ),
        (
            oversized,
            format!(
                "attachment big.bin: exceeds size limit ({} > {MAX_FILE_BYTES} bytes)",
                MAX_FILE_BYTES / 3 * 4 / 4 * 3 + 6
            ),
        ),
        (
            attachment("photo.png", "image/png", &large_image),
            format!(
                "attachment photo.png: image exceeds size limit ({} > {MAX_IMAGE_BYTES} bytes)",
                MAX_IMAGE_BYTES + 1
            ),
        ),
    ];
    let dir = tempfile::tempdir().expect("temp dir");
    let mut errors = Vec::new();
    for (bad, _) in &cases {
        let attachments = vec![attachment("fine.txt", "text/plain", b"fine"), bad.clone()];
        errors.push(
            store(dir.path(), attachments)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string())
                .err(),
        );
    }
    let kept = std::fs::read_dir(dir.path()).expect("dir").count();
    assert_eq!(
        (errors, kept),
        (
            cases
                .iter()
                .map(|(_, error)| Some(error.clone()))
                .collect::<Vec<_>>(),
            0
        )
    );
}

#[tokio::test]
async fn a_text_file_becomes_a_block_with_its_wrapped_text_and_a_chip() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let (dir, inputs) = prepared(
        // The declared type is wrong; the bytes decide.
        vec![attachment("notes.md", "image/png", b"# Plan\nShip it.\n")],
        &transcriber,
    )
    .await;
    let [input] = inputs.as_slice() else {
        panic!("one input expected: {inputs:?}");
    };
    let UserInput::Text {
        text,
        text_elements,
    } = input
    else {
        panic!("text expected");
    };
    assert_eq!(
        (
            head_of(input, dir.path()),
            wrapped_content(body_of(input)),
            text_elements.clone(),
        ),
        (
            "<file name=\"notes.md\" mime=\"text/markdown\" path=\"<id>/notes.md\">".to_string(),
            "# Plan\nShip it.",
            vec![TextElement::new(
                ByteRange {
                    start: 0,
                    end: text.len()
                },
                Some("[File: notes.md]".to_string())
            )],
        )
    );
}

#[tokio::test]
async fn a_long_text_keeps_its_start_and_says_where_the_whole_file_is() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let long = "a".repeat(MAX_TEXT_CHARS + 10);
    let (dir, inputs) = prepared(
        vec![attachment("long.txt", "text/plain", long.as_bytes())],
        &transcriber,
    )
    .await;
    let body = body_of(&inputs[0]);
    let stored = dir.path().join(
        head_of(&inputs[0], dir.path())
            .split("path=\"<id>/")
            .nth(1)
            .unwrap_or_default()
            .trim_end_matches("\">"),
    );
    let note = body.lines().last().unwrap_or_default();
    assert_eq!(
        (
            wrapped_content(body).len(),
            note.starts_with(&format!(
                "[Shown: the first {MAX_TEXT_CHARS} of {} characters. Full text: ",
                MAX_TEXT_CHARS + 10
            )),
            stored.file_name().is_some(),
        ),
        (MAX_TEXT_CHARS, true, true)
    );
}

#[tokio::test]
async fn audio_becomes_its_transcript_and_the_transcript_is_kept_beside_it() {
    let transcriber = FakeTranscriber::new(Ok("  Buy milk on the way home.  "));
    let (dir, inputs) = prepared(
        vec![attachment("memo.wav", "audio/wav", &wav(4096))],
        &transcriber,
    )
    .await;
    let head = head_of(&inputs[0], dir.path());
    let saved = std::fs::read_dir(dir.path())
        .expect("dir")
        .flatten()
        .flat_map(|folder| std::fs::read_dir(folder.path()).expect("folder").flatten())
        .map(|file| file.file_name().to_string_lossy().into_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        (
            head,
            body_of(&inputs[0]),
            transcriber.call_names(),
            saved.into_iter().collect::<Vec<_>>(),
        ),
        (
            "<file name=\"memo.wav\" mime=\"audio/x-wav\" path=\"<id>/memo.wav\" full-text=\"<id>/memo.wav.txt\">".to_string(),
            "[Audio]\nTranscript:\nBuy milk on the way home.",
            vec!["memo.wav audio/x-wav".to_string()],
            vec!["memo.wav".to_string(), "memo.wav.txt".to_string()],
        )
    );
}

#[tokio::test]
async fn several_transcripts_are_numbered_and_tiny_audio_is_not_sent() {
    let transcriber = FakeTranscriber::new(Ok("Hello."));
    let (_dir, inputs) = prepared(
        vec![
            attachment("a.wav", "audio/wav", &wav(4096)),
            attachment("tiny.wav", "audio/wav", &wav(100)),
        ],
        &transcriber,
    )
    .await;
    assert_eq!(
        (
            body_of(&inputs[0]),
            body_of(&inputs[1]),
            transcriber.call_names().len(),
        ),
        (
            "[Audio 1/2]\nTranscript:\nHello.",
            "[Audio 2/2]\nTranscript:\n[Voice note could not be transcribed because the audio attachment was too small]",
            1,
        )
    );
}

#[tokio::test]
async fn more_files_than_a_message_carries_are_refused_and_nothing_is_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    let attachments = (0..=MAX_FILES)
        .map(|index| attachment(&format!("note-{index}.txt"), "text/plain", b"note"))
        .collect::<Vec<_>>();
    let error = store(dir.path(), attachments)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
        .err();
    let kept = std::fs::read_dir(dir.path()).expect("dir").count();
    assert_eq!(
        (error, kept),
        (
            Some(format!(
                "too many attachments ({} > {MAX_FILES})",
                MAX_FILES + 1
            )),
            0
        )
    );
}

#[tokio::test]
async fn audio_too_large_to_transcribe_is_kept_and_not_sent() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let (dir, inputs) = prepared(
        vec![attachment(
            "lecture.wav",
            "audio/wav",
            &wav(media::MAX_TRANSCRIPTION_BYTES + 1),
        )],
        &transcriber,
    )
    .await;
    assert_eq!(
        (
            head_of(&inputs[0], dir.path()),
            body_of(&inputs[0]),
            transcriber.call_names().len(),
        ),
        (
            "<file name=\"lecture.wav\" mime=\"audio/x-wav\" path=\"<id>/lecture.wav\">"
                .to_string(),
            "[Audio attachment could not be analyzed]",
            0,
        )
    );
}

#[tokio::test]
async fn a_failed_transcription_leaves_a_marker() {
    let transcriber = FakeTranscriber::new(Err("service unavailable"));
    let (_dir, inputs) = prepared(
        vec![attachment("memo.wav", "audio/wav", &wav(4096))],
        &transcriber,
    )
    .await;
    assert_eq!(
        body_of(&inputs[0]),
        "[Audio attachment could not be analyzed]"
    );
}

#[tokio::test]
async fn video_and_unknown_files_get_markers() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let mut mp4 = vec![0x00, 0x00, 0x00, 0x18];
    mp4.extend(b"ftypisom\x00\x00\x02\x00isomiso2");
    mp4.resize(64, 0);
    let (dir, inputs) = prepared(
        vec![
            attachment("clip.mp4", "video/mp4", &mp4),
            attachment(
                "archive.zip",
                "application/zip",
                b"PK\x05\x06\x00\x00\x00\x00",
            ),
        ],
        &transcriber,
    )
    .await;
    let zip_body = body_of(&inputs[1]);
    let zip_marker = zip_body.split("\n<<<").next().unwrap_or_default();
    let zip_path = wrapped_content(
        zip_body
            .split_once(']')
            .map(|(_, rest)| rest)
            .unwrap_or_default(),
    );
    assert_eq!(
        (
            body_of(&inputs[0]),
            zip_marker,
            zip_path.starts_with(&dir.path().display().to_string()),
            zip_path.ends_with("/archive.zip"),
        ),
        (
            "[Video attachment not analyzed: no video-understanding model is configured]",
            "[Unsupported document format: application/zip. The approved local file path follows as external attachment metadata. Its text is not extracted automatically. Read the file yourself with your tools before answering; do not ask the user to paste the contents.]",
            true,
            true,
        )
    );
}

#[tokio::test]
async fn images_are_recorded_from_their_stored_copy_and_heic_is_converted() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let scratch = tempfile::tempdir().expect("scratch");
    let png = scratch.path().join("photo.png");
    std::fs::write(&png, image_bytes()).expect("png");
    let heic = scratch.path().join("photo.heic");
    let converted = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "heic"])
        .arg(&png)
        .arg("--out")
        .arg(&heic)
        .output()
        .expect("sips");
    assert!(
        converted.status.success(),
        "sips could not make a HEIC file"
    );
    let (dir, inputs) = prepared(
        vec![
            attachment("photo.png", "image/png", &image_bytes()),
            attachment("IMG_0001.HEIC", "", &std::fs::read(&heic).expect("heic")),
        ],
        &transcriber,
    )
    .await;
    let paths = inputs
        .iter()
        .map(|input| match input {
            UserInput::LocalImage { path, detail: None } => path
                .strip_prefix(dir.path())
                .ok()
                .and_then(|path| path.iter().nth(1))
                .map(|name| name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        vec![
            Some("photo.png".to_string()),
            Some("IMG_0001.HEIC.jpg".to_string())
        ]
    );
}

/// A 2x2 grey PNG.
fn image_bytes() -> Vec<u8> {
    BASE64_STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAAAAABX3VL4AAAADklEQVR4nGNgYGBgYAAAAAUAAXpeqz8AAAAASUVORK5CYII=")
        .expect("png")
}

#[tokio::test]
async fn word_documents_are_read_with_textutil() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let scratch = tempfile::tempdir().expect("scratch");
    let source = scratch.path().join("letter.txt");
    std::fs::write(&source, "Dear team,\nThe launch moves to Friday.\n").expect("text");
    let docx = scratch.path().join("letter.docx");
    let made = std::process::Command::new("/usr/bin/textutil")
        .args(["-convert", "docx", "-output"])
        .arg(&docx)
        .arg(&source)
        .output()
        .expect("textutil");
    assert!(
        made.status.success(),
        "textutil could not make a .docx file"
    );
    let (dir, inputs) = prepared(
        vec![
            attachment(
                "letter.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &std::fs::read(&docx).expect("docx"),
            ),
            // Text bytes under a Word name are not what they claim; the bytes decide.
            attachment("fake.docx", "", b"just words"),
        ],
        &transcriber,
    )
    .await;
    assert_eq!(
        (
            head_of(&inputs[0], dir.path()),
            wrapped_content(body_of(&inputs[0])),
            body_of(&inputs[1]).split("\n<<<").next().unwrap_or_default(),
        ),
        (
            "<file name=\"letter.docx\" mime=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document\" path=\"<id>/letter.docx\" full-text=\"<id>/letter.docx.txt\">".to_string(),
            "Dear team,\nThe launch moves to Friday.",
            "[Unsupported document format: application/vnd.openxmlformats-officedocument.wordprocessingml.document. The approved local file path follows as external attachment metadata. Its text is not extracted automatically. Read the file yourself with your tools before answering (this Office file is a zip archive containing XML); do not ask the user to paste the contents.]",
        )
    );
}

#[tokio::test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
async fn a_scanned_pdf_becomes_page_images_after_its_block() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let (dir, inputs) = prepared(
        vec![attachment(
            "scan.pdf",
            "application/pdf",
            include_bytes!("../../utils/pdf/tests/fixtures/scanned.pdf"),
        )],
        &transcriber,
    )
    .await;
    let page = match &inputs[1] {
        UserInput::LocalImage { path, .. } => path
            .strip_prefix(dir.path())
            .ok()
            .and_then(|path| path.iter().nth(1))
            .map(|name| name.to_string_lossy().into_owned()),
        _ => None,
    };
    assert_eq!(
        (body_of(&inputs[0]), page, inputs.len()),
        (
            "[PDF content rendered to images]",
            Some("scan.pdf.page-1.png".to_string()),
            2
        )
    );
}

#[tokio::test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
async fn a_pdf_past_the_extraction_cap_says_so_and_counts_extracted_text() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let (_dir, inputs) = prepared(
        vec![attachment(
            "long.pdf",
            "application/pdf",
            include_bytes!("../../utils/pdf/tests/fixtures/long.pdf"),
        )],
        &transcriber,
    )
    .await;
    let body = body_of(&inputs[0]);
    assert_eq!(
        (
            body.lines().next(),
            body.lines().last().is_some_and(|note| note.starts_with(
                "[Shown: the first 60000 of 200000 extracted characters. Extracted text: "
            )),
            inputs.len(),
        ),
        (Some("[Partial document: text truncated.]"), true, 1)
    );
}

#[tokio::test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
async fn a_pdf_keeps_images_of_its_pages_without_text() {
    let transcriber = FakeTranscriber::new(Ok("unused"));
    let (_dir, inputs) = prepared(
        vec![attachment(
            "mixed.pdf",
            "application/pdf",
            include_bytes!("../../utils/pdf/tests/fixtures/mixed.pdf"),
        )],
        &transcriber,
    )
    .await;
    assert_eq!(
        (
            wrapped_content(body_of(&inputs[0])).starts_with("The quarterly report"),
            inputs[1..]
                .iter()
                .filter(|input| matches!(input, UserInput::LocalImage { .. }))
                .count(),
        ),
        (true, 2)
    );
}
