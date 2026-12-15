use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;

use codex_attachments::DocumentFormat;
use codex_protocol::openai_models::InputModality;
use codex_protocol::permissions::DataFolderProtection;
use codex_protocol::permissions::FileSystemSandboxPolicyContext;
use codex_protocol::permissions::ReadDenyMatcher;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use codex_utils_string::take_bytes_at_char_boundary;
use serde::Deserialize;

use crate::function_tool::FunctionCallError;
use crate::session::turn_context::TurnEnvironment;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::parse_arguments;
use crate::tools::handlers::read_file_spec::READ_FILE_TOOL_NAME;
use crate::tools::handlers::read_file_spec::create_read_file_tool;
use crate::tools::handlers::resolve_tool_environment;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

pub struct ReadFileHandler;

/// What `read_file` refuses before it reads, since it reads in JT's own process and no sandbox
/// stands between it and the disk: JT's stored secrets, whatever the permission mode, and any path
/// the turn's permissions deny reading. Both are matched on the path as given and on its real
/// path, so a link to either is refused too.
pub(crate) struct ReadGuard<'a> {
    /// The data folders whose secrets are never read.
    pub(crate) secrets: Vec<DataFolderProtection>,
    /// Whether the turn's file-system permissions deny reading a path.
    pub(crate) policy_denies: &'a (dyn Fn(&Path) -> bool + Send + Sync),
}

impl ReadGuard<'_> {
    /// The path to read, which is its real path when it resolves so that a link changed after
    /// the check is not followed; or the refusal the model reads.
    pub(crate) async fn checked(
        &self,
        file_path: &str,
        path: PathBuf,
    ) -> Result<PathBuf, FunctionCallError> {
        let real = tokio::fs::canonicalize(&path).await.ok();
        let spellings = || std::iter::once(path.as_path()).chain(real.as_deref());
        if spellings().any(|spelling| {
            self.secrets
                .iter()
                .any(|secrets| secrets.denies_read(spelling))
        }) {
            return Err(FunctionCallError::RespondToModel(format!(
                "Cannot read {file_path}: JT keeps credentials there, and no tool reads them."
            )));
        }
        if spellings().any(|spelling| (self.policy_denies)(spelling)) {
            return Err(FunctionCallError::RespondToModel(format!(
                "Cannot read {file_path}: the file-system permissions deny reading it."
            )));
        }
        Ok(real.unwrap_or(path))
    }
}

const MAX_LINE_LENGTH: usize = 500;
const TAB_WIDTH: usize = 4;

// TODO(jif) add support for block comments
const COMMENT_PREFIXES: &[&str] = &["#", "//", "--"];

/// JSON arguments accepted by the `read_file` tool handler.
#[derive(Deserialize)]
struct ReadFileArgs {
    /// Absolute path to the file that will be read.
    file_path: String,
    /// 1-indexed line number to start reading from; defaults to 1.
    #[serde(default = "defaults::offset")]
    offset: usize,
    /// Maximum number of lines to return; defaults to 2000.
    #[serde(default = "defaults::limit")]
    limit: usize,
    /// Determines whether the handler reads a simple slice or indentation-aware block.
    #[serde(default)]
    mode: ReadMode,
    /// Optional indentation configuration used when `mode` is `Indentation`.
    #[serde(default)]
    indentation: Option<IndentationArgs>,
    /// A PDF's pages to read, such as "1-5" or "1,3,5-7"; the first pages when omitted.
    #[serde(default)]
    pages: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum ReadMode {
    #[default]
    Slice,
    Indentation,
}
/// Additional configuration for indentation-aware reads.
#[derive(Deserialize, Clone)]
struct IndentationArgs {
    /// Optional explicit anchor line; defaults to `offset` when omitted.
    #[serde(default)]
    anchor_line: Option<usize>,
    /// Maximum indentation depth to collect; `0` means unlimited.
    #[serde(default = "defaults::max_levels")]
    max_levels: usize,
    /// Whether to include sibling blocks at the same indentation level.
    #[serde(default = "defaults::include_siblings")]
    include_siblings: bool,
    /// Whether to include header lines above the anchor block. This made on a best effort basis.
    #[serde(default = "defaults::include_header")]
    include_header: bool,
    /// Optional hard cap on returned lines; defaults to the global `limit`.
    #[serde(default)]
    max_lines: Option<usize>,
}

#[derive(Clone, Debug)]
struct LineRecord {
    number: usize,
    raw: String,
    display: String,
    indent: usize,
}

impl LineRecord {
    fn trimmed(&self) -> &str {
        self.raw.trim_start()
    }

    fn is_blank(&self) -> bool {
        self.trimmed().is_empty()
    }

    fn is_comment(&self) -> bool {
        COMMENT_PREFIXES
            .iter()
            .any(|prefix| self.raw.trim().starts_with(prefix))
    }
}

impl ToolExecutor<ToolInvocation> for ReadFileHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(READ_FILE_TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        create_read_file_tool()
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        true
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move { handle_call(invocation).await.map(boxed_tool_output) })
    }
}

impl CoreToolRuntime for ReadFileHandler {}

async fn handle_call(invocation: ToolInvocation) -> Result<FunctionToolOutput, FunctionCallError> {
    // As `view_image` checks, page images go only to a model that reads images.
    let takes_images = invocation
        .step_context
        .settings
        .model_info
        .input_modalities
        .contains(&InputModality::Image);
    let (secrets, environment) = read_protections(&invocation);
    let policy_denies = |path: &Path| {
        environment.is_some_and(|environment| permissions_deny_reading(environment, path))
    };
    let guard = ReadGuard {
        secrets,
        policy_denies: &policy_denies,
    };
    let arguments = match &invocation.payload {
        ToolPayload::Function { arguments } => arguments,
        _ => {
            return Err(FunctionCallError::RespondToModel(
                "read_file handler received unsupported payload".to_string(),
            ));
        }
    };

    read_with_arguments(arguments, takes_images, &guard).await
}

/// What a read in JT's own process for `invocation` is held to, for a [`ReadGuard`]: the data
/// folder this process runs from, and the local environment's when it names another, whose
/// secrets are never read; and the local environment, whose permissions decide the rest. A
/// remote environment's permissions describe another machine's paths.
pub(crate) fn read_protections(
    invocation: &ToolInvocation,
) -> (Vec<DataFolderProtection>, Option<&TurnEnvironment>) {
    let environment = resolve_tool_environment(&invocation.step_context.environments, None)
        .ok()
        .flatten()
        .filter(|environment| environment.environment.local_runtime_paths().is_some());
    let data_folder = &invocation.turn.config.codex_home;
    let mut secrets = vec![DataFolderProtection::new(data_folder)];
    if let Some(local) = environment
        .and_then(|environment| environment.environment.local_runtime_paths())
        .and_then(|paths| paths.data_folder.as_ref())
        .filter(|local| *local != data_folder)
    {
        secrets.push(DataFolderProtection::new(local));
    }
    (secrets, environment)
}

/// Whether the environment's file-system permissions, with JT's data folder protected, deny
/// reading `path`.
pub(crate) fn permissions_deny_reading(environment: &TurnEnvironment, path: &Path) -> bool {
    let policy = environment
        .permission_profile()
        .file_system_sandbox_policy();
    let context = FileSystemSandboxPolicyContext {
        cwd: environment.cwd(),
        workspace_roots: environment.workspace_roots(),
        user_home_dir: environment.user_home_dir.as_ref(),
        temporary_directories: environment.temporary_directories.as_deref(),
    };
    // A path that cannot be spelled as an absolute path is refused rather than guessed at.
    let Ok(path) = AbsolutePathBuf::from_absolute_path(path) else {
        return true;
    };
    let path = PathUri::from_abs_path(&path);
    let Ok(matching) = policy.prepare_local_matching(&context) else {
        return true;
    };
    !matching.resolve_access(&path).can_read()
        || ReadDenyMatcher::from_context(&policy, &context)
            .is_some_and(|matcher| matcher.is_read_denied_uri(&path, &context))
}

async fn read_with_arguments(
    arguments: &str,
    takes_images: bool,
    guard: &ReadGuard<'_>,
) -> Result<FunctionToolOutput, FunctionCallError> {
    let args: ReadFileArgs = parse_arguments(arguments)?;

    let ReadFileArgs {
        file_path,
        offset,
        limit,
        mode,
        indentation,
        pages,
    } = args;

    if offset == 0 {
        return Err(FunctionCallError::RespondToModel(
            "offset must be a 1-indexed line number".to_string(),
        ));
    }

    if limit == 0 {
        return Err(FunctionCallError::RespondToModel(
            "limit must be greater than zero".to_string(),
        ));
    }

    let path = PathBuf::from(&file_path);
    if !path.is_absolute() {
        return Err(FunctionCallError::RespondToModel(
            "file_path must be an absolute path".to_string(),
        ));
    }
    let path = guard.checked(&file_path, path).await?;

    let pages = pages.filter(|pages| !pages.trim().is_empty());
    // The bytes decide: a document is read with the attachments' readers, text as below.
    match codex_attachments::read_document(&path, pages.as_deref()).await {
        Ok(None) if pages.is_some() => return Err(document::pages_only_for_pdfs()),
        Ok(None) => {}
        Ok(Some(document)) if pages.is_some() && document.format != DocumentFormat::Pdf => {
            return Err(document::pages_only_for_pdfs());
        }
        Ok(Some(document)) => return document::output(document, offset, limit, takes_images),
        Err(err) => return Err(document::error(&file_path, err)),
    }

    let collected = match mode {
        ReadMode::Slice => slice::read(&path, offset, limit).await?,
        ReadMode::Indentation => {
            let indentation = indentation.unwrap_or_default();
            indentation::read_block(&path, offset, limit, indentation).await?
        }
    };
    Ok(FunctionToolOutput::from_text(
        collected.join("\n"),
        Some(true),
    ))
}

/// Documents read as numbered lines of untrusted text, paged by `offset` and `limit`.
mod document {
    use crate::function_tool::FunctionCallError;
    use crate::tools::context::FunctionToolOutput;
    use codex_attachments::Document;
    use codex_attachments::DocumentError;
    use codex_attachments::EXTRACTION_TIMEOUT;
    use codex_protocol::models::DEFAULT_IMAGE_DETAIL;
    use codex_protocol::tool_call::ToolOutputBlock;
    use codex_utils_image::data_url_from_bytes;

    /// Characters of one document line a read shows.
    pub(super) const MAX_LINE_CHARS: usize = 2_000;
    /// Characters of document lines one read returns.
    pub(super) const MAX_READ_CHARS: usize = 100_000;
    const LINE_CUT_MARK: &str = "... [truncated]";
    const READABLE: &str = "read_file reads text files and PDF, DOC, DOCX, RTF, ODT, XLSX, \
         XLSM, XLSB, XLS, ODS and PowerPoint (PPTX) documents, not Keynote, Pages or Numbers \
         files, older PowerPoint (PPT) files, or other binary files";

    pub(super) fn output(
        document: Document,
        offset: usize,
        limit: usize,
        takes_images: bool,
    ) -> Result<FunctionToolOutput, FunctionCallError> {
        let lines = document.text.lines().collect::<Vec<_>>();
        let total = lines.len();
        // Page images come once, with the read from the start.
        let images = if offset == 1 {
            document.page_images.as_slice()
        } else {
            &[]
        };
        if offset > total.max(1) {
            return Err(FunctionCallError::RespondToModel(format!(
                "offset exceeds document length ({total} lines)"
            )));
        }
        if total == 0 && images.is_empty() {
            return Err(FunctionCallError::RespondToModel(
                "the document has no text that could be read".to_string(),
            ));
        }

        let header = header(&document);
        // Without image input the pages are named, not sent.
        let unseen_pages = (!takes_images && !images.is_empty()).then(|| {
            let list = page_list(&images.iter().map(|image| image.page).collect::<Vec<_>>());
            if images.len() == 1 {
                (
                    format!("Page {list} has little text and needs"),
                    format!("page {list} needs"),
                )
            } else {
                (
                    format!("Pages {list} have little text and need"),
                    format!("pages {list} need"),
                )
            }
        });
        let text = if total == 0 {
            match &unseen_pages {
                Some((_, pages_need)) => format!(
                    "{header}\n[The document has no text; {pages_need} a model that reads images.]"
                ),
                None => {
                    format!("{header}\n[The document has no text; its pages follow as images.]")
                }
            }
        } else {
            let mut shown = Vec::new();
            let mut used = 0;
            let mut budget_cut = false;
            for (index, line) in lines.iter().enumerate().skip(offset - 1).take(limit) {
                let rendered = format!("L{}: {}", index + 1, cap_line(line));
                let addition = rendered.chars().count() + usize::from(!shown.is_empty());
                if !shown.is_empty() && used + addition > MAX_READ_CHARS {
                    budget_cut = true;
                    break;
                }
                used += addition;
                shown.push(rendered);
            }
            let last = offset - 1 + shown.len();
            let mut footer = format!("[Lines {offset}-{last} of {total}");
            if budget_cut {
                footer.push_str(&format!(
                    "; cut at the read budget of {MAX_READ_CHARS} characters"
                ));
            }
            if last < total {
                footer.push_str(&format!(". Use offset={} to continue", last + 1));
            }
            footer.push_str(".]");
            format!(
                "{header}{}\n{footer}",
                codex_attachments::untrusted::wrap(&shown.join("\n"))
            )
        };

        let mut blocks = vec![ToolOutputBlock::Text { text }];
        if let Some((pages_have, _)) = unseen_pages {
            if total > 0 {
                blocks.push(ToolOutputBlock::Text {
                    text: format!("[{pages_have} a model that reads images.]"),
                });
            }
            return Ok(FunctionToolOutput::from_content(blocks, Some(true)));
        }
        for image in images {
            blocks.push(ToolOutputBlock::Text {
                text: format!("[Page {}]", image.page),
            });
            blocks.push(ToolOutputBlock::Image {
                url: data_url_from_bytes("image/png", &image.png),
                detail: Some(DEFAULT_IMAGE_DETAIL),
            });
        }
        Ok(FunctionToolOutput::from_content(blocks, Some(true)))
    }

    /// The document's format and, for a PDF, how much of it was read.
    fn header(document: &Document) -> String {
        let mut facts = Vec::new();
        if let Some(pages) = &document.pages {
            if pages.requested {
                facts.push(format!(
                    "pages {} of {} read",
                    page_list(&pages.numbers),
                    pages.total
                ));
            } else {
                facts.push(format!(
                    "{} of {} pages read",
                    pages.numbers.len(),
                    pages.total
                ));
            }
            if let Some(limit) = pages.selection_limited_to {
                facts.push(format!("requested page selection limited to {limit} pages"));
            }
            if pages.requested_pages_missing {
                facts.push("some requested pages do not exist".to_string());
            }
            if pages.text_truncated {
                facts.push("text cut at the reader's limit".to_string());
            }
            if pages.images_truncated {
                facts.push("page images reduced or left out".to_string());
            }
        }
        if document.sheets_cut {
            facts.push("a sheet is cut at the reading limits, and its note says where".to_string());
        }
        let name = document.format.name();
        if facts.is_empty() {
            format!("[{name} document.]")
        } else {
            format!("[{name} document: {}.]", facts.join("; "))
        }
    }

    /// Page numbers with runs shortened, such as "1-3, 5".
    fn page_list(numbers: &[usize]) -> String {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for &number in numbers {
            match runs.last_mut() {
                Some((_, end)) if *end + 1 == number => *end = number,
                _ => runs.push((number, number)),
            }
        }
        runs.iter()
            .map(|(start, end)| {
                if start == end {
                    start.to_string()
                } else {
                    format!("{start}-{end}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub(super) fn pages_only_for_pdfs() -> FunctionCallError {
        FunctionCallError::RespondToModel("pages applies only to PDF documents".to_string())
    }

    fn cap_line(line: &str) -> String {
        match line.char_indices().nth(MAX_LINE_CHARS) {
            Some((end, _)) => format!("{}{LINE_CUT_MARK}", &line[..end]),
            None => line.to_string(),
        }
    }

    /// Whether `mime` is a media type (RFC 6838: a type and a subtype of restricted-name
    /// characters, each at most 127 long), so it is safe to show; any other text in its place
    /// came from the file and stays out of the message.
    fn is_media_type(mime: &str) -> bool {
        let name = |part: &str| {
            !part.is_empty()
                && part.len() <= 127
                && part.starts_with(|c: char| c.is_ascii_alphanumeric())
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "!#$&^_.+-".contains(c))
        };
        mime.split_once('/')
            .is_some_and(|(kind, subtype)| name(kind) && name(subtype))
    }

    /// What the model reads when a file cannot be read as a document.
    pub(super) fn error(file_path: &str, err: DocumentError) -> FunctionCallError {
        let err = match err {
            DocumentError::Unsupported { mime: Some(mime) } if !is_media_type(&mime) => {
                DocumentError::Unsupported { mime: None }
            }
            err => err,
        };
        let reason = match err {
            DocumentError::Io(err) => {
                return FunctionCallError::RespondToModel(format!("failed to read file: {err}"));
            }
            DocumentError::Unsupported { mime: Some(mime) } if mime.starts_with("image/") => {
                return FunctionCallError::RespondToModel(format!(
                    "Cannot read {file_path}: it is an image ({mime}). Use view_image to look at it."
                ));
            }
            DocumentError::TooLarge { size, limit } => format!(
                "it is {:.1} MB, over the {} MB limit for documents",
                size as f64 / (1024.0 * 1024.0),
                limit / (1024 * 1024)
            ),
            DocumentError::Password => "it is password-protected".to_string(),
            DocumentError::Unreadable => {
                "its contents could not be read; the file may be damaged".to_string()
            }
            DocumentError::TimedOut => format!(
                "reading it took longer than {} seconds",
                EXTRACTION_TIMEOUT.as_secs()
            ),
            DocumentError::ReaderUnavailable => "the PDF reader is not available".to_string(),
            DocumentError::InvalidPages(reason) => {
                return FunctionCallError::RespondToModel(reason);
            }
            DocumentError::NoRequestedPages { page_count } => {
                format!("none of the requested pages exist in this {page_count}-page document")
            }
            DocumentError::SheetTooLarge { limit } => {
                format!("a sheet in it spans more than {limit} cells, too many to read safely")
            }
            DocumentError::Unsupported { mime: Some(mime) } => {
                format!("its contents are {mime}, a format read_file does not read. {READABLE}")
            }
            DocumentError::Unsupported { mime: None } => {
                format!("its contents are binary data of no known type. {READABLE}")
            }
        };
        FunctionCallError::RespondToModel(format!("Cannot read {file_path}: {reason}."))
    }
}

mod slice {
    use crate::function_tool::FunctionCallError;
    use crate::tools::handlers::read_file::format_line;
    use std::path::Path;
    use tokio::fs::File;
    use tokio::io::AsyncBufReadExt;
    use tokio::io::BufReader;

    pub async fn read(
        path: &Path,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<String>, FunctionCallError> {
        let file = File::open(path).await.map_err(|err| {
            FunctionCallError::RespondToModel(format!("failed to read file: {err}"))
        })?;

        let mut reader = BufReader::new(file);
        let mut collected = Vec::new();
        let mut seen = 0usize;
        let mut buffer = Vec::new();

        loop {
            buffer.clear();
            let bytes_read = reader.read_until(b'\n', &mut buffer).await.map_err(|err| {
                FunctionCallError::RespondToModel(format!("failed to read file: {err}"))
            })?;

            if bytes_read == 0 {
                break;
            }

            if buffer.last() == Some(&b'\n') {
                buffer.pop();
                if buffer.last() == Some(&b'\r') {
                    buffer.pop();
                }
            }

            seen += 1;

            if seen < offset {
                continue;
            }

            if collected.len() == limit {
                break;
            }

            let formatted = format_line(&buffer);
            collected.push(format!("L{seen}: {formatted}"));

            if collected.len() == limit {
                break;
            }
        }

        if seen < offset {
            return Err(FunctionCallError::RespondToModel(
                "offset exceeds file length".to_string(),
            ));
        }

        Ok(collected)
    }
}

mod indentation {
    use crate::function_tool::FunctionCallError;
    use crate::tools::handlers::read_file::IndentationArgs;
    use crate::tools::handlers::read_file::LineRecord;
    use crate::tools::handlers::read_file::TAB_WIDTH;
    use crate::tools::handlers::read_file::format_line;
    use crate::tools::handlers::read_file::trim_empty_lines;
    use std::collections::VecDeque;
    use std::path::Path;
    use tokio::fs::File;
    use tokio::io::AsyncBufReadExt;
    use tokio::io::BufReader;

    pub async fn read_block(
        path: &Path,
        offset: usize,
        limit: usize,
        options: IndentationArgs,
    ) -> Result<Vec<String>, FunctionCallError> {
        let anchor_line = options.anchor_line.unwrap_or(offset);
        if anchor_line == 0 {
            return Err(FunctionCallError::RespondToModel(
                "anchor_line must be a 1-indexed line number".to_string(),
            ));
        }

        let guard_limit = options.max_lines.unwrap_or(limit);
        if guard_limit == 0 {
            return Err(FunctionCallError::RespondToModel(
                "max_lines must be greater than zero".to_string(),
            ));
        }

        let collected = collect_file_lines(path).await?;
        if collected.is_empty() || anchor_line > collected.len() {
            return Err(FunctionCallError::RespondToModel(
                "anchor_line exceeds file length".to_string(),
            ));
        }

        let anchor_index = anchor_line - 1;
        let effective_indents = compute_effective_indents(&collected);
        let anchor_indent = effective_indents[anchor_index];

        // Compute the min indent
        let min_indent = if options.max_levels == 0 {
            0
        } else {
            anchor_indent.saturating_sub(options.max_levels * TAB_WIDTH)
        };

        // Cap requested lines by guard_limit and file length
        let final_limit = limit.min(guard_limit).min(collected.len());

        if final_limit == 1 {
            return Ok(vec![format!(
                "L{}: {}",
                collected[anchor_index].number, collected[anchor_index].display
            )]);
        }

        // Cursors
        let mut i: isize = anchor_index as isize - 1; // up (inclusive)
        let mut j: usize = anchor_index + 1; // down (inclusive)
        let mut i_counter_min_indent = 0;
        let mut j_counter_min_indent = 0;

        let mut out = VecDeque::with_capacity(limit);
        out.push_back(&collected[anchor_index]);

        while out.len() < final_limit {
            let mut progressed = 0;

            // Up.
            if i >= 0 {
                let iu = i as usize;
                if effective_indents[iu] >= min_indent {
                    out.push_front(&collected[iu]);
                    progressed += 1;
                    i -= 1;

                    // We do not include the siblings (not applied to comments).
                    if effective_indents[iu] == min_indent && !options.include_siblings {
                        let allow_header_comment =
                            options.include_header && collected[iu].is_comment();
                        let can_take_line = allow_header_comment || i_counter_min_indent == 0;

                        if can_take_line {
                            i_counter_min_indent += 1;
                        } else {
                            // This line shouldn't have been taken.
                            out.pop_front();
                            progressed -= 1;
                            i = -1; // consider using Option<usize> or a control flag instead of a sentinel
                        }
                    }

                    // Short-cut.
                    if out.len() >= final_limit {
                        break;
                    }
                } else {
                    // Stop moving up.
                    i = -1;
                }
            }

            // Down.
            if j < collected.len() {
                let ju = j;
                if effective_indents[ju] >= min_indent {
                    out.push_back(&collected[ju]);
                    progressed += 1;
                    j += 1;

                    // We do not include the siblings (applied to comments).
                    if effective_indents[ju] == min_indent && !options.include_siblings {
                        if j_counter_min_indent > 0 {
                            // This line shouldn't have been taken.
                            out.pop_back();
                            progressed -= 1;
                            j = collected.len();
                        }
                        j_counter_min_indent += 1;
                    }
                } else {
                    // Stop moving down.
                    j = collected.len();
                }
            }

            if progressed == 0 {
                break;
            }
        }

        // Trim empty lines
        trim_empty_lines(&mut out);

        Ok(out
            .into_iter()
            .map(|record| format!("L{}: {}", record.number, record.display))
            .collect())
    }

    async fn collect_file_lines(path: &Path) -> Result<Vec<LineRecord>, FunctionCallError> {
        let file = File::open(path).await.map_err(|err| {
            FunctionCallError::RespondToModel(format!("failed to read file: {err}"))
        })?;

        let mut reader = BufReader::new(file);
        let mut buffer = Vec::new();
        let mut lines = Vec::new();
        let mut number = 0usize;

        loop {
            buffer.clear();
            let bytes_read = reader.read_until(b'\n', &mut buffer).await.map_err(|err| {
                FunctionCallError::RespondToModel(format!("failed to read file: {err}"))
            })?;

            if bytes_read == 0 {
                break;
            }

            if buffer.last() == Some(&b'\n') {
                buffer.pop();
                if buffer.last() == Some(&b'\r') {
                    buffer.pop();
                }
            }

            number += 1;
            let raw = String::from_utf8_lossy(&buffer).into_owned();
            let indent = measure_indent(&raw);
            let display = format_line(&buffer);
            lines.push(LineRecord {
                number,
                raw,
                display,
                indent,
            });
        }

        Ok(lines)
    }

    fn compute_effective_indents(records: &[LineRecord]) -> Vec<usize> {
        let mut effective = Vec::with_capacity(records.len());
        let mut previous_indent = 0usize;
        for record in records {
            if record.is_blank() {
                effective.push(previous_indent);
            } else {
                previous_indent = record.indent;
                effective.push(previous_indent);
            }
        }
        effective
    }

    fn measure_indent(line: &str) -> usize {
        line.chars()
            .take_while(|c| matches!(c, ' ' | '\t'))
            .map(|c| if c == '\t' { TAB_WIDTH } else { 1 })
            .sum()
    }
}

fn format_line(bytes: &[u8]) -> String {
    let decoded = String::from_utf8_lossy(bytes);
    if decoded.len() > MAX_LINE_LENGTH {
        take_bytes_at_char_boundary(&decoded, MAX_LINE_LENGTH).to_string()
    } else {
        decoded.into_owned()
    }
}

fn trim_empty_lines(out: &mut VecDeque<&LineRecord>) {
    while matches!(out.front(), Some(line) if line.raw.trim().is_empty()) {
        out.pop_front();
    }
    while matches!(out.back(), Some(line) if line.raw.trim().is_empty()) {
        out.pop_back();
    }
}

mod defaults {
    use super::*;

    impl Default for IndentationArgs {
        fn default() -> Self {
            Self {
                anchor_line: None,
                max_levels: max_levels(),
                include_siblings: include_siblings(),
                include_header: include_header(),
                max_lines: None,
            }
        }
    }

    pub fn offset() -> usize {
        1
    }

    pub fn limit() -> usize {
        2000
    }

    pub fn max_levels() -> usize {
        0
    }

    pub fn include_siblings() -> bool {
        false
    }

    pub fn include_header() -> bool {
        true
    }
}

#[cfg(test)]
#[path = "read_file_tests.rs"]
mod tests;
