use pretty_assertions::assert_eq;

use super::*;

fn record(instruction: &str) -> DelegationRecord {
    DelegationRecord::new(
        "codex",
        PathBuf::from("/work"),
        instruction.to_string(),
        Strategy::Plan,
    )
}

#[test]
fn a_record_survives_a_save_and_load() {
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().join("delegations"));
    let mut saved = record("Fix the build");
    saved.call_id = Some("delegate_call".to_string());
    saved.call_arguments = Some(r#"{"instruction":"Fix the build","strategy":"plan"}"#.to_string());
    saved.pending.push(PendingInteraction {
        id: "1".to_string(),
        tool_call_id: "call-1".to_string(),
        title: Some("Run the tests".to_string()),
        options: vec![InteractionOption {
            id: "allow".to_string(),
            name: "Allow".to_string(),
            kind: "allow_once".to_string(),
        }],
        note: None,
        draft: None,
    });
    store.save(&saved).expect("save");
    assert_eq!(store.load(&saved.id).expect("load"), Some(saved.clone()));
    assert!(saved.id.starts_with("dlg_"));
}

#[cfg(unix)]
#[test]
fn records_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().join("delegations"));
    let saved = record("Fix the build");
    store.save(&saved).expect("save");
    let mode = |path: &Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(
        (
            mode(&folder.path().join("delegations")),
            mode(
                &folder
                    .path()
                    .join("delegations")
                    .join(format!("{}.json", saved.id))
            ),
        ),
        (0o700, 0o600)
    );
}

#[test]
fn records_list_newest_first_and_skip_what_they_cannot_read() {
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().to_path_buf());
    let mut older = record("First");
    older.updated_at = 1;
    let mut newer = record("Second");
    newer.updated_at = 2;
    store.save(&older).expect("save");
    store.save(&newer).expect("save");
    std::fs::write(folder.path().join("broken.json"), "{").expect("write");
    let listed: Vec<String> = store
        .list()
        .expect("list")
        .into_iter()
        .map(|record| record.instruction)
        .collect();
    assert_eq!(listed, vec!["Second".to_string(), "First".to_string()]);
}

#[test]
fn records_updated_together_list_by_id_newest_first() {
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().join("delegations"));
    let tied = ["dlg_a", "dlg_c", "dlg_b"].map(|id| DelegationRecord {
        id: id.to_string(),
        updated_at: 1_700_000_000_000,
        ..record(id)
    });
    for record in &tied {
        store.save(record).expect("save");
    }

    let listed = store.list().expect("list");

    assert_eq!(
        listed
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>(),
        vec!["dlg_c", "dlg_b", "dlg_a"]
    );
}

#[test]
fn ids_that_could_leave_the_folder_are_refused() {
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().to_path_buf());
    let mut escaping = record("Escape");
    escaping.id = "../outside".to_string();
    assert!(store.save(&escaping).is_err());
    assert_eq!(store.load("../outside").expect("load"), None);
    assert_eq!(
        DelegationStore::new(folder.path().join("missing"))
            .list()
            .expect("list"),
        Vec::new()
    );
}

#[test]
fn records_from_before_call_tracking_still_load() {
    let expected = record("Earlier work");
    let mut stored = serde_json::to_value(&expected).expect("record");
    let fields = stored.as_object_mut().expect("record fields");
    fields.remove("callId");
    fields.remove("callArguments");
    fields.remove("holder");
    fields.remove("resumeObservationRequired");
    assert_eq!(
        serde_json::from_value::<DelegationRecord>(stored).expect("old record"),
        expected
    );
}

#[test]
fn a_task_keeps_its_parent_and_an_earlier_record_has_none() {
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().join("delegations"));
    let mut child = record("Sum column B");
    child.parent_id = Some("dlg_parent".to_string());
    store.save(&child).expect("save");
    // A record written before tasks had parents.
    let earlier = record("Fix the build");
    let mut json = serde_json::to_value(&earlier).expect("json");
    json.as_object_mut().expect("object").remove("parentId");
    std::fs::write(
        folder
            .path()
            .join(format!("delegations/{}.json", earlier.id)),
        json.to_string(),
    )
    .expect("write");

    assert_eq!(
        (
            store.load(&child.id).expect("load"),
            store.load(&earlier.id).expect("load"),
        ),
        (Some(child.clone()), Some(earlier))
    );
}

#[test]
fn a_goal_is_kept_as_codex_names_it_and_an_earlier_record_has_none() {
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().join("delegations"));
    let mut saved = record("Keep trying for a table");
    saved.strategy = Strategy::Goal;
    saved.goal = Some(GoalRecord {
        status: GoalStatus::BudgetLimited,
        token_budget: Some(5_000),
        tokens_used: 5_200,
        time_used_seconds: 12,
        created_at: 1_710_000_000_000,
        updated_at: 1_710_000_012_000,
    });
    store.save(&saved).expect("save");
    let earlier = record("Fix the build");
    let stored = serde_json::to_value(&earlier).expect("record");

    assert_eq!(
        (
            serde_json::to_value(saved.goal).expect("goal"),
            store.load(&saved.id).expect("load"),
            stored.get("goal").is_none(),
            serde_json::from_value::<DelegationRecord>(stored)
                .expect("earlier record")
                .goal,
        ),
        (
            serde_json::json!({
                "status": "budgetLimited",
                "tokenBudget": 5_000,
                "tokensUsed": 5_200,
                "timeUsedSeconds": 12,
                "createdAt": 1_710_000_000_000_i64,
                "updatedAt": 1_710_000_012_000_i64,
            }),
            Some(saved.clone()),
            true,
            None,
        )
    );
}

/// SHA-256, in hex, of `text`.
fn sha256(text: &str) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(text.as_bytes()))
}

/// The time JT received the requests below.
const RECEIVED: i64 = 1_700_000_000_000;

/// A background agent's request to approve `draft`, with `hash` and `expires_at`.
fn asking(draft: serde_json::Value, hash: &str, expires_at: i64) -> serde_json::Value {
    serde_json::json!({
        "authorization_class": "protected_action",
        "message": "Send this reply to Ana?",
        "draft": draft,
        "draft_hash": hash,
        "expires_at": expires_at,
    })
}

#[test]
fn a_permission_request_with_a_draft_keeps_it_whole() {
    let body = format!(
        "Dear Ana,\n\n{}\nSee you at 6.\n",
        "Thanks for the notes. ".repeat(150)
    );
    let draft = serde_json::json!({
        "kind": "message",
        "target": "ana@example.com",
        "fields": [
            { "name": "subject", "value": "Re: notes" },
            { "name": "body", "value": body },
        ],
    });
    let hash = sha256(&format!(
        "{{\"authorization_class\":\"protected_action\",\"draft\":{{\"fields\":[{{\"name\":\
         \"subject\",\"value\":\"Re: notes\"}},{{\"name\":\"body\",\"value\":{}}}],\"kind\":\
         \"message\",\"target\":\"ana@example.com\"}},\"message\":\"Send this reply to Ana?\"}}",
        serde_json::to_string(&body).expect("json")
    ));
    let draft = crate::record_updates::pending_draft(
        crate::COMPUTER_USE_EXECUTOR_ID,
        &asking(draft, &hash, RECEIVED + 60_000),
        RECEIVED,
    );
    let folder = tempfile::tempdir().expect("dir");
    let store = DelegationStore::new(folder.path().join("delegations"));
    let mut saved = record("Reply to Ana");
    saved.pending.push(PendingInteraction {
        id: "1".to_string(),
        tool_call_id: "confirm-1".to_string(),
        title: Some("Send this reply to Ana?".to_string()),
        options: Vec::new(),
        note: None,
        draft: draft.clone().ok().flatten(),
    });
    store.save(&saved).expect("save");

    assert_eq!(
        (
            draft,
            store
                .load(&saved.id)
                .expect("load")
                .map(|record| record.pending),
        ),
        (
            Ok(Some(PendingDraft {
                kind: "message".to_string(),
                target: "ana@example.com".to_string(),
                fields: vec![
                    DraftField {
                        name: "subject".to_string(),
                        value: "Re: notes".to_string(),
                    },
                    DraftField {
                        name: "body".to_string(),
                        value: body,
                    },
                ],
                hash,
                expires_at: RECEIVED + 60_000,
            })),
            Some(saved.pending),
        )
    );
}

/// The draft below and JT's hash of its request.
fn ana_draft() -> (serde_json::Value, String) {
    (
        serde_json::json!({
            "kind": "message",
            "target": "Ana",
            "fields": [{ "name": "body", "value": "See you at 6." }],
        }),
        sha256(
            "{\"authorization_class\":\"protected_action\",\"draft\":{\"fields\":[{\"name\":\"body\",\
             \"value\":\"See you at 6.\"}],\"kind\":\"message\",\"target\":\"Ana\"},\"message\":\
             \"Send this reply to Ana?\"}",
        ),
    )
}

#[test]
fn only_jts_own_agents_drafts_are_kept() {
    let (draft, hash) = ana_draft();
    let raw_input = asking(draft, &hash, RECEIVED + 60_000);

    let kept = [
        crate::COMPUTER_USE_EXECUTOR_ID,
        crate::BROWSER_USE_EXECUTOR_ID,
        crate::CODEX_EXECUTOR_ID,
        crate::CLAUDE_CODE_EXECUTOR_ID,
        crate::GEMINI_CLI_EXECUTOR_ID,
    ]
    .map(|executor| {
        crate::record_updates::pending_draft(executor, &raw_input, RECEIVED)
            .map(|draft| draft.is_some())
    });

    // A coding agent's tool input is its own: whatever it carries, the request is a plain one.
    assert_eq!(kept, [Ok(true), Ok(true), Ok(false), Ok(false), Ok(false)]);
}

#[test]
fn jt_holds_a_draft_to_its_own_hash_and_a_review_of_at_most_30_minutes() {
    let (draft, hash) = ana_draft();
    let read = |hash: &str, expires_at: i64| {
        crate::record_updates::pending_draft(
            crate::COMPUTER_USE_EXECUTOR_ID,
            &asking(draft.clone(), hash, expires_at),
            RECEIVED,
        )
        .map(|draft| draft.map(|draft| (draft.hash, draft.expires_at)))
    };
    let half_hour = 30 * 60 * 1000;

    assert_eq!(
        [
            read(&hash, RECEIVED + 60_000),
            // Upper-case hex is the same hash.
            read(&hash.to_uppercase(), RECEIVED + 60_000),
            // A review that would never end lasts 30 minutes from when JT received it.
            read(&hash, 4_102_444_800_000),
            // Another hash binds another text than the one shown.
            read(&"ab".repeat(32), RECEIVED + 60_000),
        ],
        [
            Ok(Some((hash.clone(), RECEIVED + 60_000))),
            Ok(Some((hash.clone(), RECEIVED + 60_000))),
            Ok(Some((hash.clone(), RECEIVED + half_hour))),
            Err("the draft's hash is not JT's hash of it"),
        ]
    );
}

#[test]
fn an_incomplete_draft_is_refused_not_made_a_plain_request() {
    let (draft, hash) = ana_draft();
    let without = |key: &str| {
        let mut raw_input = asking(draft.clone(), &hash, RECEIVED + 60_000);
        raw_input.as_object_mut().expect("object").remove(key);
        raw_input
    };
    let mut no_value = asking(draft.clone(), &hash, RECEIVED + 60_000);
    no_value["draft"]["fields"][0]["value"] = serde_json::json!(6);
    let mut no_target = asking(draft.clone(), &hash, RECEIVED + 60_000);
    no_target["draft"]
        .as_object_mut()
        .expect("object")
        .remove("target");
    let read = |raw_input: &serde_json::Value| {
        crate::record_updates::pending_draft(crate::COMPUTER_USE_EXECUTOR_ID, raw_input, RECEIVED)
            .map(|draft| draft.is_some())
    };
    let incomplete = Err("the draft is incomplete");

    assert_eq!(
        [
            read(&serde_json::json!({ "command": ["cargo", "test"] })),
            read(&without("draft_hash")),
            read(&without("expires_at")),
            read(&without("message")),
            read(&without("authorization_class")),
            read(&no_value),
            read(&no_target),
        ],
        [
            Ok(false),
            incomplete,
            incomplete,
            incomplete,
            incomplete,
            incomplete,
            incomplete,
        ]
    );
}

/// A review has expired from its expiry's very millisecond on, for every check that asks.
#[test]
fn a_review_expires_at_its_expiry() {
    let expires_at = 1_800_000_000_000;
    assert_eq!(
        [
            review_expired(expires_at, expires_at - 1),
            review_expired(expires_at, expires_at),
            review_expired(expires_at, expires_at + 1),
        ],
        [false, true, true]
    );
}
