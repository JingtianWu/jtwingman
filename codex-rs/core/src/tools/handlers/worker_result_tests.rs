use pretty_assertions::assert_eq;

use super::*;

#[test]
fn a_result_states_how_the_task_ended_with_a_message() {
    assert_eq!(
        WorkerResult::parse(r#"{"state":"needs_input","message":"  Please sign in.  "}"#).ok(),
        Some(WorkerResult {
            state: WorkerState::NeedsInput,
            message: "Please sign in.".to_string(),
        })
    );
    for invalid in [
        r#"{"state":"completed","message":"   "}"#,
        r#"{"state":"accepted","message":"Started."}"#,
        r#"{"state":"failed"}"#,
        r#"{"state":"failed","message":"No.","extra":1}"#,
    ] {
        assert!(WorkerResult::parse(invalid).is_err(), "{invalid}");
    }
}

/// A briefing runs unattended: it completes with the briefing's text or fails; nobody is there
/// to hand it to.
#[test]
fn a_briefing_completes_or_fails() {
    let briefing = WorkerResultHandler::new(WorkerProfile::Briefing);
    let ToolSpec::Function(spec) = briefing.spec() else {
        panic!("a function tool");
    };
    assert_eq!(
        (
            spec.name.as_str(),
            serde_json::to_value(&spec.parameters).unwrap()["properties"]["state"]["enum"].clone(),
            WorkerResult::parse_for(
                r#"{"state":"completed","message":"Sunny in Boston."}"#,
                WorkerProfile::Briefing
            )
            .ok(),
            WorkerResult::parse_for(
                r#"{"state":"needs_input","message":"Which city?"}"#,
                WorkerProfile::Briefing
            )
            .is_err(),
            WorkerResult::parse_for(
                r#"{"state":"needs_input","message":"Please sign in."}"#,
                WorkerProfile::ComputerUse
            )
            .is_ok(),
        ),
        (
            "briefing_result",
            json!(["completed", "failed"]),
            Some(WorkerResult {
                state: WorkerState::Completed,
                message: "Sunny in Boston.".to_string(),
            }),
            true,
            true,
        )
    );
}

/// A form task asks the user for missing values, so it completes, asks or fails.
#[test]
fn a_pdf_form_task_completes_asks_or_fails() {
    let pdf_form = WorkerResultHandler::new(WorkerProfile::PdfForm);
    let ToolSpec::Function(spec) = pdf_form.spec() else {
        panic!("a function tool");
    };
    assert_eq!(
        (
            spec.name.as_str(),
            serde_json::to_value(&spec.parameters).unwrap()["properties"]["state"]["enum"].clone(),
            WorkerResult::parse_for(
                r#"{"state":"needs_input","message":"Which name goes on the form?"}"#,
                WorkerProfile::PdfForm
            )
            .ok(),
        ),
        (
            "pdf_form_result",
            json!(["completed", "needs_input", "failed"]),
            Some(WorkerResult {
                state: WorkerState::NeedsInput,
                message: "Which name goes on the form?".to_string(),
            }),
        )
    );
}
