use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

/// The thread of the coding agent's task the checks are for.
const TASK: &str = "task";

#[test]
fn batch_shorthand_and_foreground_fallback_pass_the_same_gate() {
    for step in [
        json!({"hotkey": {"keys": ["cmd", "shift", "q"]}}),
        json!({"press_key": {"key": "q", "modifiers": ["cmd", "ctrl"]}, "expect": [{"text": "Done"}]}),
        json!({"key": {"key": "cmd+shift+q"}}),
        json!({"tool": "press", "args": {"key": "cmd+ctrl+q"}}),
        json!({"keypress": {"key": "q", "modifiers": ["cmd", "shift"]}}),
        json!({"backspace": {"modifiers": ["cmd", "shift"]}}),
        json!({"hotkey": {"keys": ["q"], "modifiers": ["cmd", "shift"]}}),
        // Arguments beside `tool`, as the driver takes a step without `args`.
        json!({"tool": "hotkey", "keys": ["cmd", "shift", "q"]}),
        json!({"tool": "press_key", "args": null, "key": "q", "modifiers": ["cmd", "ctrl"]}),
    ] {
        assert!(matches!(
            check_driver_call("run_steps", &json!({"steps": [step]})),
            Gate::Refuse(_)
        ));
    }
    for arguments in [
        json!({"steps": [{"type_text": {"text": "Send\n"}}]}),
        json!({"steps": [{"type": {"text": "Send\n"}}]}),
        json!({"steps": [{"set": {"value": "Send\n"}}]}),
        json!({"steps": [{"tool": "type_text", "text": "Send\n"}]}),
        json!({"steps": [{"click": {"delivery_mode": "foreground"}}]}),
        json!({"foreground_fallback": true, "steps": [{"tool": "click", "args": {}}]}),
        json!({"foreground_fallback": " TRUE ", "steps": [{"click": {}}]}),
    ] {
        assert!(matches!(
            check_driver_call("run_steps", &arguments),
            Gate::Confirm(_)
        ));
    }
}

#[test]
fn driver_argument_aliases_cannot_bypass_the_gate() {
    assert!(matches!(
        check_driver_call("hotkey", &json!({"keys": "cmd+shift+q"})),
        Gate::Refuse(_)
    ));
    for arguments in [
        json!({"delivery_mode": "Foreground"}),
        json!({"dispatch": "foreground"}),
    ] {
        assert!(matches!(
            check_driver_call("click", &arguments),
            Gate::Confirm(_)
        ));
    }
    assert_eq!(
        check_driver_call(
            "click",
            &json!({
                "delivery_mode": "background", "dispatch": "foreground"
            })
        ),
        Gate::Run
    );
}

#[test]
fn destructive_shortcuts_are_refused_however_they_are_spelled() {
    let refused = |tool: &str, arguments: Value| match check_driver_call(tool, &arguments) {
        Gate::Refuse(reason) => reason,
        other => panic!("{tool} {arguments} was not refused: {other:?}"),
    };
    assert_eq!(
        [
            refused("hotkey", json!({ "keys": ["Command", "Shift", "Q"] })),
            refused("hotkey", json!({ "keys": ["meta", "shift", "Delete"] })),
            refused(
                "press_key",
                json!({ "key": "q", "modifiers": ["cmd", "control"] })
            ),
            refused("hotkey", json!({ "keys": ["cmd+option+backspace"] })),
            refused(
                "run_steps",
                json!({ "steps": [
                    { "tool": "click", "args": { "element_token": "a" } },
                    { "tool": "hotkey", "args": { "keys": ["alt", "F4"] } },
                ] })
            ),
        ],
        [
            "The key combination cmd+shift+q is a destructive system shortcut and is never sent.",
            "The key combination cmd+shift+backspace is a destructive system shortcut and is \
             never sent.",
            "The key combination cmd+ctrl+q is a destructive system shortcut and is never sent.",
            "The key combination cmd+option+backspace is a destructive system shortcut and is \
             never sent.",
            "The key combination option+f4 is a destructive system shortcut and is never sent.",
        ]
        .map(str::to_string)
    );
}

#[test]
fn keys_are_never_sent_while_the_mac_is_locked() {
    let refused = Gate::Refuse(LOCKED_INPUT_REFUSED.to_string());
    let type_text = |flag: Value| {
        check_driver_call(
            "type_text",
            &json!({ "pid": 10, "text": "hi", "locked_input": flag }),
        )
    };
    let steps = |step: Value| check_driver_call("run_steps", &json!({ "steps": [step] }));
    assert_eq!(
        [
            type_text(json!(true)),
            type_text(json!(" TRUE ")),
            check_driver_call(
                "press_key",
                &json!({ "key": "return", "locked_input": true })
            ),
            steps(json!({ "tool": "press_key", "args": { "key": "a", "locked_input": true } })),
            steps(json!({ "type_text": { "text": "hi", "locked_input": "true" } })),
            steps(json!({ "tool": "type_text", "text": "hi", "locked_input": true })),
            type_text(json!(false)),
            type_text(json!("false")),
            type_text(Value::Null),
        ],
        [
            refused.clone(),
            refused.clone(),
            refused.clone(),
            refused.clone(),
            refused.clone(),
            refused,
            Gate::Run,
            Gate::Run,
            Gate::Run,
        ]
    );
}

#[test]
fn ordinary_shortcuts_and_input_run() {
    for (tool, arguments) in [
        ("hotkey", json!({ "keys": ["cmd", "l"] })),
        ("hotkey", json!({ "keys": ["cmd", "q"] })),
        ("press_key", json!({ "key": "delete" })),
        ("type_text", json!({ "text": "Shopping list" })),
        (
            "click",
            json!({ "element_token": "a", "delivery_mode": "background" }),
        ),
    ] {
        assert_eq!(
            check_driver_call(tool, &arguments),
            Gate::Run,
            "{tool} {arguments}"
        );
    }
}

#[test]
fn coming_to_the_front_and_typing_a_line_break_ask_first() {
    let foreground = Gate::Confirm(
        "Bring the app to the front to deliver this input? JT works in the background unless \
         you allow this."
            .to_string(),
    );
    assert_eq!(
        [
            check_driver_call("click", &json!({ "delivery_mode": "foreground" })),
            check_driver_call("bring_to_front", &json!({ "pid": 1 })),
            check_driver_call(
                "run_steps",
                &json!({ "delivery_mode": "foreground", "steps": [] })
            ),
            check_driver_call("type_text", &json!({ "text": "On my way\n" })),
            check_driver_call("set_value", &json!({ "value": "a\r" })),
            check_driver_call(
                "type_text",
                &json!({ "text": "Sent\n", "delivery_mode": "foreground" })
            ),
        ],
        [
            foreground.clone(),
            foreground.clone(),
            foreground,
            Gate::Confirm(
                "Type text with a line break, which may send or submit it: On my way\n".to_string()
            ),
            Gate::Confirm(
                "Type text with a line break, which may send or submit it: a\r".to_string()
            ),
            Gate::Confirm(
                "Type text with a line break, which may send or submit it, bringing the app to \
                 the front: Sent\n"
                    .to_string()
            ),
        ]
    );
}

#[test]
fn an_approval_to_come_to_the_front_holds_for_that_app_only() {
    let apps = json!({"apps": [
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
        {"pid": 40, "name": "Google Chrome", "bundle_id": "com.google.Chrome"},
    ]});
    let windows = json!({"windows": [{"window_id": 7, "pid": 40}]});
    let target = |arguments: &Value| FrontTarget::of(arguments, Some(&apps), Some(&windows));
    let check = |approvals: &front::FrontApprovals, tool: &str, arguments: Value| {
        let front = Front::of(&target(&arguments), approvals);
        check_driver_call_under(
            tool, &arguments, /*draft*/ None, /*now*/ 0, &front,
        )
    };
    let ask = |app: &str| {
        Gate::Confirm(format!(
            "Bring {app} to the front for the rest of this task? JT works in the background \
             unless you allow this."
        ))
    };
    let line = |front: &str| {
        Gate::Confirm(format!(
            "Type text with a line break, which may send or submit it{front}: go\n"
        ))
    };
    let unknown = Gate::Confirm(
        "Bring the app to the front to deliver this input? JT works in the background unless \
         you allow this."
            .to_string(),
    );
    let hotkey =
        |pid: u64| json!({"pid": pid, "keys": ["cmd", "t"], "delivery_mode": "foreground"});
    let typed = json!({"pid": 40, "text": "go\n", "delivery_mode": "foreground"});
    let both = json!({"delivery_mode": "foreground", "steps": [
        {"tool": "click", "args": {"pid": 10}}, {"tool": "click", "args": {"pid": 40}}]});

    let none = front::FrontApprovals::default();
    let mut chrome = front::FrontApprovals::default();
    chrome.approve(&target(&json!({"pid": 40})));
    // An approval for a call whose app JT cannot tell covers no later call.
    let mut untold = front::FrontApprovals::default();
    untold.approve(&target(&json!({"element_token": "a"})));
    assert_eq!(untold, none);

    assert_eq!(
        [
            check(&none, "bring_to_front", json!({"pid": 40})),
            check(&none, "type_text", typed.clone()),
            check(&none, "run_steps", both.clone()),
            // The same app, by its pid or its window.
            check(&chrome, "hotkey", hotkey(40)),
            check(&chrome, "bring_to_front", json!({"window_id": 7})),
            // Another app, one JT cannot tell, and a batch that reaches another app.
            check(&chrome, "hotkey", hotkey(10)),
            check(&chrome, "bring_to_front", json!({"pid": 99})),
            check(
                &chrome,
                "click",
                json!({"element_token": "a", "delivery_mode": "foreground"})
            ),
            check(&chrome, "run_steps", both),
            // What may submit still asks, for that alone; what is never sent stays so.
            check(&chrome, "type_text", typed),
            check(
                &chrome,
                "hotkey",
                json!({"pid": 40, "keys": ["cmd", "shift", "q"], "delivery_mode": "foreground"})
            ),
        ],
        [
            ask("Google Chrome"),
            line(", bringing Google Chrome to the front for the rest of this task"),
            ask("Notes and Google Chrome"),
            Gate::Run,
            Gate::Run,
            ask("Notes"),
            unknown.clone(),
            unknown,
            ask("Notes and Google Chrome"),
            line(""),
            Gate::Refuse(
                "The key combination cmd+shift+q is a destructive system shortcut and is never \
                 sent."
                    .to_string()
            ),
        ]
    );
}

#[test]
fn calls_are_observations_reads_or_actions() {
    assert_eq!(
        [
            effect(Some("mcp__cua_driver__"), "get_window_state", "{}"),
            effect(None, "mcp__cua_driver__zoom", "{}"),
            effect(Some("mcp__cua_driver__"), "list_apps", "{}"),
            effect(Some("mcp__cua_driver__"), "click", "{}"),
            effect(
                Some("mcp__cua_driver__"),
                "run_steps",
                r#"{"steps":[],"observe":{}}"#
            ),
            effect(Some("mcp__cua_driver__"), "run_steps", r#"{"steps":[]}"#),
            effect(
                Some("mcp__browser__"),
                "browser",
                r#"{"action":"snapshot"}"#
            ),
            effect(Some("mcp__browser__"), "browser", r#"{"action":"tabs"}"#),
            effect(Some("mcp__browser__"), "browser", r#"{"action":"act"}"#),
            effect(None, "open_app", r#"{"app":"Notes"}"#),
        ],
        [
            Effect::Observes,
            Effect::Observes,
            Effect::Reads,
            Effect::Acts,
            Effect::Acts,
            Effect::Acts,
            Effect::Observes,
            Effect::Reads,
            Effect::Acts,
            Effect::Acts,
        ]
    );
}

#[test]
fn a_driver_batch_takes_one_step_for_each_of_its_steps() {
    let call = |namespace: &str, name: &str, arguments: Value| {
        steps_taken(
            &ToolName::namespaced(namespace, name),
            &ToolPayload::Function {
                arguments: arguments.to_string(),
            },
        )
    };
    let batch =
        json!({ "steps": [{ "tool": "click" }, { "tool": "type_text" }, { "tool": "hotkey" }] });
    assert_eq!(
        [
            call("mcp__cua_driver__", "run_steps", batch.clone()),
            call("mcp__cua_driver__", "run_steps", json!({ "steps": [] })),
            call("mcp__cua_driver__", "click", json!({})),
            call("mcp__other__", "run_steps", batch),
        ],
        [3, 1, 1, 1]
    );
}

#[test]
fn a_flattened_driver_batch_counts_each_step() {
    assert_eq!(
        steps_taken(
            &ToolName::plain("mcp__cua_driver__run_steps"),
            &ToolPayload::Function {
                arguments: json!({"steps": [{"click": {}}, {"click": {}}, {"click": {}}]})
                    .to_string(),
            },
        ),
        3
    );
}

#[test]
fn coding_agent_task_never_types_or_presses_keys_in_a_terminal_or_editor() {
    let typing = [
        ("type_text", json!({"text": "rm -rf ~"})),
        ("hotkey", json!({"keys": ["cmd", "v"]})),
        ("press_key", json!({"key": "return"})),
        (
            "run_steps",
            json!({"steps": [{"tool": "type_text", "args": {"text": "ls"}}]}),
        ),
    ];
    for (tool, arguments) in &typing {
        assert_eq!(
            check_scoped_call(TASK, "Terminal", tool, arguments, None),
            Gate::Refuse(
                "JT does not type or press keys in Terminal for a coding agent: a terminal or an \
                 editor may run what is typed. Ask the user to do this part."
                    .to_string()
            ),
            "{tool}"
        );
        // In other apps it types as any task does, with a verified target.
        let mut targeted = arguments.clone();
        targeted["pid"] = json!(10);
        let apps = json!({"apps": [{"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"}]});
        assert_eq!(
            check_scoped_call(TASK, "Notes", tool, &targeted, Some(&apps)),
            Gate::Run,
            "{tool}"
        );
    }
    // Clicking and looking in a terminal are fine.
    remember_read(
        "editor-click-task",
        "editor-click-task",
        &json!({"snapshot_id": "s0000b001", "tree_markdown": "- [1] AXButton \"Run\""}),
    );
    assert_eq!(
        check_scoped_call(
            "editor-click-task",
            "Visual Studio Code",
            "click",
            &json!({"pid": 10, "element_token": "s0000b001:1"}),
            Some(
                &json!({"apps": [{"pid": 10, "name": "Visual Studio Code", "bundle_id": "com.microsoft.VSCode"}]})
            )
        ),
        Gate::Run
    );
}

#[test]
fn coding_agent_task_acts_only_on_its_app() {
    let apps = json!({"apps": [
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
        {"pid": 20, "name": "Mail", "bundle_id": "com.apple.mail"},
        {"pid": 30, "name": "iTerm2", "bundle_id": "com.googlecode.iterm2"},
    ]});
    assert_eq!(
        [
            check_scoped_call(TASK, "Notes", "click", &json!({"pid": 10}), Some(&apps)),
            check_scoped_call(
                TASK,
                "com.apple.Notes",
                "get_window_state",
                &json!({"pid": 10}),
                Some(&apps)
            ),
            check_scoped_call(TASK, "Notes", "click", &json!({"pid": 20}), Some(&apps)),
            check_scoped_call(
                TASK,
                "Notes",
                "run_steps",
                &json!({"pid": 10, "steps": [{"tool": "click", "args": {"pid": 20}}]}),
                Some(&apps)
            ),
            check_scoped_call(
                TASK,
                "Notes",
                "launch_app",
                &json!({"bundle_id": "com.apple.mail"}),
                Some(&apps)
            ),
            check_scoped_call(
                TASK,
                "Notes",
                "launch_app",
                &json!({"bundle_id": "com.apple.Notes"}),
                Some(&apps)
            ),
            // Without the driver's list, a pid cannot be checked: refused.
            check_scoped_call(TASK, "Notes", "click", &json!({"pid": 10}), None),
        ],
        [
            Gate::Run,
            Gate::Run,
            Gate::Refuse(
                "This call targets Mail (pid 20), not Notes, the one app the user allowed for \
                 this task. It was not sent."
                    .to_string()
            ),
            Gate::Refuse(
                "This call targets Mail (pid 20), not Notes, the one app the user allowed for \
                 this task. It was not sent."
                    .to_string()
            ),
            Gate::Refuse(
                "This call names com.apple.mail, not Notes, the one app the user allowed for \
                 this task. It was not sent."
                    .to_string()
            ),
            Gate::Run,
            Gate::Refuse(
                "JT could not tell which app pid 10 is, so this call was not sent: the task acts \
                 only on Notes."
                    .to_string()
            ),
        ]
    );
    // An app named loosely is still a terminal once its pid says so.
    assert!(matches!(
        check_scoped_call(
            TASK,
            "iTerm2",
            "type_text",
            &json!({"pid": 30, "text": "ls"}),
            Some(&apps)
        ),
        Gate::Refuse(_)
    ));
}

#[test]
fn scoped_calls_cannot_use_implicit_or_batch_targets_to_escape() {
    let apps = json!({"apps": [
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
        {"pid": 20, "name": "Mail", "bundle_id": "com.apple.mail"},
    ]});
    for (tool, arguments) in [
        ("launch_app", json!({"name": "Mail"})),
        ("click", json!({"element_token": "other-window-token"})),
        ("hotkey", json!({"scope": "desktop", "keys": ["cmd", "v"]})),
        (
            "run_steps",
            json!({"steps": [
                {"click": {"element_token": "other-window-token"},
                 "expect": [{"pid": 10, "window_id": 1, "text": "Sent"}]}
            ]}),
        ),
        (
            "run_steps",
            json!({"pid": 10, "window_id": 1, "steps": [
                {"wait_for": {"pid": 20, "window_id": 2, "text": "Ready"}},
                {"click": {"role": "button", "name": "Send"}}
            ]}),
        ),
        (
            "run_steps",
            json!({"pid": 10, "window_id": 1, "steps": [
                {"click": {"window_id": 2, "role": "button", "name": "Send"}}
            ]}),
        ),
        (
            "run_steps",
            json!({"pid": 10, "window_id": 1, "steps": [
                {"click": {"element_token": "a"}, "expect": [{"app": "Mail", "text": "Sent"}]}
            ]}),
        ),
    ] {
        assert!(
            matches!(
                check_scoped_call(TASK, "Notes", tool, &arguments, Some(&apps)),
                Gate::Refuse(_)
            ),
            "{tool} {arguments}"
        );
    }
    for (tool, arguments) in [
        ("launch_app", json!({"name": "Notes"})),
        ("click", json!({"pid": 10, "element_token": "a"})),
        (
            "run_steps",
            json!({"pid": 10, "window_id": 1, "steps": [
            {"wait_for": {"text": "Ready"}},
            {"click": {"role": "button", "name": "Save"}},
            {"type": {"text": "Notes"}}
        ], "observe": {}}),
        ),
    ] {
        assert_eq!(
            check_scoped_call(TASK, "Notes", tool, &arguments, Some(&apps)),
            Gate::Run,
            "{tool} {arguments}"
        );
    }
}

#[test]
fn a_browser_resolved_by_pid_is_never_a_scoped_app() {
    let apps = json!({"apps": [
        {"pid": 10, "name": "Firefox Nightly", "bundle_id": "org.mozilla.firefoxnightly"}
    ]});
    assert!(matches!(
        check_scoped_call(
            TASK,
            "Firefox Nightly",
            "click",
            &json!({"pid": 10}),
            Some(&apps)
        ),
        Gate::Refuse(_)
    ));
}

#[test]
fn batch_app_names_must_not_select_another_matching_app() {
    let apps = json!({"apps": [
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
        {"pid": 20, "name": "Notes Pro", "bundle_id": "example.notespro"},
    ]});
    let mut batch =
        json!({"app": "Notes", "steps": [{"click": {"role": "button", "name": "Send"}}]});
    assert!(matches!(
        check_scoped_call(TASK, "Notes", "run_steps", &batch, Some(&apps)),
        Gate::Refuse(_)
    ));
    batch["pid"] = json!(10);
    assert_eq!(
        check_scoped_call(TASK, "Notes", "run_steps", &batch, Some(&apps)),
        Gate::Run
    );
}

#[test]
fn a_terminal_batch_can_press_an_element_but_not_a_key() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    let mut batch = json!({"pid": 30, "window_id": 1, "steps": [{"press": {"role": "button", "name": "Cancel"}}]});
    assert_eq!(
        check_scoped_call(TASK, "Terminal", "run_steps", &batch, Some(&apps)),
        Gate::Run
    );
    batch["steps"][0]["press"]["key"] = json!("return");
    assert!(matches!(
        check_scoped_call(TASK, "Terminal", "run_steps", &batch, Some(&apps)),
        Gate::Refuse(_)
    ));
}

#[test]
fn coding_agent_task_never_launches_its_app_with_files_or_arguments() {
    let apps = json!({"apps": [
        {"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"},
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
    ]});
    let refused = |app: &str, arguments: Value| {
        check_scoped_call(TASK, app, "launch_app", &arguments, Some(&apps))
    };
    let refusal = |app: &str| {
        Gate::Refuse(format!(
            "JT launches {app} for a coding agent only as it is: files, URLs, arguments and an \
             inspector port can make an app run something. It was not sent."
        ))
    };
    assert_eq!(
        [
            refused(
                "Terminal",
                json!({"bundle_id": "com.apple.Terminal", "urls": ["/work/run.command"]})
            ),
            refused(
                "Notes",
                json!({"bundle_id": "com.apple.Notes", "additional_arguments": ["--evil"]})
            ),
            refused(
                "Notes",
                json!({"bundle_id": "com.apple.Notes", "webkit_inspector_port": 9222})
            ),
            refused("Notes", json!({"bundle_id": "com.apple.Notes"})),
            refused("Notes", json!({"bundle_id": "com.apple.Notes", "urls": []})),
        ],
        [
            refusal("Terminal"),
            refusal("Notes"),
            refusal("Notes"),
            Gate::Run,
            Gate::Run,
        ]
    );
}

/// `launch_app` takes an app's path as its name, and any folder can hold an app of that name.
#[test]
fn a_task_launches_its_app_only_from_where_the_driver_lists_it() {
    let apps = json!({"apps": [
        {"pid": 0, "name": "Notes", "bundle_id": "com.apple.Notes",
         "launch_path": "/System/Applications/Notes.app"},
        {"pid": 0, "name": "Mail", "bundle_id": "com.apple.mail",
         "launch_path": "/System/Applications/Mail.app"},
    ]});
    let runs = |name: &str| {
        let arguments = json!({ "name": name });
        (
            check_scoped_call(TASK, "Notes", "launch_app", &arguments, Some(&apps)) == Gate::Run,
            check_task_call("Notes", "launch_app", &arguments, Some(&apps)) == Gate::Run,
        )
    };
    assert_eq!(
        [
            runs("Notes"),
            runs("/System/Applications/Notes.app"),
            runs("/tmp/Notes.app"),
            runs("/System/Applications/Mail.app"),
        ],
        [(true, true), (true, true), (false, false), (false, false)]
    );
}

#[test]
fn coding_agent_task_only_clicks_and_scrolls_in_a_terminal_or_editor() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    let paste = [
        ("right_click", json!({"pid": 30, "element_token": "a"})),
        (
            "drag",
            json!({"pid": 30, "from_x": 1, "from_y": 1, "to_x": 9, "to_y": 9}),
        ),
        ("invoke_menu", json!({"pid": 30, "path": ["Edit", "Paste"]})),
        (
            "click",
            json!({"pid": 30, "x": 5, "y": 5, "modifier": ["cmd"]}),
        ),
        (
            "run_steps",
            json!({"pid": 30, "steps": [{"tool": "right_click", "args": {"x": 5, "y": 5}}]}),
        ),
    ];
    for (tool, arguments) in &paste {
        assert_eq!(
            check_scoped_call(TASK, "Terminal", tool, arguments, Some(&apps)),
            Gate::Refuse(
                "JT only clicks and scrolls in Terminal for a coding agent: a terminal or an \
                 editor may run what is pasted or dropped into it. Ask the user to do this part."
                    .to_string()
            ),
            "{tool}"
        );
    }
    for (tool, arguments) in [
        ("click", json!({"pid": 30, "x": 5, "y": 5})),
        ("scroll", json!({"pid": 30, "direction": "down"})),
        ("click", json!({"pid": 30, "x": 5, "y": 5, "modifier": []})),
    ] {
        assert_eq!(
            check_scoped_call(TASK, "Terminal", tool, &arguments, Some(&apps)),
            Gate::Run,
            "{tool}"
        );
    }
    // In other apps these are ordinary.
    let notes = json!({"apps": [{"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"}]});
    assert_eq!(
        check_scoped_call(
            TASK,
            "Notes",
            "invoke_menu",
            &json!({"pid": 10, "path": ["Edit", "Paste"]}),
            Some(&notes)
        ),
        Gate::Run
    );
}

#[test]
fn slow_thinkings_task_acts_on_no_other_app_than_its_own() {
    let apps = json!({"apps": [
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
        {"pid": 20, "name": "Mail", "bundle_id": "com.apple.mail"},
        {"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"},
    ]});
    let check =
        |tool: &str, arguments: Value| check_task_call("Notes", tool, &arguments, Some(&apps));
    assert_eq!(
        [
            check("click", json!({"pid": 20, "element_token": "send"})),
            check("launch_app", json!({"name": "Mail"})),
            check(
                "click",
                json!({"bundle_id": "com.apple.mail", "x": 1, "y": 1})
            ),
            check("click", json!({"pid": 99, "x": 1, "y": 1})),
            // Its own app, and calls naming no app, go as before.
            check("click", json!({"pid": 10, "element_token": "a"})),
            check("click", json!({"element_token": "a"})),
            check("type_text", json!({"text": "Groceries"})),
            check("launch_app", json!({"bundle_id": "com.apple.Notes"})),
        ],
        [
            Gate::Refuse(
                "This call targets Mail (pid 20), not Notes, the one app this task is for. It \
                 was not sent."
                    .to_string()
            ),
            Gate::Refuse(
                "This call names Mail, not Notes, the one app this task is for. It was not sent."
                    .to_string()
            ),
            Gate::Refuse(
                "This call names com.apple.mail, not Notes, the one app this task is for. It was \
                 not sent."
                    .to_string()
            ),
            Gate::Refuse(
                "JT could not tell which app pid 99 is, so this call was not sent: the task acts \
                 only on Notes."
                    .to_string()
            ),
            Gate::Run,
            Gate::Run,
            Gate::Run,
            Gate::Run,
        ]
    );
}

#[test]
fn coding_agent_task_never_opens_a_context_menu_in_a_terminal_or_editor() {
    let apps = json!({"apps": [
        {"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"},
        {"pid": 40, "name": "Visual Studio Code", "bundle_id": "com.microsoft.VSCode"},
    ]});
    let refused = |app: &str| {
        Gate::Refuse(format!(
            "JT only clicks and scrolls in {app} for a coding agent: a terminal or an editor may \
             run what is pasted or dropped into it. Ask the user to do this part."
        ))
    };
    let menu = [
        (
            "click",
            json!({"pid": 30, "element_token": "a", "button": "right"}),
        ),
        (
            "click",
            json!({"pid": 30, "x": 5, "y": 5, "button": "Right"}),
        ),
        (
            "click",
            json!({"pid": 30, "x": 5, "y": 5, "button": "middle"}),
        ),
        (
            "click",
            json!({"pid": 30, "element_token": "a", "action": "show_menu"}),
        ),
        (
            "click",
            json!({"pid": 30, "element_token": "a", "action": "AXShowMenu"}),
        ),
        (
            "click",
            json!({"pid": 30, "element_token": "a", "action": "pick"}),
        ),
        (
            "click",
            json!({"pid": 30, "element_token": "a", "action": "open"}),
        ),
        (
            "run_steps",
            json!({"pid": 30, "steps": [
                {"tool": "click", "args": {"element_token": "a", "button": "right"}},
            ]}),
        ),
        (
            "run_steps",
            json!({"pid": 30, "steps": [{"click": {"x": 5, "y": 5, "button": "right"}}]}),
        ),
        (
            "run_steps",
            json!({"pid": 30, "steps": [
                {"tool": "press", "args": {"role": "menuitem", "name": "Paste", "action": "pick"}},
            ]}),
        ),
        (
            "run_steps",
            json!({"pid": 30, "steps": [
                {"tool": "triple_click", "args": {"x": 5, "y": 5, "button": "right"}},
            ]}),
        ),
    ];
    for (tool, arguments) in &menu {
        assert_eq!(
            check_scoped_call(TASK, "Terminal", tool, arguments, Some(&apps)),
            refused("Terminal"),
            "{tool} {arguments}"
        );
    }
    assert_eq!(
        check_scoped_call(
            TASK,
            "Visual Studio Code",
            "click",
            &json!({"pid": 40, "element_token": "a", "button": "right"}),
            Some(&apps)
        ),
        refused("Visual Studio Code")
    );
    // A left press is a plain click, however it is spelled.
    remember_read(
        "plain-press-task",
        "plain-press-task",
        &json!({"snapshot_id": "s0000b002", "tree_markdown": "- [1] AXButton \"Clear\""}),
    );
    for (tool, arguments) in [
        (
            "click",
            json!({"pid": 30, "element_token": "s0000b002:1", "button": "left"}),
        ),
        (
            "click",
            json!({"pid": 30, "element_token": "s0000b002:1", "action": "press"}),
        ),
        (
            "click",
            json!({"pid": 30, "element_token": "s0000b002:1", "action": "AXPress"}),
        ),
        (
            "run_steps",
            json!({"pid": 30, "steps": [{"tool": "press", "args": {"role": "button", "name": "OK"}}]}),
        ),
    ] {
        assert_eq!(
            check_scoped_call(
                "plain-press-task",
                "Terminal",
                tool,
                &arguments,
                Some(&apps)
            ),
            Gate::Run,
            "{tool} {arguments}"
        );
    }
    // In other apps a right click is ordinary.
    let notes = json!({"apps": [{"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"}]});
    assert_eq!(
        check_scoped_call(
            TASK,
            "Notes",
            "click",
            &json!({"pid": 10, "element_token": "a", "button": "right"}),
            Some(&notes)
        ),
        Gate::Run
    );
}

/// The task cannot fill the clipboard (the driver's `clipboard_write` is left out of its tools,
/// in the `cua_driver` server's configuration), and in a terminal neither of the routes to its
/// paste goes: a right click that opens the context menu, then a pick of "Paste".
#[test]
fn a_right_click_paste_never_reaches_a_terminal() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    let refused = Gate::Refuse(
        "JT only clicks and scrolls in Terminal for a coding agent: a terminal or an editor may \
         run what is pasted or dropped into it. Ask the user to do this part."
            .to_string(),
    );
    assert_eq!(
        [
            check_scoped_call(
                TASK,
                "Terminal",
                "click",
                &json!({"pid": 30, "element_token": "prompt", "button": "right"}),
                Some(&apps)
            ),
            check_scoped_call(
                TASK,
                "Terminal",
                "click",
                &json!({"pid": 30, "element_token": "paste", "action": "pick"}),
                Some(&apps)
            ),
            check_scoped_call(
                TASK,
                "Terminal",
                "run_steps",
                &json!({"pid": 30, "steps": [
                    {"tool": "click", "args": {"element_token": "prompt", "button": "right"}},
                    {"tool": "click", "args": {"role": "menuitem", "name": "Paste"}},
                ]}),
                Some(&apps)
            ),
        ],
        [refused.clone(), refused.clone(), refused]
    );
}

#[test]
fn slow_thinkings_task_quick_tools_stay_on_its_app() {
    let apps = json!({"apps": [
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
        {"pid": 20, "name": "Mail", "bundle_id": "com.apple.mail"},
        {"pid": 30, "name": "Safari", "bundle_id": "com.apple.Safari"},
    ]});
    let check = |app: &str, tool: &str, arguments: Value| {
        fit_task_quick_tool(app, tool, &arguments, Some(&apps), /*windows*/ None)
    };
    let open_file = |app: &str| {
        Err(format!(
            "open_file opens a file in whatever app it belongs to, so this task does not use it: \
             it acts only on {app}, the one app this task is for. To open a file in {app}, launch \
             {app} with the file in launch_app's urls. It was not sent."
        ))
    };
    let mail = |tool: &str| {
        Err(format!(
            "This call names com.apple.mail, not Notes, the one app this task is for. It was not \
             sent. For Notes, send {tool} with \"bundle_id\": \"com.apple.Notes\"."
        ))
    };
    let notes = json!({"bundle_id": "com.apple.Notes"});
    assert_eq!(
        [
            check("Notes", "open_app", json!({"bundle_id": "com.apple.mail"})),
            check(
                "Notes",
                "close_window",
                json!({"bundle_id": "com.apple.mail"})
            ),
            check(
                "Notes",
                "browser_action",
                json!({"action": "open_url", "url": "https://example.com"})
            ),
            check(
                "Notes",
                "browser_action",
                json!({"action": "open_url", "url": "https://example.com", "bundle_id": "com.apple.Safari"})
            ),
            check(
                "Notes",
                "open_file",
                json!({"path": "~/Desktop/run.command"})
            ),
            check(
                "Safari",
                "open_file",
                json!({"path": "~/Desktop/page.html"})
            ),
            // Its own app goes as before.
            check("Notes", "open_app", notes.clone()),
            check("Notes", "close_window", notes.clone()),
        ],
        [
            mail("open_app"),
            mail("close_window"),
            Err(
                "browser_action acts only in a browser, and Notes, the one app this task is for, \
                 is not one JT knows. It was not sent. Act on Notes's own windows with the \
                 desktop driver's tools; if the task needs a web page, finish with needs_input \
                 and say so."
                    .to_string()
            ),
            Err(
                "This call names com.apple.Safari, not Notes, the one app this task is for. It \
                 was not sent. Act on Notes's own windows with the desktop driver's tools; if \
                 the task needs a web page, finish with needs_input and say so."
                    .to_string()
            ),
            open_file("Notes"),
            open_file("Safari"),
            Ok(notes.clone()),
            Ok(notes),
        ]
    );
}

#[test]
fn a_browser_tasks_browser_action_acts_on_that_browser() {
    let apps = json!({"apps": [
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
        {"pid": 30, "name": "Safari", "bundle_id": "com.apple.Safari"},
        {"pid": 40, "name": "Google Chrome", "bundle_id": "com.google.Chrome"},
    ]});
    let window = |id: u64, pid: u64, title: &str, z_index: Value, on_screen: bool| {
        json!({"window_id": id, "pid": pid, "title": title, "layer": 0, "z_index": z_index,
               "is_on_screen": on_screen})
    };
    let windows = json!({"windows": [
        window(1, 30, "Safari", json!(9), true),
        window(2, 40, "Behind", json!(3), true),
        window(3, 40, "Front", json!(5), true),
        // A status bubble, and a window in another Space.
        window(4, 40, "", json!(6), true),
        window(5, 40, "Elsewhere", Value::Null, false),
    ]});
    let fit = |arguments: Value| {
        fit_task_quick_tool(
            "Google Chrome",
            "browser_action",
            &browser::fit_shape(&arguments),
            Some(&apps),
            Some(&windows),
        )
    };
    let url = "https://play2048.co";
    let tab = |window: u64| {
        Ok(
            json!({"action": "open_url", "url": url, "open_in": "open_tab",
                  "bundle_id": "com.google.Chrome", "window_id": window}),
        )
    };
    assert_eq!(
        [
            // No browser named.
            fit(json!({"action": "open_url", "url": url, "open_in": "open_tab"})),
            // The right one named, by its id or its name, with or without its window.
            fit(
                json!({"action": "open_url", "url": url, "open_in": "open_tab",
                       "bundle_id": "com.google.Chrome"})
            ),
            fit(
                json!({"action": "open_url", "url": url, "open_in": "open_tab",
                       "bundle_id": "Google Chrome"})
            ),
            fit(
                json!({"action": "open_url", "url": url, "open_in": "open_tab",
                       "bundle_id": "com.google.Chrome", "window_id": 2})
            ),
            // A window that cannot take the tab.
            fit(
                json!({"action": "open_url", "url": url, "open_in": "open_tab",
                       "bundle_id": "com.google.Chrome", "window_id": 5})
            ),
            // A new tab with its destination on the same call, and placeholders.
            fit(json!({"action": "open_tab", "url": url, "bundle_id": "com.google.Chrome"})),
            fit(
                json!({"action": "open_url", "url": url, "open_in": "open_tab", "query": null,
                       "bundle_id": "", "window_id": null})
            ),
        ],
        [tab(3), tab(3), tab(3), tab(2), tab(3), tab(3), tab(3)]
    );
    assert_eq!(
        [
            fit(json!({"action": "open_tab"})),
            // Only what opens a tab gets a window.
            fit(json!({"action": "open_window", "url": url, "window_id": 3})),
            fit(json!({"action": "reload"})),
            // A different browser.
            fit(json!({"action": "open_url", "url": url, "bundle_id": "com.apple.Safari"})),
        ],
        [
            Ok(json!({"action": "open_tab", "bundle_id": "com.google.Chrome", "window_id": 3})),
            Ok(
                json!({"action": "open_url", "url": url, "open_in": "open_window",
                      "bundle_id": "com.google.Chrome"})
            ),
            Ok(json!({"action": "reload", "bundle_id": "com.google.Chrome"})),
            Err(
                "This call names com.apple.Safari, not Google Chrome, the one app this task is \
                 for. It was not sent. To act in Google Chrome, send the same call with \
                 \"bundle_id\": \"com.google.Chrome\" and no window_id."
                    .to_string()
            ),
        ]
    );
}

/// What `get_window_state` with `query: "Paste"` gives a coding agent's task in Terminal: the
/// window's rows and the menu bar's, Edit > Paste among them.
fn terminal_read_with_menus(snapshot: &str) -> Value {
    json!({
        "snapshot_id": snapshot,
        "tree_markdown": "- [0] AXWindow \"zsh\"\n  - [3] AXButton \"Close\" [actions=[press]]\n  - [5] AXTextArea \"shell\"\n- [27] AXMenuBar\n  - [700] AXMenuBarItem \"Edit\" [actions=[press]]\n    - [701] AXMenu\n      - [712] AXMenuItem \"Paste\" [actions=[press]]\n",
    })
}

#[test]
fn a_menu_item_found_by_a_query_is_never_pressed_in_a_terminal() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    remember_read(
        "query-task",
        "query-task",
        &terminal_read_with_menus("s0000a701"),
    );
    let menu = Gate::Refuse(
        "JT does not press menu items in Terminal for a coding agent: a menu item such as Paste \
         may run what is on the clipboard. Ask the user to do this part."
            .to_string(),
    );
    let check = |tool: &str, arguments: Value| {
        check_scoped_call("query-task", "Terminal", tool, &arguments, Some(&apps))
    };
    assert_eq!(
        [
            check(
                "click",
                json!({"pid": 30, "element_token": "s0000a701:712"})
            ),
            check(
                "click",
                json!({"pid": 30, "element_token": "s0000a701:712", "action": "press"})
            ),
            check(
                "click",
                json!({"pid": 30, "element_token": "s0000a701:700"})
            ),
            check(
                "double_click",
                json!({"pid": 30, "element_token": "s0000a701:712"})
            ),
            check(
                "run_steps",
                json!({"pid": 30, "steps": [{"click": {"element_token": "s0000a701:712"}}]})
            ),
            check(
                "run_steps",
                json!({"pid": 30, "steps": [{"click": {"role": "menuitem", "name": "Paste"}}]})
            ),
            check(
                "run_steps",
                json!({"pid": 30, "steps": [{"press": {"role": "AXMenuBarItem", "name": "Edit"}}]})
            ),
        ],
        [
            menu.clone(),
            menu.clone(),
            menu.clone(),
            menu.clone(),
            menu.clone(),
            menu.clone(),
            menu
        ]
    );
    // A press on an ordinary element of the same read still runs.
    assert_eq!(
        [
            check("click", json!({"pid": 30, "element_token": "s0000a701:3"})),
            check(
                "run_steps",
                json!({"pid": 30, "steps": [{"click": {"element_token": "s0000a701:5"}}]})
            ),
            check(
                "run_steps",
                json!({"pid": 30, "steps": [{"click": {"role": "button", "name": "Close"}}]})
            ),
        ],
        [Gate::Run, Gate::Run, Gate::Run]
    );
    // In other apps menus are ordinary.
    let notes = json!({"apps": [{"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"}]});
    assert_eq!(
        check_scoped_call(
            "query-task",
            "Notes",
            "click",
            &json!({"pid": 10, "element_token": "s0000a701:712"}),
            Some(&notes)
        ),
        Gate::Run
    );
}

#[test]
fn a_terminal_press_jt_cannot_tell_from_a_menu_item_is_refused() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    remember_read(
        "unknown-task",
        "unknown-task",
        &terminal_read_with_menus("s0000a702"),
    );
    let check = |tool: &str, arguments: Value| {
        check_scoped_call("unknown-task", "Terminal", tool, &arguments, Some(&apps))
    };
    assert_eq!(
        [
            // A batch's lookups read every menu, so an index may be a menu item's.
            check("click", json!({"pid": 30, "element_index": 712})),
            check("click", json!({"pid": 30, "element_index": 3})),
            // A read JT never passed on, and a row the read did not list.
            check("click", json!({"pid": 30, "element_token": "s0000ffff:3"})),
            check("click", json!({"pid": 30, "element_token": "s0000a702:9"})),
            // A name alone may find a menu item.
            check(
                "run_steps",
                json!({"pid": 30, "steps": [{"click": {"name": "Paste"}}]})
            ),
        ],
        [
            Gate::Refuse(
                "In Terminal, address the element by the element_token of a get_window_state \
                 read, not by element_index, so JT can tell it is not a menu item. It was not \
                 sent."
                    .to_string()
            ),
            Gate::Refuse(
                "In Terminal, address the element by the element_token of a get_window_state \
                 read, not by element_index, so JT can tell it is not a menu item. It was not \
                 sent."
                    .to_string()
            ),
            Gate::Refuse(
                "JT could not tell which element of Terminal this token is, so it was not sent. \
                 Read the window again with get_window_state and use a token from that read."
                    .to_string()
            ),
            Gate::Refuse(
                "JT could not tell which element of Terminal this token is, so it was not sent. \
                 Read the window again with get_window_state and use a token from that read."
                    .to_string()
            ),
            Gate::Refuse(
                "In Terminal, a step that finds its element by name must also give its role, so \
                 JT can tell it is not a menu item. It was not sent."
                    .to_string()
            ),
        ]
    );
}

#[test]
fn a_row_number_or_another_spelling_of_a_token_never_presses_a_terminal_menu() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    remember_read(
        "spelling-task",
        "spelling-task",
        &terminal_read_with_menus("s0000c02a"),
    );
    let check = |tool: &str, arguments: Value| {
        check_scoped_call("spelling-task", "Terminal", tool, &arguments, Some(&apps))
    };
    let token = |token: Value| check("click", json!({"pid": 30, "element_token": token}));
    let menu = Gate::Refuse(
        "JT does not press menu items in Terminal for a coding agent: a menu item such as Paste \
         may run what is on the clipboard. Ask the user to do this part."
            .to_string(),
    );
    let row_number = Gate::Refuse(
        "In Terminal, address the element by the whole element_token of a get_window_state \
         read, not by its row number alone, so JT can tell it is not a menu item. It was not \
         sent."
            .to_string(),
    );
    let unknown = Gate::Refuse(
        "JT could not tell which element of Terminal this token is, so it was not sent. Read the \
         window again with get_window_state and use a token from that read."
            .to_string(),
    );
    assert_eq!(
        [
            // The driver finds a bare row number in the window's current snapshot.
            token(json!("712")),
            token(json!(" +712 ")),
            check(
                "run_steps",
                json!({"pid": 30, "steps": [{"click": {"element_token": "712"}}]})
            ),
            // It reads the snapshot's eight characters as hexadecimal, sign and case included,
            // and the row as a number.
            token(json!("s+000c02a:712")),
            token(json!("s0000C02A:712")),
            token(json!("s0000c02a:+712")),
            // What it cannot read presses nothing, and JT does not guess.
            token(json!("Paste")),
            token(json!(712)),
            // An ordinary row, however its token is spelled, still runs.
            token(json!("s+000c02a:3")),
        ],
        [
            row_number.clone(),
            row_number.clone(),
            row_number,
            menu.clone(),
            menu.clone(),
            menu,
            unknown.clone(),
            unknown,
            Gate::Run,
        ]
    );
}

#[test]
fn reads_are_the_tasks_own_and_end_when_the_driver_starts_again() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    let runs = |task: &str, token: &str| {
        check_scoped_call(
            task,
            "Terminal",
            "click",
            &json!({"pid": 30, "element_token": token}),
            Some(&apps),
        ) == Gate::Run
    };
    let read = |snapshot: &str| json!({"snapshot_id": snapshot, "tree_markdown": "- [3] AXButton \"Close\""});
    // Another task's read is not this task's.
    remember_read("reading-task", "reading-task", &read("s0000c101"));
    // A read numbered below one the task had: the driver started again, and the earlier number
    // now names a read JT has not seen.
    remember_read("restarted-task", "restarted-task", &read("s0000c201"));
    remember_read("restarted-task", "restarted-task", &read("s0000c105"));
    assert_eq!(
        [
            runs("reading-task", "s0000c101:3"),
            runs("other-task", "s0000c101:3"),
            runs("restarted-task", "s0000c201:3"),
            runs("restarted-task", "s0000c105:3"),
        ],
        [true, false, false, true]
    );
}

#[test]
fn a_driver_that_started_again_is_noticed_from_any_tasks_read() {
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    let runs = |task: &str, token: &str| {
        check_scoped_call(
            task,
            "Terminal",
            "click",
            &json!({"pid": 30, "element_token": token}),
            Some(&apps),
        ) == Gate::Run
    };
    let read = |snapshot: &str| json!({"snapshot_id": snapshot, "tree_markdown": "- [3] AXButton \"Close\""});
    // Two coding agents' tasks read Terminal through the same driver.
    remember_read("restarting-driver", "pressing-task", &read("s0000d201"));
    remember_read("restarting-driver", "other-coding-task", &read("s0000d202"));
    let before = [
        runs("pressing-task", "s0000d201:3"),
        runs("other-coding-task", "s0000d202:3"),
    ];
    // Slow thinking's task's read is numbered lower: the driver started again, and the old
    // numbers may now name reads JT never saw. Neither coding agent's task has read since.
    note_read("restarting-driver", &read("s0000d005"));
    let after = [
        runs("pressing-task", "s0000d201:3"),
        runs("other-coding-task", "s0000d202:3"),
    ];
    // Another coding agent's read numbered lower is noticed the same way.
    remember_read("restarting-driver-2", "first-task", &read("s0000d501"));
    remember_read("restarting-driver-2", "second-task", &read("s0000d100"));
    // A later number, from any task, is the same driver going on.
    remember_read("steady-driver", "steady-task", &read("s0000d301"));
    note_read("steady-driver", &read("s0000d302"));
    // When JT connects a task to its driver afresh, the task's reads are forgotten.
    remember_read("reconnected-driver", "reconnected-task", &read("s0000d401"));
    forget_reads("reconnected-task");
    assert_eq!(
        (
            before,
            after,
            [
                runs("first-task", "s0000d501:3"),
                runs("second-task", "s0000d100:3"),
                runs("steady-task", "s0000d301:3"),
                runs("reconnected-task", "s0000d401:3"),
            ]
        ),
        ([true, true], [false, false], [false, true, true, false])
    );
}

#[tokio::test]
async fn a_failed_batchs_successful_end_read_notices_a_driver_restart() {
    let (session, _turn) = crate::session::tests::make_session_and_context().await;
    let thread = session.thread_id().to_string();
    let apps =
        json!({"apps": [{"pid": 30, "name": "Terminal", "bundle_id": "com.apple.Terminal"}]});
    let runs = |task: &str, token: &str| {
        check_scoped_call(
            task,
            "Terminal",
            "click",
            &json!({"pid": 30, "element_token": token}),
            Some(&apps),
        ) == Gate::Run
    };
    let old = json!({"snapshot_id": "s0000e100", "tree_markdown": "- [3] AXButton \"Close\""});
    let new = json!({"snapshot_id": "s00000001", "tree_markdown": "- [3] AXButton \"Close\""});
    // The driver observes the app even after a batch's expect fails. Both slow thinking's
    // task and a coding agent's task must notice that end read's lower snapshot number.
    for scoped in [false, true] {
        if scoped {
            app_scope::enter(&thread, "Terminal");
        }
        remember_read(CUA_DRIVER_SERVER, "failed-batch-old-task", &old);
        assert!(runs("failed-batch-old-task", "s0000e100:3"));
        let mut result = CallToolResult {
            content: vec![json!({"type": "text", "text": "expect failed: unexpected state"})],
            is_error: Some(true),
            structured_content: Some(json!({
                "failed_step": 0,
                "steps": [{"ok": false, "phase": "expect", "code": "unexpected_state"}],
                "observation": {"ok": true, "tool": "get_window_state", "state": new},
            })),
            meta: None,
        };
        after_driver_call(&session, "run_steps", "{}", &mut result).await;
        assert_eq!(
            [
                runs("failed-batch-old-task", "s0000e100:3"),
                runs(&thread, "s00000001:3"),
            ],
            [false, scoped]
        );
        assert_eq!(result.is_error, Some(true));
    }
    app_scope::leave(&thread);
    forget_reads(&thread);
}

/// The check holds whatever the task: it looks at no task's app, only at JT's identity.
#[test]
fn a_call_targeting_jts_pid_is_refused_for_every_task() {
    let jt = app_scope::JtApp::new(Some("com.jtwingman.jt".to_string()), Some(4242));
    let unnamed = app_scope::JtApp::new(/*bundle_id*/ None, /*pid*/ None);
    let apps = json!({"apps": [
        {"pid": 4242, "name": "JT", "bundle_id": "com.jtwingman.jt"},
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
    ]});
    assert_eq!(
        [
            check_jt_target(
                &jt,
                "click",
                &json!({"pid": 4242, "x": 1, "y": 1}),
                None,
                None
            ),
            check_jt_target(&jt, "get_window_state", &json!({"pid": 4242}), None, None),
            check_jt_target(&jt, "kill_app", &json!({"pid": 4242}), None, None),
            check_jt_target(
                &jt,
                "invoke_menu",
                &json!({"pid": 4242, "window_id": 7, "path": ["JT", "Quit JT"]}),
                None,
                None
            ),
            check_jt_target(
                &jt,
                "set_window_frame",
                &json!({"pid": 4242, "window_id": 7, "x": 0, "y": 0, "width": 9, "height": 9}),
                None,
                None
            ),
            // The driver reads a pid given as text.
            check_jt_target(
                &jt,
                "click",
                &json!({"pid": "4242", "x": 1, "y": 1}),
                Some(&apps),
                None
            ),
            // A batch's own target is its steps' target, and a step may name its own.
            check_jt_target(
                &jt,
                "run_steps",
                &json!({"pid": 4242, "steps": [{"tool": "click", "args": {"element_token": "a"}}]}),
                None,
                None
            ),
            check_jt_target(
                &jt,
                "run_steps",
                &json!({"steps": [{"click": {"pid": 4242, "element_token": "a"}}]}),
                None,
                None
            ),
            // Without JT's pid from JT.app, the driver's list tells it by JT's bundle id.
            check_jt_target(
                &unnamed,
                "type_text",
                &json!({"pid": 4242, "text": "hi"}),
                Some(&apps),
                None
            ),
            // Another app's pid, and calls that target no process, go on to the other checks.
            check_jt_target(
                &jt,
                "click",
                &json!({"pid": 10, "x": 1, "y": 1}),
                Some(&apps),
                None
            ),
            check_jt_target(&jt, "list_apps", &json!({}), None, None),
            // Without JT's pid or the driver's list, nothing tells the pid is not JT's.
            check_jt_target(
                &unnamed,
                "click",
                &json!({"pid": 4242, "x": 1, "y": 1}),
                None,
                None
            ),
        ],
        [
            jt_targeted(),
            jt_targeted(),
            jt_targeted(),
            jt_targeted(),
            jt_targeted(),
            Gate::Refuse(
                "JT could not tell which app pid \"4242\" is, so this call was not sent: \
                 computer_use never acts on JT."
                    .to_string()
            ),
            jt_targeted(),
            jt_targeted(),
            jt_targeted(),
            Gate::Run,
            Gate::Run,
            Gate::Refuse(
                "JT could not tell which app pid 4242 is, so this call was not sent: \
                 computer_use never acts on JT."
                    .to_string()
            ),
        ]
    );
}

#[test]
fn a_call_naming_jts_bundle_id_is_refused() {
    let jt = app_scope::JtApp::new(Some("com.jtwingman.jt".to_string()), Some(4242));
    let apps = json!({"apps": [
        {"pid": 4242, "name": "Wingman", "bundle_id": "com.jtwingman.jt"},
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
    ]});
    let check =
        |tool: &str, arguments: Value| check_jt_target(&jt, tool, &arguments, Some(&apps), None);
    assert_eq!(
        [
            check(
                "run_steps",
                json!({"app": "com.jtwingman.jt", "steps": [{"tool": "click", "args": {"x": 1, "y": 1}}]})
            ),
            check("bring_to_front", json!({"bundle_id": "com.jtwingman.jt"})),
            check("set_value", json!({"app_name": "JT", "value": "x"})),
            // A name the driver lists as JT's bundle id.
            check(
                "run_steps",
                json!({"steps": [{"tool": "click", "args": {"app": "Wingman", "x": 1, "y": 1}}]})
            ),
            check("bring_to_front", json!({"bundle_id": "com.apple.Notes"})),
        ],
        [
            jt_targeted(),
            jt_targeted(),
            jt_targeted(),
            jt_targeted(),
            Gate::Run,
        ]
    );
}

/// A call the guard cannot tell is not aimed at JT is refused for every task: desktop-wide input,
/// a window whose owner is JT or unknown, and a pid with no app list to tell it by.
#[test]
fn a_call_that_may_land_on_jt_is_refused_for_every_task() {
    let jt = app_scope::JtApp::new(/*bundle_id*/ None, /*pid*/ None);
    let apps = json!({"apps": [
        {"pid": 4242, "name": "JT", "bundle_id": "com.jtwingman.jt"},
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
    ]});
    let windows = json!({"windows": [
        {"window_id": 7, "pid": 4242, "app_name": "JT", "title": ""},
        {"window_id": 8, "pid": 10, "app_name": "Notes", "title": "Groceries"},
    ]});
    let check = |tool: &str, arguments: Value| {
        check_jt_target(&jt, tool, &arguments, Some(&apps), Some(&windows))
    };
    let desktop = Gate::Refuse(
        "Input over the whole desktop can land on JT's own windows, and computer_use never acts \
         on JT. Target the app's window by its pid. It was not sent."
            .to_string(),
    );
    assert_eq!(
        [
            check("click", json!({"scope": "desktop", "x": 900, "y": 40})),
            check(
                "click",
                json!({"target": {"kind": "desktop", "display_id": "primary"}, "x": 9, "y": 4})
            ),
            check(
                "run_steps",
                json!({"steps": [{"tool": "click", "args": {"scope": "desktop", "x": 1, "y": 1}}]})
            ),
            // A window given by its id alone is the app's that owns it.
            check("click", json!({"window_id": 7, "x": 10, "y": 10})),
            check("click", json!({"window_id": 9, "x": 10, "y": 10})),
            check("click", json!({"window_id": 8, "x": 10, "y": 10})),
            check(
                "click",
                json!({"pid": 10, "window_id": 8, "x": 10, "y": 10})
            ),
            // Without the window list, a window alone cannot be told.
            check_jt_target(
                &jt,
                "click",
                &json!({"window_id": 8, "x": 10, "y": 10}),
                Some(&apps),
                None
            ),
            // Without the app list, a pid cannot be told.
            check_jt_target(&jt, "get_window_state", &json!({"pid": 10}), None, None),
            // Reads of the whole desktop, and tools that target no process, are not input.
            check("get_desktop_state", json!({"scope": "desktop"})),
            check("list_windows", json!({})),
        ],
        [
            desktop.clone(),
            desktop.clone(),
            desktop,
            jt_targeted(),
            Gate::Refuse(
                "JT could not tell whose window 9 is, so this call was not sent: computer_use \
                 never acts on JT. Pass the app's pid with it."
                    .to_string()
            ),
            Gate::Run,
            Gate::Run,
            Gate::Refuse(
                "JT could not tell whose window 8 is, so this call was not sent: computer_use \
                 never acts on JT. Pass the app's pid with it."
                    .to_string()
            ),
            Gate::Refuse(
                "JT could not tell which app pid 10 is, so this call was not sent: computer_use \
                 never acts on JT."
                    .to_string()
            ),
            Gate::Run,
            Gate::Run,
        ]
    );
}

#[test]
fn nothing_is_sent_to_jt_apps_driver_while_jt_app_is_closed() {
    assert_eq!(
        [
            check_driver_reachable(/*jt_app_driver*/ true, /*attached*/ false),
            check_driver_reachable(/*jt_app_driver*/ true, /*attached*/ true),
            // A driver the conversation's settings name does not depend on JT.app.
            check_driver_reachable(/*jt_app_driver*/ false, /*attached*/ false),
        ],
        [
            Gate::Refuse(JT_APP_CLOSED.to_string()),
            Gate::Run,
            Gate::Run,
        ]
    );
}

#[test]
fn an_action_cut_off_when_jt_app_goes_is_unknown_and_never_replayed() {
    let click = json!({ "element_token": "send" });
    let look = json!({});
    let lost = CallToolResult::from_error_text("tool call error: Transport closed".to_string());
    let refused_by_driver = CallToolResult::from_error_text("No such element.".to_string());
    let timed_out = CallToolResult::from_error_text(
        "tool call error: timed out awaiting tools/call after 30s".to_string(),
    );
    let done = CallToolResult::from_error_text(String::new());
    let done = CallToolResult {
        is_error: Some(false),
        ..done
    };
    let text = |result: Option<CallToolResult>| {
        result.map(|result| {
            result.content[0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
    };

    let closed_mid_click = text(cut_off(false, "click", &click, &lost));
    let failed_while_attached = text(cut_off(true, "click", &click, &lost));
    let closed_mid_look = text(cut_off(false, "get_window_state", &look, &lost));

    assert!(
        closed_mid_click
            .as_deref()
            .is_some_and(|text| text.starts_with(OUTCOME_UNKNOWN)
                && text.contains("JT.app closed")
                && text.contains("Do not repeat it")),
        "{closed_mid_click:?}"
    );
    assert!(
        failed_while_attached
            .as_deref()
            .is_some_and(|text| text.starts_with(OUTCOME_UNKNOWN)
                && text.contains("the connection to the desktop driver failed")),
        "{failed_while_attached:?}"
    );
    assert_eq!(closed_mid_look.as_deref(), Some(JT_APP_CLOSED));
    assert_eq!(
        [
            // The driver answered: the action failed, whether or not JT.app is still there.
            text(cut_off(true, "click", &click, &refused_by_driver)),
            text(cut_off(false, "click", &click, &refused_by_driver)),
            // A timeout is `after_driver_call`'s.
            text(cut_off(false, "click", &click, &timed_out)),
            text(cut_off(false, "click", &click, &done)),
        ],
        [None, None, None, None]
    );
    assert_eq!(
        [
            action_outcome(
                CUA_DRIVER_SERVER,
                true,
                closed_mid_click.as_deref().unwrap_or_default()
            ),
            action_outcome(CUA_DRIVER_SERVER, true, "No such element."),
            // The worker's own report reads the call's result before it is rewritten.
            action_outcome(
                CUA_DRIVER_SERVER,
                true,
                "tool call error: tool call failed for `cua_driver/click`\n\nCaused by:\n    \
                 Transport closed",
            ),
        ],
        [
            ActionOutcome::Unknown,
            ActionOutcome::Failed,
            ActionOutcome::Unknown
        ]
    );
}

/// When the user's approval of the draft below was given: it holds 30 minutes.
const APPROVED_AT: i64 = 1_800_000_000_000;

/// A message the user approved: its subject and its two-line body.
fn approved_draft() -> ApprovedDraft {
    ApprovedDraft {
        values: vec![
            "Re: keys".to_string(),
            "See you at 6.\nBring the keys.".to_string(),
        ],
        expires_at: APPROVED_AT + 30 * 60 * 1000,
    }
}

#[test]
fn after_an_approved_draft_only_its_text_is_typed() {
    let draft = approved_draft();
    let now = APPROVED_AT + 60_000;
    let gate = |tool: &str, arguments: Value| {
        check_driver_call_under(tool, &arguments, Some(&draft), now, &Front::Unknown)
    };
    let refused = Gate::Refuse(NOT_THE_APPROVED_DRAFT.to_string());

    assert_eq!(
        [
            gate("type_text", json!({ "text": "Re: keys" })),
            gate(
                "set_value",
                json!({ "element_token": "s1", "value": "Re: keys" })
            ),
            gate("type_text_chars", json!({ "text": "Re: keys\n" })),
            gate("click", json!({ "element_token": "send" })),
            // Another text, a changed one, or a field typed in pieces.
            gate("type_text", json!({ "text": "Re: the keys" })),
            gate(
                "type",
                json!({ "text": "See you at 7.\nBring the keys.\n" })
            ),
            gate("type_text", json!({ "text": "See you at 6." })),
            gate("set", json!({ "value": "Re: keys\n\n" })),
            // In a batch, one changed step refuses the whole call.
            gate(
                "run_steps",
                json!({ "steps": [
                    { "type_text": { "text": "Re: keys" } },
                    { "tool": "type_text", "args": { "text": "PS: call me" } },
                ] }),
            ),
        ],
        [
            Gate::Run,
            Gate::Run,
            Gate::Run,
            Gate::Run,
            refused.clone(),
            refused.clone(),
            refused.clone(),
            refused.clone(),
            refused,
        ]
    );
    // Without an approved draft, typing is as before.
    assert_eq!(
        check_driver_call_under(
            "type_text",
            &json!({ "text": "Re: the keys" }),
            /*draft*/ None,
            now,
            &Front::Unknown
        ),
        Gate::Run
    );
}

#[test]
fn an_approved_drafts_line_break_needs_no_second_confirmation() {
    let draft = approved_draft();
    let now = APPROVED_AT + 60_000;
    let body = json!({ "text": "See you at 6.\nBring the keys.\n" });

    assert_eq!(
        [
            check_driver_call_under("type_text", &body, Some(&draft), now, &Front::Unknown),
            check_driver_call_under(
                "run_steps",
                &json!({ "steps": [
                    { "set_value": { "value": "Re: keys" } },
                    { "type_text": { "text": "See you at 6.\nBring the keys." } },
                ] }),
                Some(&draft),
                now,
                &Front::Unknown
            ),
        ],
        [Gate::Run, Gate::Run]
    );
    // Without the approval, the same line break waits for the user.
    assert!(matches!(
        check_driver_call("type_text", &body),
        Gate::Confirm(_)
    ));
    // Bringing the app to the front still asks: the draft approved the text, not that.
    assert!(matches!(
        check_driver_call_under(
            "type_text",
            &json!({ "text": "Re: keys", "delivery_mode": "foreground" }),
            Some(&draft),
            now,
            &Front::Unknown
        ),
        Gate::Confirm(_)
    ));
}

#[test]
fn an_approved_draft_covers_nothing_after_it_expires() {
    let draft = approved_draft();
    let expired = draft.expires_at;

    assert_eq!(
        [
            check_driver_call_under(
                "type_text",
                &json!({ "text": "See you at 6.\nBring the keys.\n" }),
                Some(&draft),
                draft.expires_at - 1,
                &Front::Unknown
            ),
            check_driver_call_under(
                "type_text",
                &json!({ "text": "See you at 6.\nBring the keys.\n" }),
                Some(&draft),
                expired,
                &Front::Unknown
            ),
        ],
        [
            Gate::Run,
            // Asked again, as any typed line break is.
            Gate::Confirm(
                "Type text with a line break, which may send or submit it: See you at 6.\nBring \
                 the keys.\n"
                    .to_string()
            ),
        ]
    );
    // Nor does it hold the task to its text any more.
    assert_eq!(
        check_driver_call_under(
            "type_text",
            &json!({ "text": "Re: the keys" }),
            Some(&draft),
            expired,
            &Front::Unknown
        ),
        Gate::Run
    );
}

/// While a draft's approval holds, a paste never reaches the app: JT cannot see the clipboard's
/// text. Without an approval that holds, pasting is as before.
#[test]
fn after_an_approved_draft_nothing_is_pasted() {
    let draft = approved_draft();
    let now = APPROVED_AT + 60_000;
    let gate = |tool: &str, arguments: Value| {
        check_driver_call_under(tool, &arguments, Some(&draft), now, &Front::Unknown)
    };
    let pasted = Gate::Refuse(PASTE_UNDER_A_DRAFT.to_string());

    assert_eq!(
        [
            gate("hotkey", json!({ "pid": 10, "keys": ["cmd", "v"] })),
            gate(
                "press_key",
                json!({ "pid": 10, "key": "V", "modifiers": ["command"] })
            ),
            gate(
                "run_steps",
                json!({ "pid": 10, "steps": [{ "hotkey": { "keys": ["cmd", "v"] } }] })
            ),
            gate(
                "invoke_menu",
                json!({ "pid": 10, "window_id": 1, "path": ["Edit", "Paste and Match Style"] })
            ),
            gate(
                "run_steps",
                json!({ "pid": 10, "steps": [{ "tool": "hotkey", "keys": ["cmd", "v"] }] })
            ),
            // The driver also takes a menu path as text, and under other names.
            gate(
                "invoke_menu",
                json!({ "pid": 10, "window_id": 1, "path": "Edit > Paste" })
            ),
            gate(
                "invoke_menu",
                json!({ "pid": 10, "window_id": 1, "path": "[\"Edit\",\"Paste\"]" })
            ),
            gate(
                "invoke_menu",
                json!({ "pid": 10, "window_id": 1, "menu_path": ["Edit", "Paste"] })
            ),
            // Copying, and other keys and menu items, are not pastes.
            gate("hotkey", json!({ "pid": 10, "keys": ["cmd", "c"] })),
            gate(
                "invoke_menu",
                json!({ "pid": 10, "window_id": 1, "path": ["Edit", "Copy"] })
            ),
            check_driver_call_under(
                "hotkey",
                &json!({ "pid": 10, "keys": ["cmd", "v"] }),
                Some(&draft),
                draft.expires_at,
                &Front::Unknown
            ),
            check_driver_call("hotkey", &json!({ "pid": 10, "keys": ["cmd", "v"] })),
        ],
        [
            pasted.clone(),
            pasted.clone(),
            pasted.clone(),
            pasted.clone(),
            pasted.clone(),
            pasted.clone(),
            pasted.clone(),
            pasted,
            Gate::Run,
            Gate::Run,
            Gate::Run,
            Gate::Run,
        ]
    );
}
