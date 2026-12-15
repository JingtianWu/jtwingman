use codex_scheduler::CheckOutcome;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::resolve;
use crate::tests::Runs;
use crate::tests::StandInReader;
use crate::tests::URL;
use crate::tests::fired;
use crate::tests::quiet;

/// Runs a text watch of `kind` for `text` once for each page in turn, keeping its state between
/// runs as the scheduler does.
async fn runs_over(kind: &str, text: &str, pages: &[&str]) -> Vec<CheckOutcome> {
    let reader = StandInReader::default();
    let watch = json!({ "kind": kind, "url": URL, "text": text });
    let mut runs = Runs::of(resolve(&watch, reader.clone()).expect("a text watch"));
    let mut outcomes = Vec::new();
    for page in pages {
        reader.show(URL, page);
        outcomes.push(runs.next().await);
    }
    outcomes
}

#[tokio::test]
async fn the_first_text_check_is_a_baseline() {
    let page = ["Kettle. In stock, ships tomorrow."];
    let mut outcomes = Vec::new();
    for (kind, text) in [
        ("textAppears", "In stock"),
        ("textAppears", "Sold out"),
        ("textDisappears", "In stock"),
        ("textDisappears", "Sold out"),
    ] {
        outcomes.extend(runs_over(kind, text, &page).await);
    }
    // Whether or not the text is there, the first check notes it and raises nothing.
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "present": true })),
            quiet(json!({ "present": false })),
            quiet(json!({ "present": true })),
            quiet(json!({ "present": false })),
        ]
    );
}

#[tokio::test]
async fn text_appearing_fires_once_on_the_transition() {
    let outcomes = runs_over(
        "textAppears",
        "In stock",
        &[
            "Sold out",
            "Sold out",
            "Kettle: now IN\n   STOCK!",
            "In stock",
            "Sold out",
            "In stock",
        ],
    )
    .await;
    let appeared = format!("\"In stock\" appeared on {URL}");
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "present": false })),
            quiet(json!({ "present": false })),
            fired(&appeared, json!({ "present": true })),
            quiet(json!({ "present": true })),
            quiet(json!({ "present": false })),
            fired(&appeared, json!({ "present": true })),
        ]
    );
}

#[tokio::test]
async fn text_disappearing_fires_once_on_the_transition() {
    let outcomes = runs_over(
        "textDisappears",
        "Sold out",
        &[
            "Sold out",
            "SOLD \t OUT",
            "In stock",
            "In stock",
            "Sold out",
            "In stock",
        ],
    )
    .await;
    let disappeared = format!("\"Sold out\" disappeared from {URL}");
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "present": true })),
            quiet(json!({ "present": true })),
            fired(&disappeared, json!({ "present": false })),
            quiet(json!({ "present": false })),
            quiet(json!({ "present": true })),
            fired(&disappeared, json!({ "present": false })),
        ]
    );
}
