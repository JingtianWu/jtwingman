use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn apps_are_known_by_name_or_bundle_id() {
    let classes = |app: &str| {
        (
            is_browser(app),
            runs_what_is_typed(app),
            reaches_beyond_itself(app),
        )
    };
    assert_eq!(
        [
            classes("Terminal"),
            classes("com.googlecode.iterm2"),
            classes("Visual Studio Code"),
            classes("com.jetbrains.intellij"),
            classes("Finder"),
            classes("System Settings.app"),
            classes("Google Chrome"),
            classes("com.google.Chrome.canary"),
            classes("/Applications/Safari.app"),
            classes("com.microsoft.edgemac.Beta"),
            classes("net.imput.helium"),
            classes("Notes"),
        ],
        [
            (false, true, true),
            (false, true, true),
            (false, true, false),
            (false, true, false),
            (false, false, true),
            (false, false, true),
            (true, false, false),
            (true, false, false),
            (true, false, false),
            (true, false, false),
            (true, false, false),
            (false, false, false),
        ]
    );
    let notes = json!({"pid": 42, "name": "Notes", "bundle_id": "com.apple.Notes"});
    assert_eq!(
        [
            is_app(&notes, "Notes"),
            is_app(&notes, "com.apple.notes"),
            is_app(&notes, "Notes.app"),
            is_app(&notes, "Mail"),
        ],
        [true, true, true, false]
    );
}

#[test]
fn the_approval_warns_for_apps_that_reach_beyond_themselves() {
    assert_eq!(
        [
            approval_question("Codex", "Notes", "com.apple.Notes", "Sum column B"),
            approval_question(
                "Claude Code",
                "Terminal",
                "com.apple.Terminal",
                "Run the tests"
            ),
        ],
        [
            "Codex asks JT to operate Notes for this task: \"Sum column B\". Allow Codex's tasks \
             to use Notes?"
                .to_string(),
            "Claude Code asks JT to operate Terminal for this task: \"Run the tests\". Allow \
             Claude Code's tasks to use Terminal? Warning: Terminal reaches beyond one app; \
             approving lets these tasks act on your files, settings or anything a command can \
             do. JT will not type or press keys in it."
                .to_string(),
        ]
    );
}

#[test]
fn an_approval_holds_for_its_coding_agent_only_and_a_scope_for_its_task() {
    approve("dlg_scope_caller", "Notes");
    enter("thread-scoped", "Notes");

    assert_eq!(
        (
            approved("dlg_scope_caller", "notes"),
            approved("dlg_scope_caller", "Mail"),
            approved("dlg_scope_other", "Notes"),
            app_of("thread-scoped"),
        ),
        (true, false, false, Some("Notes".to_string()))
    );
    leave("thread-scoped");
    assert_eq!(app_of("thread-scoped"), None);
}

#[test]
fn renamed_apps_keep_the_warning_of_their_resolved_identity() {
    let question = approval_question(
        "Codex",
        "My console",
        "com.apple.Terminal",
        "Inspect the output",
    );
    assert!(question.contains("Warning: My console reaches beyond one app"));
    assert!(question.contains("will not type or press keys"));
}

#[tokio::test]
async fn concurrent_tasks_share_one_app_approval_for_their_caller() {
    let approval = approval_lock("concurrent-caller", "com.apple.Notes");
    let first = approval.lock().await;
    let waiting = approval_lock("concurrent-caller", "com.apple.notes");
    assert!(waiting.try_lock().is_err());
    assert!(
        approval_lock("another-caller", "com.apple.Notes")
            .try_lock()
            .is_ok()
    );
    assert!(
        approval_lock("concurrent-caller", "com.apple.Mail")
            .try_lock()
            .is_ok()
    );
    approve("concurrent-caller", "com.apple.Notes");
    drop(first);
    let _next = waiting.lock().await;
    assert!(approved("concurrent-caller", "com.apple.notes"));
}

#[test]
fn an_app_named_by_name_or_bundle_id_resolves_to_the_drivers_bundle_id() {
    let apps = json!({ "apps": [
        { "pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes" },
        { "pid": 20, "name": "Mail", "bundle_id": "com.apple.mail" },
    ] });
    assert_eq!(
        [
            bundle_id_of(&apps, "Notes"),
            bundle_id_of(&apps, "/Applications/Notes.app"),
            bundle_id_of(&apps, "COM.APPLE.MAIL"),
            bundle_id_of(&apps, "Pages"),
            bundle_id_of(&json!({}), "Notes"),
        ],
        [
            Some("com.apple.Notes".to_string()),
            Some("com.apple.Notes".to_string()),
            Some("com.apple.mail".to_string()),
            None,
            None,
        ]
    );
}

#[test]
fn jt_is_recognised_by_bundle_id_pid_and_name() {
    let given = JtApp::new(Some("com.jtwingman.jt".to_string()), Some(4242));
    let dev = JtApp::new(Some(" com.example.jt-dev ".to_string()), /*pid*/ None);
    let fallback = JtApp::new(/*bundle_id*/ None, /*pid*/ None);
    let records = [
        json!({"pid": 4242, "name": "HUD"}),
        json!({"pid": 7, "name": "Wingman", "bundle_id": "com.jtwingman.jt"}),
        json!({"pid": 8, "name": "JT Dev", "bundle_id": "com.example.jt-dev"}),
        json!({"pid": 42, "name": "Notes", "bundle_id": "com.apple.Notes"}),
    ];
    let names = [
        "JT",
        "/Applications/JT.app",
        "COM.JTWINGMAN.JT",
        "com.example.jt-dev",
        "Notes",
    ];
    let recognised = |jt: &JtApp| {
        (
            records
                .iter()
                .map(|record| jt.is_record(record))
                .collect::<Vec<_>>(),
            names
                .iter()
                .map(|name| jt.is_named(name))
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        [recognised(&given), recognised(&dev), recognised(&fallback)],
        [
            (
                vec![true, true, false, false],
                vec![true, true, true, false, false]
            ),
            (
                vec![false, false, true, false],
                vec![true, true, false, true, false]
            ),
            (
                vec![false, true, false, false],
                vec![true, true, true, false, false]
            ),
        ]
    );
}
