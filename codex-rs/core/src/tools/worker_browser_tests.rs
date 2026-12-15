use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn a_task_gets_only_the_actions_it_needs() {
    let own = BTreeMap::from([("t1".to_string(), "t1".to_string())]);
    let refused = |arguments: Value| refusal(&arguments, /*users_chrome*/ false, &own);
    assert_eq!(
        [
            refused(json!({ "action": "focus", "targetId": "t1" })),
            refused(json!({ "action": "importprofile" })),
            refused(json!({ "action": "upload", "targetId": "t1" })),
            refused(json!({ "action": "act", "targetId": "t1", "kind": "evaluate" })),
            refused(json!({
                "action": "act",
                "request": {
                    "kind": "batch",
                    "targetId": "t1",
                    "actions": [{ "kind": "click" }, { "kind": "clickCoords" }],
                },
            })),
            refused(json!({ "action": "open", "url": "https://example.com" })),
            refused(json!({ "action": "tabs" })),
            refused(json!({ "action": "act", "request": { "kind": "click", "targetId": "t1" } })),
        ],
        [
            Some("A browser task cannot use action=focus.".to_string()),
            Some("A browser task cannot use action=importprofile.".to_string()),
            Some("A browser task cannot use action=upload.".to_string()),
            Some("A browser task cannot use act kind=evaluate.".to_string()),
            Some("A browser task cannot use act kind=clickCoords.".to_string()),
            None,
            None,
            None,
        ]
    );
}

#[test]
fn a_task_works_only_in_tabs_it_opened() {
    let own = BTreeMap::from([
        ("t1".to_string(), "t1".to_string()),
        ("research".to_string(), "t1".to_string()),
    ]);
    let not_own = Some(
        "A browser task works only in tabs it opened: open one with action=open and pass its \
         targetId."
            .to_string(),
    );
    for users_chrome in [false, true] {
        let profile = users_chrome.then_some("user");
        let call = |mut arguments: Value| {
            if let Some(profile) = profile {
                arguments["profile"] = json!(profile);
            }
            refusal(&arguments, users_chrome, &own)
        };
        assert_eq!(
            [
                call(json!({ "action": "snapshot", "targetId": "research" })),
                call(json!({ "action": "snapshot" })),
                call(json!({ "action": "close", "targetId": "users-tab" })),
                call(json!({ "action": "navigate", "targetId": "t1", "url": "https://a.b" })),
            ],
            [None, not_own.clone(), not_own.clone(), None],
            "users_chrome: {users_chrome}"
        );
    }
}

#[test]
fn the_users_chrome_only_when_the_task_was_given_it() {
    let own = BTreeMap::new();
    assert_eq!(
        [
            refusal(&json!({ "action": "tabs", "profile": "user" }), false, &own),
            refusal(
                &json!({ "action": "tabs", "profile": "chrome-live" }),
                false,
                &own
            ),
            refusal(&json!({ "action": "tabs", "profile": "jt" }), false, &own),
            refusal(&json!({ "action": "tabs" }), true, &own),
            refusal(&json!({ "action": "tabs", "profile": "user" }), true, &own),
        ],
        [
            Some(
                "This task works in JT's own Chrome, not the user's: pass profile=\"jt\"."
                    .to_string()
            ),
            Some(
                "This task works in JT's own Chrome, not the user's: pass profile=\"jt\"."
                    .to_string()
            ),
            None,
            Some("This task works in the user's own Chrome: pass profile=\"user\".".to_string()),
            None,
        ]
    );
}

#[test]
fn an_opened_tab_is_known_by_each_of_its_names() {
    let opened = CallToolResult {
        content: vec![json!({
            "type": "text",
            "text": json!({
                "targetId": "chrome-mcp:7",
                "suggestedTargetId": "research",
                "tabId": "t3",
                "label": "research",
            })
            .to_string(),
        })],
        structured_content: None,
        is_error: Some(false),
        meta: None,
    };
    assert_eq!(
        (
            opened_tab(&json!({ "action": "open" }), &opened),
            opened_tab(&json!({ "action": "tabs" }), &opened),
        ),
        (
            ["chrome-mcp:7", "research", "t3", "research"]
                .map(|alias| (alias.to_string(), "chrome-mcp:7".to_string()))
                .into_iter()
                .collect(),
            BTreeMap::new(),
        )
    );
}

#[test]
fn tab_checks_follow_the_services_target_selection() {
    let own = BTreeMap::from([("t1".to_string(), "t1".to_string())]);
    for arguments in [
        json!({ "action": "act", "targetId": "t1", "request": {
            "kind": "click", "ref": "e1", "targetId": "users-tab"
        }}),
        json!({ "action": "close", "request": { "targetId": "t1" } }),
        json!({ "action": "act", "targetId": "t1", "request": {
            "kind": "close", "targetId": null
        }}),
    ] {
        assert!(
            refusal(&arguments, /*users_chrome*/ false, &own).is_some(),
            "{arguments}"
        );
    }
}

#[test]
fn blocked_kinds_are_checked_at_every_batch_depth_and_after_trimming() {
    let own = BTreeMap::from([("t1".to_string(), "t1".to_string())]);
    for request in [
        json!({ "kind": " evaluate ", "fn": "() => document.title" }),
        json!({ "kind": "batch", "actions": [{ "kind": "batch", "actions": [
            { "kind": "evaluate", "fn": "() => document.title" }
        ]}] }),
    ] {
        let arguments = json!({ "action": "act", "targetId": "t1", "request": request });
        assert!(
            refusal(&arguments, /*users_chrome*/ false, &own).is_some(),
            "{arguments}"
        );
    }
}

#[test]
fn after_an_approved_draft_only_its_text_is_filled() {
    let approved_at = 1_800_000_000_000;
    let draft = ApprovedDraft {
        values: vec![
            "Ana Lima".to_string(),
            "2".to_string(),
            "Window seat, please.".to_string(),
        ],
        expires_at: approved_at + 30 * 60 * 1000,
    };
    let now = approved_at + 60_000;
    let refused = |arguments: Value| draft_refusal(&arguments, Some(&draft), now);
    let not_approved = Some(NOT_THE_APPROVED_DRAFT.to_string());

    assert_eq!(
        [
            refused(json!({
                "action": "act", "targetId": "t1", "kind": "type", "ref": "e1", "text": "Ana Lima",
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "insertText", "targetId": "t1", "text": "Window seat, please.\n" },
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "fill", "targetId": "t1", "fields": [
                    { "ref": "e1", "type": "textbox", "value": "Ana Lima" },
                    { "ref": "e2", "type": "spinbutton", "value": 2 },
                    { "ref": "e3", "type": "checkbox", "value": true },
                ] },
            })),
            refused(json!({ "action": "act", "targetId": "t1", "kind": "click", "ref": "e9" })),
            // Another text, in any act, a batch's included.
            refused(json!({
                "action": "act", "targetId": "t1", "kind": "type", "ref": "e1", "text": "Ana L.",
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "fill", "targetId": "t1", "fields": [
                    { "ref": "e1", "type": "textbox", "value": "Ana Lima" },
                    { "ref": "e2", "type": "spinbutton", "value": 3 },
                ] },
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "batch", "targetId": "t1", "actions": [
                    { "kind": "type", "ref": "e1", "text": "Ana Lima" },
                    { "kind": "insertText", "text": "Aisle seat." },
                ] },
            })),
        ],
        [
            None,
            None,
            None,
            None,
            not_approved.clone(),
            not_approved.clone(),
            not_approved,
        ]
    );
    // Without an approval that holds, the task types as before.
    let other = json!({ "action": "act", "targetId": "t1", "kind": "type", "text": "Ana L." });
    assert_eq!(
        [
            draft_refusal(&other, None, now),
            draft_refusal(&other, Some(&draft), draft.expires_at),
        ],
        [None, None]
    );
}

#[test]
fn the_draft_check_reads_the_act_the_browser_builds_from_both_shapes() {
    let approved_at = 1_800_000_000_000;
    let draft = ApprovedDraft {
        values: vec!["See you at 6".to_string()],
        expires_at: approved_at + 30 * 60 * 1000,
    };
    let now = approved_at + 60_000;
    let refused = |arguments: Value| draft_refusal(&arguments, Some(&draft), now);
    let not_approved = Some(NOT_THE_APPROVED_DRAFT.to_string());

    assert_eq!(
        [
            // The browser copies top-level text and fields into a nested request that lacks them.
            refused(json!({
                "action": "act",
                "targetId": "t1",
                "request": { "kind": "type", "ref": "e12", "submit": true },
                "text": "See you at 7, bring the documents",
            })),
            refused(json!({
                "action": "act",
                "targetId": "t1",
                "request": { "kind": "fill" },
                "fields": [{ "ref": "e12", "type": "textbox", "value": "See you at 7" }],
            })),
            refused(json!({
                "action": "act",
                "targetId": "t1",
                "request": { "kind": "type", "ref": "e12", "submit": true },
                "text": "See you at 6",
            })),
            // The nested request's own text is what the browser types.
            refused(json!({
                "action": "act",
                "targetId": "t1",
                "request": { "kind": "type", "ref": "e12", "text": "See you at 6" },
                "text": "See you at 7",
            })),
            // With different kinds, only the tab crosses: this act is a click.
            refused(json!({
                "action": "act",
                "targetId": "t1",
                "kind": "type",
                "text": "See you at 7",
                "request": { "kind": "click", "ref": "e3" },
            })),
        ],
        [not_approved.clone(), not_approved, None, None, None]
    );
}

/// While a draft's approval holds, a prompt dialog's answer and a select's options are the
/// draft's text too, and nothing is pasted.
#[test]
fn after_an_approved_draft_prompts_selects_and_pastes_are_held_to_it() {
    let approved_at = 1_800_000_000_000;
    let draft = ApprovedDraft {
        values: vec!["Ana Lima".to_string(), "Window".to_string()],
        expires_at: approved_at + 30 * 60 * 1000,
    };
    let now = approved_at + 60_000;
    let refused = |arguments: Value| draft_refusal(&arguments, Some(&draft), now);
    let not_approved = Some(NOT_THE_APPROVED_DRAFT.to_string());
    let pasted = Some(PASTE_UNDER_A_DRAFT.to_string());

    assert_eq!(
        [
            refused(json!({
                "action": "dialog", "targetId": "t1", "accept": true, "promptText": "Ana Lima",
            })),
            refused(json!({
                "action": "dialog", "targetId": "t1", "accept": true, "promptText": "Bob",
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "select", "targetId": "t1", "ref": "e4", "values": ["Window"] },
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "select", "targetId": "t1", "ref": "e4", "values": ["Aisle"] },
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "press", "targetId": "t1", "key": "Meta+v" },
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "batch", "targetId": "t1", "actions": [
                    { "kind": "click", "ref": "e1" },
                    { "kind": "press", "key": "ControlOrMeta+V" },
                ] },
            })),
            refused(json!({
                "action": "act",
                "request": { "kind": "press", "targetId": "t1", "key": "Enter" },
            })),
        ],
        [
            None,
            not_approved.clone(),
            None,
            not_approved,
            pasted.clone(),
            pasted,
            None,
        ]
    );
}
