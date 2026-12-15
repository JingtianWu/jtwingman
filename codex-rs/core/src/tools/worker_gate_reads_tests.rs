use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::tools::worker_gate::Gate;
use crate::tools::worker_gate::check_scoped_call;

#[test]
fn a_reindexed_menu_replaces_a_changed_rows_old_index() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    remember_read(
        "a-reindexed-menu-replaces-a-changed-rows-old-index",
        "a-reindexed-menu-replaces-a-changed-rows-old-index",
        &json!({
            "snapshot_id": "s0000a707",
            "tree_markdown": "- [1] AXButton \"Close\"\n- [2] AXButton \"Save\" [enabled=false]\n- [3] AXMenuBarItem \"Edit\"",
        }),
    );
    // Close disappeared, Save changed and moved to 1, and Edit moved to 2. The driver lists
    // Save only at its new index; its old classification must not overwrite the moved menu.
    remember_read(
        "a-reindexed-menu-replaces-a-changed-rows-old-index",
        "a-reindexed-menu-replaces-a-changed-rows-old-index",
        &json!({
            "snapshot_id": "s0000a708",
            "since": "s0000a707",
            "tree_diff": "since s0000a707: 0 added, 1 changed, 1 removed.\n~ [1] AXButton \"Save\" [enabled=true]\n- [1] AXButton \"Close\"\nreindexed: [3-3] -> [2-2]",
        }),
    );
    assert_eq!(
        [1, 2].map(|row| check_scoped_call(
            "a-reindexed-menu-replaces-a-changed-rows-old-index",
            "Terminal",
            "click",
            &json!({"pid": 30, "element_token": format!("s0000a708:{row}")}),
            Some(&apps),
        ) == Gate::Run),
        [true, false]
    );
}

#[test]
fn a_read_since_an_earlier_one_keeps_its_unchanged_rows() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    let is_menu = |token: &str| {
        check_scoped_call(
            "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
            "Terminal",
            "click",
            &json!({"pid": 30, "element_token": token}),
            Some(&apps),
        ) != Gate::Run
    };
    remember_read(
        "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
        "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
        &json!({
            "snapshot_id": "s0000a703",
            "elements": [
                {"element_index": 3, "role": "AXButton"},
                {"element_index": 5, "role": "AXTextArea"},
                {"element_index": 6, "role": "AXButton"},
            ],
        }),
    );
    // The Edit menu opened: its Paste row was added, and the rows after it moved.
    remember_read(
        "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
        "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
        &json!({
            "snapshot_id": "s0000a704",
            "since": "s0000a703",
            "tree_diff": "since s0000a703: 1 added, 0 changed, 1 removed. Use element_tokens s0000a704:N for + and ~ rows and unchanged rows; - ids are from s0000a703.\n+ [5] AXMenuItem \"Paste\" [actions=[press]]\n- [6] AXButton \"Old\"\nreindexed: [5-5] -> [6-6]",
        }),
    );
    remember_read(
        "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
        "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
        &json!({
            "snapshot_id": "s0000a705",
            "since": "s0000a704",
            "tree_diff": "no change since s0000a704. Rows and indices are as before; use snapshot_id s0000a705 in element_tokens (s0000a705:N).",
        }),
    );
    // A diff whose moves are not all listed keeps only its listed rows.
    remember_read(
        "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
        "a-read-since-an-earlier-one-keeps-its-unchanged-rows",
        &json!({
            "snapshot_id": "s0000a706",
            "since": "s0000a705",
            "tree_diff": "since s0000a705: 1 added, 0 changed, 0 removed.\n+ [8] AXButton \"New\"\nreindexed: more shifted ranges not listed; pass full_output or omit since for a fresh index.",
        }),
    );
    assert_eq!(
        [
            is_menu("s0000a704:3"),
            is_menu("s0000a704:5"),
            is_menu("s0000a704:6"),
            is_menu("s0000a705:3"),
            is_menu("s0000a705:5"),
            is_menu("s0000a706:8"),
            is_menu("s0000a706:3"),
        ],
        [false, true, false, false, true, false, true]
    );
}
