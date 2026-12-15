//! A `pdf_form` task's tools: `inspect_pdf_form` lists a PDF form's fields, and `fill_pdf_form`
//! saves a new filled copy in the conversation's attachments, where its card opens it. The
//! original is never changed, and the same task filling with the same values gets the same copy.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use codex_tools::FunctionTool;
use codex_tools::JsonSchema;
use codex_tools::JsonSchemaPrimitiveType;
use codex_tools::JsonSchemaType;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use codex_utils_pdf::PdfFormError;
use codex_utils_pdf::PdfFormFieldKind;
use codex_utils_pdf::PdfFormInspection;
use codex_utils_pdf::PdfFormValue;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::parse_arguments;
use crate::tools::handlers::read_file::ReadGuard;
use crate::tools::handlers::read_file::permissions_deny_reading;
use crate::tools::handlers::read_file::read_protections;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

pub(crate) const INSPECT_TOOL_NAME: &str = "inspect_pdf_form";
pub(crate) const FILL_TOOL_NAME: &str = "fill_pdf_form";

/// Largest form read, as the form filler takes them.
const MAX_FORM_BYTES: u64 = 10 * 1024 * 1024;
const PDF_MIME: &str = "application/pdf";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectArgs {
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FillArgs {
    path: String,
    fields: serde_json::Map<String, Value>,
}

fn respond(message: impl Into<String>) -> FunctionCallError {
    FunctionCallError::RespondToModel(message.into())
}

fn arguments(invocation: &ToolInvocation) -> Result<&str, FunctionCallError> {
    match &invocation.payload {
        ToolPayload::Function { arguments } => Ok(arguments),
        _ => Err(respond("expected function arguments")),
    }
}

/// The form at `given`, a full path or its `file://` link as the task attaches it: its real
/// path and bytes, read under the same checks as `read_file`.
async fn read_form(
    invocation: &ToolInvocation,
    given: &str,
) -> Result<(PathBuf, Vec<u8>), FunctionCallError> {
    let path = PathBuf::from(given.strip_prefix("file://").unwrap_or(given));
    if !path.is_absolute() {
        return Err(respond(format!(
            "Cannot read {given}: give the form's full path, as the task attaches it."
        )));
    }
    let (secrets, environment) = read_protections(invocation);
    let policy_denies = |path: &Path| {
        environment.is_some_and(|environment| permissions_deny_reading(environment, path))
    };
    let guard = ReadGuard {
        secrets,
        policy_denies: &policy_denies,
    };
    let path = guard.checked(given, path).await?;
    let size = tokio::fs::metadata(&path)
        .await
        .map_err(|error| respond(format!("Cannot read {given}: {error}")))?
        .len();
    if size > MAX_FORM_BYTES {
        return Err(respond(PdfFormError::InvalidBytes.to_string()));
    }
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|error| respond(format!("Cannot read {given}: {error}")))?;
    Ok((path, bytes))
}

/// The form's fields as the model reads them: each by name, with its type, value and, for
/// radio, dropdown and list fields, its options.
fn inspection_text(path: &Path, inspection: &PdfFormInspection) -> String {
    let fields: Vec<Value> = inspection
        .fields
        .iter()
        .map(|field| {
            let mut entry = json!({
                "name": field.name,
                "type": field.kind.as_str(),
                "value": field.value,
            });
            if !field.options.is_empty() {
                entry["options"] = json!(field.options);
            }
            entry
        })
        .collect();
    json!({
        "path": path.display().to_string(),
        "pageCount": inspection.page_count,
        "fillableFields": inspection
            .fields
            .iter()
            .filter(|field| field.kind != PdfFormFieldKind::Unsupported)
            .count(),
        "fields": fields,
    })
    .to_string()
}

/// The values a fill names, text or true or false by field name, in the order given.
fn form_values(
    fields: serde_json::Map<String, Value>,
) -> Result<Vec<(String, PdfFormValue)>, FunctionCallError> {
    fields
        .into_iter()
        .map(|(name, value)| match value {
            Value::String(text) => Ok((name, PdfFormValue::Text(text))),
            Value::Bool(checked) => Ok((name, PdfFormValue::Checked(checked))),
            _ => Err(respond(format!(
                "PDF field values are text or true or false: {name}"
            ))),
        })
        .collect()
}

/// The copy's name: the form's, without its `.pdf`, then " — filled.pdf".
fn copy_name(form: &Path) -> String {
    let name = form
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = match name.len().checked_sub(4) {
        Some(end) if name.is_char_boundary(end) && name[end..].eq_ignore_ascii_case(".pdf") => {
            &name[..end]
        }
        _ => name.as_str(),
    };
    codex_attachments::stored_name(&format!("{stem} — filled.pdf"), Some(PDF_MIME))
}

/// The folder a fill's copy is kept in: the same for the same task, form and values, so that a
/// retry gives the copy already saved.
fn copy_folder(task: &str, form: &Path, values: &[(String, PdfFormValue)]) -> String {
    let mut sorted: Vec<(&str, Value)> = values
        .iter()
        .map(|(name, value)| {
            let value = match value {
                PdfFormValue::Text(text) => json!(text),
                PdfFormValue::Checked(checked) => json!(checked),
            };
            (name.as_str(), value)
        })
        .collect();
    sorted.sort_by(|left, right| left.0.cmp(right.0));
    let key = json!(["fill", task, form.display().to_string(), sorted]).to_string();
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, key.as_bytes()).to_string()
}

pub(crate) struct InspectPdfFormHandler;

impl ToolExecutor<ToolInvocation> for InspectPdfFormHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(INSPECT_TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(FunctionTool {
            name: INSPECT_TOOL_NAME.to_string(),
            description: "List a PDF form's fields: each one's name, type and value, and the \
                          options of radio, dropdown and list fields."
                .to_string(),
            strict: false,
            deferred: false,
            parameters: JsonSchema::object(
                BTreeMap::from([(
                    "path".to_string(),
                    JsonSchema::string(Some(
                        "The full path of the form the task attaches, or of a filled copy."
                            .to_string(),
                    )),
                )]),
                Some(vec!["path".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            let args: InspectArgs = parse_arguments(arguments(&invocation)?)?;
            let (path, bytes) = read_form(&invocation, &args.path).await?;
            let inspection =
                tokio::task::spawn_blocking(move || codex_utils_pdf::inspect_form(&bytes))
                    .await
                    .map_err(|error| respond(format!("Cannot inspect PDF: {error}")))?
                    .map_err(|error| respond(error.to_string()))?;
            // The form's contents are the form author's, not the user's.
            let text = codex_attachments::untrusted::wrap(&inspection_text(&path, &inspection));
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                text,
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for InspectPdfFormHandler {}

pub(crate) struct FillPdfFormHandler;

impl ToolExecutor<ToolInvocation> for FillPdfFormHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(FILL_TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        // One type list, not a union: argument fitting would turn a checkbox's `true` into the
        // text "true" for a union's first member, while a value of either listed type stays as
        // it is.
        let value = JsonSchema {
            schema_type: Some(JsonSchemaType::Multiple(vec![
                JsonSchemaPrimitiveType::String,
                JsonSchemaPrimitiveType::Boolean,
            ])),
            ..JsonSchema::default()
        };
        ToolSpec::Function(FunctionTool {
            name: FILL_TOOL_NAME.to_string(),
            description: "Save a new PDF using only values supplied by the user: a filled copy \
                          in the conversation's attachments, whose path it returns. The \
                          original is never changed."
                .to_string(),
            strict: false,
            deferred: false,
            parameters: JsonSchema::object(
                BTreeMap::from([
                    (
                        "path".to_string(),
                        JsonSchema::string(Some(
                            "The full path of the form the task attaches.".to_string(),
                        )),
                    ),
                    (
                        "fields".to_string(),
                        JsonSchema {
                            description: Some(
                                "The user's values by field name: text for text fields, true \
                                 or false for checkboxes, and one of the options for radio, \
                                 dropdown and list fields."
                                    .to_string(),
                            ),
                            ..JsonSchema::object(BTreeMap::new(), None, Some(value.into()))
                        },
                    ),
                ]),
                Some(vec!["path".to_string(), "fields".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            let args: FillArgs = parse_arguments(arguments(&invocation)?)?;
            let values = form_values(args.fields)?;
            let conversation = invocation.turn.parent_thread_id.ok_or_else(|| {
                respond("JT cannot tell which conversation this task belongs to.")
            })?;
            let (path, bytes) = read_form(&invocation, &args.path).await?;
            // The task, across its runs: its executor session, else this run's thread.
            let task = invocation
                .session
                .worker_task()
                .await
                .executor_session_id
                .unwrap_or_else(|| invocation.session.thread_id.to_string());
            let folder = copy_folder(&task, &path, &values);
            let name = copy_name(&path);
            let copy =
                tokio::task::spawn_blocking(move || codex_utils_pdf::fill_form(&bytes, &values))
                    .await
                    .map_err(|error| respond(format!("Could not fill PDF: {error}")))?
                    .map_err(|error| respond(error.to_string()))?;
            let attachments = codex_attachments::thread_dir(
                invocation.turn.config.codex_home.as_path(),
                &conversation.to_string(),
            );
            let saved = codex_attachments::save_keyed(&attachments, &folder, &name, &copy)
                .await
                .map_err(|error| respond(format!("Could not save the filled copy: {error}")))?;
            let text = json!({
                "path": saved.display().to_string(),
                "name": name,
                "original": path.display().to_string(),
            })
            .to_string();
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                text,
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for FillPdfFormHandler {}

#[cfg(test)]
#[path = "pdf_form_tests.rs"]
mod tests;
