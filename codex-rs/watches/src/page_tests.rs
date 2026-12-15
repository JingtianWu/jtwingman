use codex_scheduler::CheckOutcome;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::resolve;
use crate::tests::Runs;
use crate::tests::StandInReader;
use crate::tests::URL;
use crate::tests::quiet;

/// Runs a page watch once for each page in turn, keeping its state between runs as the
/// scheduler does; what each run raised, if anything.
async fn alerts_over(pages: &[String]) -> Vec<Option<String>> {
    let reader = StandInReader::default();
    let watch = json!({ "kind": "pageChange", "url": URL });
    let mut runs = Runs::of(resolve(&watch, reader.clone()).expect("a page watch"));
    let mut alerts = Vec::new();
    for page in pages {
        reader.show(URL, page);
        alerts.push(match runs.next().await {
            CheckOutcome::Evaluated {
                fire: true,
                message: Some(message),
                ..
            } => Some(message),
            CheckOutcome::Evaluated {
                fire: false,
                message: None,
                ..
            } => None,
            outcome => panic!("not a page check's outcome: {outcome:?}"),
        });
    }
    alerts
}

fn pages(pages: &[&str]) -> Vec<String> {
    pages.iter().map(ToString::to_string).collect()
}

#[tokio::test]
async fn the_first_page_check_is_a_baseline() {
    let reader = StandInReader::default();
    reader.show(URL, "Jobs\n  Siemens · Werkstudent AI ·   3 minutes ago\n");
    let watch = json!({ "kind": "pageChange", "url": URL });
    let mut runs = Runs::of(resolve(&watch, reader).expect("a page watch"));

    // The page is saved (its SHA-256, the same with relative times blanked, its lines) and
    // nothing is raised; the same page again is no news.
    let saved = quiet(json!({
        "hash": "3ac6a5e5fb6c19ef426caca2e5a7d2a0bef86147cf777ec24c1157359d717a43",
        "timelessHash": "114d0db9dc83d57aeb43d5206ecfa78e5bdca286cc5baa32942806a0b4c9d097",
        "lines": ["Jobs", "Siemens · Werkstudent AI · 3 minutes ago"],
    }));
    assert_eq!(
        vec![runs.next().await, runs.next().await],
        vec![saved.clone(), saved]
    );
}

#[tokio::test]
async fn a_changed_page_fires_with_its_new_updated_and_removed_lines() {
    let alerts = alerts_over(&pages(&[
        "AI jobs in Munich\nSiemens · Werkstudent AI · 2 openings\nBCG · Intern",
        "AI jobs in Munich\nSAP · Working Student AI Engineer\nSiemens · Werkstudent AI · 3 openings\nBCG · Intern",
        "AI jobs in Munich\nSAP · Working Student AI Engineer\nSiemens · Werkstudent AI · 3 openings\nBCG · Intern",
        "AI jobs in Munich\nSiemens · Werkstudent AI · 3 openings\nBCG · Intern",
        "Headphones\nPrice: $399.99\nOnly 3 left",
        "Headphones\nPrice: $279.99\nOnly 3 left",
    ]))
    .await;
    assert_eq!(
        alerts,
        vec![
            None,
            Some(format!(
                "Changed at {URL}\nNew:\n• SAP · Working Student AI Engineer\n\
                 Updated:\n• Siemens · Werkstudent AI · 3 openings"
            )),
            None,
            Some(format!(
                "Changed at {URL}\nRemoved:\n• SAP · Working Student AI Engineer"
            )),
            Some(format!(
                "Changed at {URL}\nNew:\n• Headphones\n• Price: $399.99\n• Only 3 left\n\
                 Removed:\n• AI jobs in Munich\n• Siemens · Werkstudent AI · 3 openings\n\
                 • BCG · Intern"
            )),
            Some(format!("Changed at {URL}\nUpdated:\n• Price: $279.99")),
        ]
    );
}

#[tokio::test]
async fn a_change_only_in_relative_times_stays_quiet() {
    let alerts = alerts_over(&pages(&[
        "Jobs\nSiemens · Werkstudent AI · 3 minutes ago",
        "Jobs\nSiemens · Werkstudent AI · 58 minutes ago",
        "Jobs\nSiemens · Werkstudent AI · 1 hour ago",
        "Jobs\nSAP · Working Student AI\nSiemens · Werkstudent AI · 2 hours ago",
    ]))
    .await;
    assert_eq!(
        alerts,
        vec![
            None,
            None,
            None,
            Some(format!(
                "Changed at {URL}\nNew:\n• SAP · Working Student AI"
            )),
        ]
    );
}

#[tokio::test]
async fn a_change_past_the_saved_lines_quotes_the_page() {
    // A change past a line's first 300 characters.
    let long = "x".repeat(300);
    let alerts = alerts_over(&[
        format!("Terms\n{long} version 1"),
        format!("Terms\n{long} version 2"),
    ])
    .await;
    assert_eq!(
        alerts,
        vec![
            None,
            Some(format!("Changed at {URL}: Terms {}", "x".repeat(234))),
        ]
    );

    // A change past the page's first 2000 lines.
    let rows: Vec<String> = (0..2000).map(|row| format!("Row {row}")).collect();
    let many = rows.join("\n");
    let alerts = alerts_over(&[
        format!("{many}\nLast row: open"),
        format!("{many}\nLast row: closed"),
    ])
    .await;
    let start: String = rows.join(" ").chars().take(240).collect();
    assert_eq!(
        alerts,
        vec![None, Some(format!("Changed at {URL}: {start}"))]
    );
}
