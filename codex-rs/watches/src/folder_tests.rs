use std::path::Path;

use codex_scheduler::CheckOutcome;
use codex_scheduler::CheckResolver;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::WatchChecks;
use crate::tests::Runs;
use crate::tests::fired;
use crate::tests::quiet;

/// Runs of a watch for new files in `folder`, as JT resolves it.
fn watching(folder: &Path) -> Runs {
    let watch = json!({ "kind": "newFiles", "folder": folder });
    Runs::of(WatchChecks.resolve(&watch).expect("a folder watch"))
}

/// Makes an empty file `name` in `folder`.
fn touch(folder: &Path, name: &str) {
    std::fs::write(folder.join(name), "").unwrap();
}

#[tokio::test]
async fn the_first_folder_check_is_a_baseline() {
    let folder = tempfile::tempdir().unwrap();
    touch(folder.path(), "report.pdf");
    touch(folder.path(), ".DS_Store");
    std::fs::create_dir(folder.path().join("Photos")).unwrap();

    let mut runs = watching(folder.path());

    // The names are noted, hidden ones left out, and nothing is raised.
    assert_eq!(
        runs.next().await,
        quiet(json!({ "names": ["Photos", "report.pdf"] }))
    );
}

#[tokio::test]
async fn new_files_fire_with_their_names() {
    let folder = tempfile::tempdir().unwrap();
    touch(folder.path(), "old.txt");
    let mut runs = watching(folder.path());
    let mut outcomes = vec![runs.next().await];

    let long = "l".repeat(200);
    for name in ["b.pdf", "a.jpg", ".partial", long.as_str()] {
        touch(folder.path(), name);
    }
    outcomes.push(runs.next().await);
    outcomes.push(runs.next().await);
    let scans: Vec<String> = (1..=10).map(|n| format!("scan-{n:02}.png")).collect();
    for scan in &scans {
        touch(folder.path(), scan);
    }
    outcomes.push(runs.next().await);

    let shown = folder.path().display();
    let cut = "l".repeat(160);
    let before_scans = vec![
        "a.jpg".to_string(),
        "b.pdf".to_string(),
        long,
        "old.txt".to_string(),
    ];
    let after_scans: Vec<String> = before_scans.iter().chain(&scans).cloned().collect();
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "names": ["old.txt"] })),
            fired(
                &format!("New files in {shown}:\n• a.jpg\n• b.pdf\n• {cut}"),
                json!({ "names": before_scans }),
            ),
            quiet(json!({ "names": before_scans })),
            fired(
                &format!(
                    "New files in {shown}:\n• scan-01.png\n• scan-02.png\n• scan-03.png\n\
                     • scan-04.png\n• scan-05.png\n• scan-06.png\n• scan-07.png\n\
                     • scan-08.png\n+2 more"
                ),
                json!({ "names": after_scans }),
            ),
        ]
    );
}

#[tokio::test]
async fn removed_files_raise_nothing() {
    let folder = tempfile::tempdir().unwrap();
    touch(folder.path(), "a.txt");
    touch(folder.path(), "b.txt");
    let mut runs = watching(folder.path());
    let mut outcomes = vec![runs.next().await];

    std::fs::remove_file(folder.path().join("a.txt")).unwrap();
    outcomes.push(runs.next().await);
    // A name that went away is not news, even when a new one comes with it.
    std::fs::remove_file(folder.path().join("b.txt")).unwrap();
    touch(folder.path(), "c.txt");
    outcomes.push(runs.next().await);

    let shown = folder.path().display();
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "names": ["a.txt", "b.txt"] })),
            quiet(json!({ "names": ["b.txt"] })),
            fired(
                &format!("New files in {shown}:\n• c.txt"),
                json!({ "names": ["c.txt"] }),
            ),
        ]
    );
}

#[tokio::test]
async fn a_missing_folder_fails_the_check() {
    let scratch = tempfile::tempdir().unwrap();
    let folder = scratch.path().join("Inbox");
    std::fs::create_dir(&folder).unwrap();
    touch(&folder, "a.txt");
    let mut runs = watching(&folder);
    let mut outcomes = vec![runs.next().await];

    std::fs::remove_dir_all(&folder).unwrap();
    outcomes.push(runs.next().await);
    // A file where the folder was.
    touch(scratch.path(), "Inbox");
    outcomes.push(runs.next().await);

    let shown = folder.display();
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "names": ["a.txt"] })),
            CheckOutcome::Failed {
                error: format!("{shown} does not exist"),
            },
            CheckOutcome::Failed {
                error: format!("{shown} is not a folder"),
            },
        ]
    );
}
