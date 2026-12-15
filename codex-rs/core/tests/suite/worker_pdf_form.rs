//! The `pdf_form` agent: a form task reads the attached form, saves a filled copy with the
//! user's values in the conversation's attachments, reads it back and reports it for the user to
//! review; with no values it asks, listing the fields; each task knows only its own values.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use codex_core::Work;
use codex_executor::Authority;
use codex_executor::Strategy;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::sse_response;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use lopdf::Dictionary;
use lopdf::Document;
use lopdf::Object;
use lopdf::Stream;
use lopdf::dictionary;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::matchers::method;
use wiremock::matchers::path_regex;

const FORM_NAME: &str = "permission form.pdf";
const COPY_NAME: &str = "permission_form_filled.pdf";
const SAVED: &str = "I saved a filled copy of the permission form for you to review.";
const ASKED: &str = "Enter the form values you want to use. Supported fields: participant_name, \
     emergency_phone, permission_granted. The original PDF will stay intact.";

/// Requests from a form task: only it offers its result tool.
struct FromPdfForm;

impl wiremock::Match for FromPdfForm {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("pdf_form_result")
    }
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    sse(vec![
        ev_response_created(id),
        ev_function_call(&format!("call-{id}"), name, &arguments.to_string()),
        ev_completed(id),
    ])
}

fn result(id: &str, state: &str, message: &str) -> String {
    call(
        id,
        "pdf_form_result",
        json!({ "state": state, "message": message }),
    )
}

/// The text a request carries as the output of the call `call_id`.
fn call_output(body: &Value, call_id: &str) -> Option<String> {
    body["input"].as_array()?.iter().find_map(|item| {
        if item["type"] != "function_call_output" || item["call_id"] != call_id {
            return None;
        }
        match &item["output"] {
            Value::String(text) => Some(text.clone()),
            Value::Array(blocks) => Some(
                blocks
                    .iter()
                    .filter_map(|block| block["text"].as_str())
                    .collect::<Vec<_>>()
                    .join(""),
            ),
            _ => None,
        }
    })
}

/// The path of the copy the fill `call_id` saved, as its output in `body` gives it.
fn saved_path(body: &Value, call_id: &str) -> Option<String> {
    call_output(body, call_id)
        .and_then(|output| serde_json::from_str::<Value>(&output).ok())
        .and_then(|saved| saved["path"].as_str().map(str::to_string))
}

/// The model's step after the fill `fill_call`: reading back the copy it saved.
struct ReadTheCopyBack {
    id: &'static str,
    fill_call: &'static str,
}

impl wiremock::Respond for ReadTheCopyBack {
    fn respond(&self, request: &wiremock::Request) -> wiremock::ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let copy = saved_path(&body, self.fill_call).unwrap_or_default();
        sse_response(call(self.id, "inspect_pdf_form", json!({ "path": copy })))
    }
}

async fn mount_read_back(brain: &MockServer, id: &'static str, fill_call: &'static str) {
    Mock::given(method("POST"))
        .and(path_regex(".*/responses$"))
        .and(FromPdfForm)
        .respond_with(ReadTheCopyBack { id, fill_call })
        .up_to_n_times(1)
        .mount(brain)
        .await;
}

fn numbers(values: [i64; 4]) -> Object {
    Object::Array(values.into_iter().map(Object::Integer).collect())
}

/// A one-page permission form: two text fields with empty appearances and a checkbox whose
/// states are `/Yes` and `/Off`, as form writers save them.
fn permission_form() -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let page = doc.new_object_id();
    let appearance = |doc: &mut Document, width: i64, height: i64, content: &str| {
        Object::Reference(doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => numbers([0, 0, width, height]),
            },
            content.as_bytes().to_vec(),
        )))
    };
    let mut annotations = Vec::new();
    let mut fields = Vec::new();
    for (name, y) in [("participant_name", 700), ("emergency_phone", 650)] {
        let field = doc.new_object_id();
        let normal = appearance(&mut doc, 352, 20, "/Tx BMC\nEMC\n");
        let widget = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "Rect" => numbers([48, y, 400, y + 20]),
            "P" => page,
            "Parent" => field,
            "F" => 4,
            "BS" => dictionary! { "W" => 1 },
            "AP" => dictionary! { "N" => normal },
        });
        doc.objects.insert(
            field,
            Object::Dictionary(dictionary! {
                "FT" => "Tx",
                "T" => Object::string_literal(name),
                "DA" => Object::string_literal("0 g /Helv 12 Tf"),
                "Kids" => vec![Object::Reference(widget)],
            }),
        );
        annotations.push(Object::Reference(widget));
        fields.push(Object::Reference(field));
    }
    let field = doc.new_object_id();
    let on = appearance(&mut doc, 18, 18, "0 g 3 3 12 12 re f\n");
    let off = appearance(&mut doc, 18, 18, "0 G 0.5 0.5 17 17 re S\n");
    let widget = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "Rect" => numbers([48, 600, 66, 618]),
        "P" => page,
        "Parent" => field,
        "F" => 4,
        "AS" => "Off",
        "AP" => dictionary! { "N" => dictionary! { "Yes" => on, "Off" => off } },
    });
    doc.objects.insert(
        field,
        Object::Dictionary(dictionary! {
            "FT" => "Btn",
            "T" => Object::string_literal("permission_granted"),
            "V" => "Off",
            "Kids" => vec![Object::Reference(widget)],
        }),
    );
    annotations.push(Object::Reference(widget));
    fields.push(Object::Reference(field));

    let pages = doc.new_object_id();
    let contents = doc.add_object(Stream::new(Dictionary::new(), Vec::new()));
    doc.objects.insert(
        page,
        Object::Dictionary(dictionary! {
            "Type" => "Page",
            "Parent" => pages,
            "MediaBox" => numbers([0, 0, 612, 792]),
            "Contents" => contents,
            "Annots" => annotations,
        }),
    );
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page)],
            "Count" => 1,
        }),
    );
    let helv = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let form = doc.add_object(dictionary! {
        "Fields" => fields,
        "DR" => dictionary! { "Font" => dictionary! { "Helv" => helv } },
    });
    let catalog = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages,
        "AcroForm" => form,
    });
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

async fn conversation(brain: &MockServer) -> TestCodex {
    test_codex()
        .with_model_info_override("gpt-5.6-terra", |model| {
            model.use_responses_lite = false;
            model.tool_mode = Some(codex_protocol::openai_models::ToolMode::Direct);
        })
        .build_with_auto_env(brain)
        .await
        .unwrap()
}

/// The form, saved in the conversation's working folder.
fn attach_form(test: &TestCodex) -> (PathBuf, Vec<u8>) {
    let path = test.cwd_path().join(FORM_NAME);
    let bytes = permission_form();
    std::fs::write(&path, &bytes).unwrap();
    (path, bytes)
}

/// Starts a form task as slow thinking's `delegate` does, with the form attached.
async fn start_form_task(test: &TestCodex, instruction: &str, form: &Path) -> String {
    let work = Work {
        executor: "pdf_form".to_string(),
        instruction: instruction.to_string(),
        app: None,
        browser: None,
        cwd: test.cwd_path().to_path_buf(),
        attachments: vec![form.to_path_buf()],
        strategy: Strategy::Execute,
        contract: None,
        token_budget: None,
        model: None,
        reasoning_effort: None,
        speed: None,
        authority: Authority::AskUser,
        conversation: test.session_configured.thread_id,
        call_id: None,
        call_arguments: json!({
            "executor": "pdf_form",
            "instruction": instruction,
            "attachments": [form.display().to_string()],
        })
        .to_string(),
    };
    codex_core::start_work(&test.thread_manager, &test.config, work)
        .await
        .unwrap()
        .id
}

/// The task's record once it has ended, or waits for the user's answer.
async fn ended(test: &TestCodex, id: &str) -> Value {
    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let record = serde_json::to_value(manager.get(id).unwrap()).unwrap();
            if record["status"] == "idle"
                || record["status"] == "failed"
                || record["status"] == "waiting"
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the form task ends")
}

async fn form_requests(brain: &MockServer) -> Vec<Value> {
    brain
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| wiremock::Match::matches(&FromPdfForm, request))
        .filter_map(|request| serde_json::from_slice(&request.body).ok())
        .collect()
}

/// Every file kept in the conversation's attachments.
fn attachments(test: &TestCodex) -> Vec<PathBuf> {
    fn walk(folder: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, files);
            } else {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &codex_attachments::thread_dir(
            test.codex_home_path(),
            &test.session_configured.thread_id.to_string(),
        ),
        &mut files,
    );
    files.sort();
    files
}

/// The names of the tools a request offers, sorted.
fn tool_names(request: &Value) -> Vec<String> {
    let mut names: Vec<String> = request["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    names.sort();
    names
}

/// The copy a task's result names for the user to review.
fn reported_copy(record: &Value) -> Option<PathBuf> {
    record["lastMessage"]
        .as_str()?
        .lines()
        .find_map(|line| line.strip_prefix("Filled copy: "))
        .map(PathBuf::from)
}

fn same_file(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// The copy's values, read back with the form filler.
fn values_of(copy: &Path) -> Vec<(String, String)> {
    codex_utils_pdf::inspect_form(&std::fs::read(copy).unwrap())
        .unwrap()
        .fields
        .into_iter()
        .map(|field| (field.name, field.value))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_form_task_fills_a_copy_and_reports_it_for_review() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let test = conversation(&brain).await;
    let (form, original) = attach_form(&test);
    let path = form.display().to_string();
    mount_sse_once_match(
        &brain,
        FromPdfForm,
        call("f1", "inspect_pdf_form", json!({ "path": path })),
    )
    .await;
    mount_sse_once_match(
        &brain,
        FromPdfForm,
        call(
            "f2",
            "fill_pdf_form",
            json!({
                "path": path,
                "fields": { "participant_name": "Ana Lima", "permission_granted": true },
            }),
        ),
    )
    .await;
    mount_read_back(&brain, "f3", "call-f2").await;
    mount_sse_once_match(&brain, FromPdfForm, result("f4", "completed", SAVED)).await;

    let id = start_form_task(
        &test,
        "Fill the attached permission form: the participant is Ana Lima, and permission is \
         granted.",
        &form,
    )
    .await;
    let record = ended(&test, &id).await;

    let requests = form_requests(&brain).await;
    let copies = attachments(&test);
    let copy = copies.first().cloned().unwrap_or_default();
    let read_back = call_output(&requests[3], "call-f3").unwrap_or_default();
    assert_eq!(
        (
            requests.len(),
            tool_names(&requests[0]),
            // The form's fields reach the model as data.
            call_output(&requests[1], "call-f1")
                .is_some_and(|output| output.contains("\"fillableFields\":3")
                    && output.contains("Source: External")),
            copies.len(),
            copy.file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            values_of(&copy),
            std::fs::read(&form).unwrap() == original,
            read_back.contains("\"value\":\"Ana Lima\""),
            record["executor"].clone(),
            record["status"].clone(),
            record["lastMessage"].as_str().is_some_and(|message| message
                .starts_with(&format!("{SAVED}\n\nFilled copy: "))
                && message.contains("\n\nReceipt: completed;")),
            reported_copy(&record).is_some_and(|reported| same_file(&reported, &copy)),
        ),
        (
            4,
            vec![
                "fill_pdf_form".to_string(),
                "inspect_pdf_form".to_string(),
                "pdf_form_result".to_string(),
            ],
            true,
            1,
            Some(COPY_NAME.to_string()),
            vec![
                ("participant_name".to_string(), "Ana Lima".to_string()),
                ("emergency_phone".to_string(), String::new()),
                ("permission_granted".to_string(), "true".to_string()),
            ],
            true,
            true,
            json!("pdf_form"),
            json!("idle"),
            true,
            true,
        ),
        "{record}"
    );
}

/// A form task's completion stands only on reading the filled copy back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_form_task_that_does_not_read_the_copy_back_does_not_complete() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let test = conversation(&brain).await;
    let (form, _) = attach_form(&test);
    mount_sse_once_match(
        &brain,
        FromPdfForm,
        call(
            "f1",
            "fill_pdf_form",
            json!({ "path": form.display().to_string(), "fields": { "participant_name": "Ana Lima" } }),
        ),
    )
    .await;
    mount_sse_once_match(&brain, FromPdfForm, result("f2", "completed", SAVED)).await;

    let id = start_form_task(&test, "Fill the form: the participant is Ana Lima.", &form).await;
    let record = ended(&test, &id).await;

    assert_eq!(
        record["lastMessage"].as_str().is_some_and(|message| {
            message.starts_with(
                "Completion could not be verified: nothing was observed after the last action.",
            ) && message.contains("Receipt: failed;")
        }),
        true,
        "{record}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeated_fill_returns_the_same_copy() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let test = conversation(&brain).await;
    let (form, _) = attach_form(&test);
    let fill = json!({
        "path": form.display().to_string(),
        "fields": { "participant_name": "Ana Lima", "emergency_phone": "555" },
    });
    mount_sse_once_match(
        &brain,
        FromPdfForm,
        call("f1", "fill_pdf_form", fill.clone()),
    )
    .await;
    mount_sse_once_match(&brain, FromPdfForm, call("f2", "fill_pdf_form", fill)).await;
    mount_read_back(&brain, "f3", "call-f2").await;
    mount_sse_once_match(&brain, FromPdfForm, result("f4", "completed", SAVED)).await;

    let id = start_form_task(
        &test,
        "Fill the form: the participant is Ana Lima, phone 555.",
        &form,
    )
    .await;
    let record = ended(&test, &id).await;

    let requests = form_requests(&brain).await;
    let first = saved_path(&requests[1], "call-f1");
    let second = saved_path(&requests[2], "call-f2");
    assert_eq!(
        (
            first.is_some(),
            first == second,
            attachments(&test).len(),
            record["lastMessage"]
                .as_str()
                .map(|message| message.matches("Filled copy: ").count()),
        ),
        (true, true, 1, Some(1)),
        "{record}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_form_task_without_values_asks_listing_the_fields() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let test = conversation(&brain).await;
    let (form, original) = attach_form(&test);
    mount_sse_once_match(
        &brain,
        FromPdfForm,
        call(
            "f1",
            "inspect_pdf_form",
            json!({ "path": form.display().to_string() }),
        ),
    )
    .await;
    mount_sse_once_match(&brain, FromPdfForm, result("f2", "needs_input", ASKED)).await;

    let id = start_form_task(&test, "Fill the attached form.", &form).await;
    let record = ended(&test, &id).await;

    let requests = form_requests(&brain).await;
    let fields = call_output(&requests[1], "call-f1").unwrap_or_default();
    assert_eq!(
        (
            // Its instructions say to ask, listing the fields, with the original intact.
            requests[0].to_string().contains(
                "List the fillable fields by name, with the options of those that have them, \
                 and say that the original PDF will stay intact."
            ),
            ["participant_name", "emergency_phone", "permission_granted"]
                .iter()
                .all(|name| fields.contains(name)),
            // The question waits for the user's answer.
            (
                record["status"].clone(),
                record["pending"][0]["title"].clone()
            ),
            attachments(&test).len(),
            std::fs::read(&form).unwrap() == original,
        ),
        (true, true, (json!("waiting"), json!(ASKED)), 0, true),
        "{record}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_form_task_knows_no_earlier_values() {
    skip_if_no_network!();
    let brain = start_mock_server().await;
    let test = conversation(&brain).await;
    let (form, _) = attach_form(&test);
    let path = form.display().to_string();
    mount_sse_once_match(
        &brain,
        FromPdfForm,
        call(
            "f1",
            "fill_pdf_form",
            json!({ "path": path, "fields": { "participant_name": "Ana Lima" } }),
        ),
    )
    .await;
    mount_read_back(&brain, "f2", "call-f1").await;
    mount_sse_once_match(&brain, FromPdfForm, result("f3", "completed", SAVED)).await;
    mount_sse_once_match(&brain, FromPdfForm, result("g1", "needs_input", ASKED)).await;

    let first = start_form_task(&test, "Fill the form: the participant is Ana Lima.", &form).await;
    ended(&test, &first).await;
    let earlier = form_requests(&brain).await.len();
    let second = start_form_task(&test, "Fill the attached form.", &form).await;
    ended(&test, &second).await;

    let requests = form_requests(&brain).await;
    let first_of_second = requests[earlier].to_string();
    assert_eq!(
        (
            earlier,
            first_of_second.contains("Fill the attached form."),
            first_of_second.contains("Ana Lima"),
        ),
        (3, true, false)
    );
}
