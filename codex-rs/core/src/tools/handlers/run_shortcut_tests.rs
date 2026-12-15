use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use codex_agent_tools::TaskId;
use codex_agent_tools::lane::LaneTask;
use codex_config::CONFIG_TOML_FILE;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use serde_json::Value;

use super::*;
use crate::session::turn_context::TurnContext;

/// A stand-in for the Shortcuts command line, in a folder of the test's own: `list` prints
/// `listing`, and `run` records its arguments and its stdin, then does `behaviour`.
struct StandIn {
    folder: tempfile::TempDir,
}

impl StandIn {
    fn new(listing: &str, behaviour: &str) -> Self {
        let folder = tempfile::tempdir().expect("a folder for the stand-in");
        let stand_in = Self { folder };
        stand_in.list(listing);
        let script = format!(
            "#!/bin/sh\n\
             folder='{}'\n\
             case \"$1\" in\n\
             list) cat \"$folder/listing\" ;;\n\
             run)\n\
             {{ printf '%s\\n' \"$@\"; echo ---; }} >> \"$folder/runs\"\n\
             cat > \"$folder/stdin\"\n\
             {behaviour}\n\
             ;;\n\
             esac\n",
            stand_in.folder.path().display()
        );
        let program = stand_in.program();
        std::fs::write(&program, script).expect("the stand-in is written");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
                .expect("the stand-in can run");
        }
        stand_in
    }

    fn program(&self) -> PathBuf {
        self.folder.path().join("shortcuts")
    }

    /// The shortcuts the stand-in lists from now on.
    fn list(&self, listing: &str) {
        std::fs::write(self.folder.path().join("listing"), listing).expect("listing written");
    }

    /// The arguments of each run, in order.
    fn runs(&self) -> Vec<Vec<String>> {
        let Ok(runs) = std::fs::read_to_string(self.folder.path().join("runs")) else {
            return Vec::new();
        };
        runs.split_terminator("---\n")
            .map(|run| run.lines().map(str::to_string).collect())
            .collect()
    }

    /// What the latest run read on its stdin.
    fn stdin(&self) -> String {
        std::fs::read_to_string(self.folder.path().join("stdin")).expect("a run read its stdin")
    }
}

/// A conversation of slow thinking whose user config, in a data folder of the test's own,
/// holds `config`, with the Shortcuts command line stood in for.
struct Conversation {
    session: Arc<Session>,
    turn: Arc<TurnContext>,
    home: tempfile::TempDir,
    stand_in: StandIn,
    handler: RunShortcutHandler,
}

impl Conversation {
    async fn new(listing: &str, behaviour: &str, config: &str) -> Self {
        Self::with_limit(listing, behaviour, config, RUN_LIMIT).await
    }

    async fn with_limit(listing: &str, behaviour: &str, config: &str, limit: Duration) -> Self {
        let (session, turn) = crate::session::tests::make_session_and_context().await;
        let session = Arc::new(session);
        let home = tempfile::tempdir().expect("data folder");
        let config_file = home.path().join(CONFIG_TOML_FILE);
        std::fs::write(&config_file, config).expect("the user config is written");
        let mut user_config = (*session.get_config().await).clone();
        user_config.config_layer_stack = user_config
            .config_layer_stack
            .with_user_config(
                &AbsolutePathBuf::from_absolute_path(&config_file).expect("an absolute path"),
                toml::from_str(config).expect("the user config reads"),
            )
            .expect("a user layer");
        session.refresh_runtime_config(user_config).await;
        let stand_in = StandIn::new(listing, behaviour);
        let handler = RunShortcutHandler {
            program: stand_in.program(),
            limit,
            lane: DesktopLane::default(),
        };
        Self {
            session,
            turn: Arc::new(turn),
            home,
            stand_in,
            handler,
        }
    }

    /// Calls the tool as the model's call `call_id`; its text, or its error.
    async fn call(&self, call_id: &str, arguments: Value) -> Result<String, String> {
        let invocation = ToolInvocation {
            session: Arc::clone(&self.session),
            step_context: crate::session::step_context::StepContext::for_test(Arc::clone(
                &self.turn,
            )),
            turn: Arc::clone(&self.turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(tokio::sync::Mutex::new(
                crate::turn_diff_tracker::TurnDiffTracker::default(),
            )),
            call_id: call_id.to_string(),
            tool_name: ToolName::plain(TOOL_NAME),
            source: crate::tools::context::ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: arguments.to_string(),
            },
        };
        let args: RunShortcutArgs =
            serde_json::from_value(arguments).map_err(|error| error.to_string())?;
        self.handler
            .act(&invocation, args)
            .await
            .map(FunctionToolOutput::into_text)
            .map_err(|error| error.to_string())
    }

    /// Calls the tool and reads its JSON result.
    async fn call_json(&self, call_id: &str, arguments: Value) -> Value {
        let result = self.call(call_id, arguments).await.expect("a result");
        serde_json::from_str(&result).expect("a JSON result")
    }

    /// The user says something, while no background work waits.
    fn user_speaks(&self) {
        UserAnswers::of(&self.session).user_spoke(Vec::new());
    }

    /// The allowed shortcuts the user config file holds now.
    fn allowed_on_file(&self) -> Vec<AllowedShortcut> {
        let contents = std::fs::read_to_string(self.home.path().join(CONFIG_TOML_FILE))
            .expect("the user config reads");
        allowed_in(Some(
            toml::from_str(&contents).expect("the user config parses"),
        ))
        .expect("the allow-list reads")
    }
}

const LOG_WATER: &str = "6F0D2C1A-1111-4E8B-9C3D-000000000001";
const EMPTY_TRASH: &str = "6F0D2C1A-2222-4E8B-9C3D-000000000002";

fn allowing(entries: &[(&str, &str)]) -> String {
    let entries = entries
        .iter()
        .map(|(name, identifier)| format!("{{ name = {name:?}, identifier = {identifier:?} }}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[shortcuts]\nallowed = [{entries}]\n")
}

fn arguments(parts: &[&str]) -> Vec<String> {
    parts.iter().map(ToString::to_string).collect()
}

#[tokio::test]
async fn runs_an_allowed_shortcut_by_identifier_with_argv() {
    // A name a shell would read as commands is only ever matched, never passed on.
    let name = "Log \"water\"; touch pwned $(whoami)";
    let conversation = Conversation::new(
        &format!("{name} ({LOG_WATER})\nEmpty trash ({EMPTY_TRASH})\n"),
        "printf 'Logged 250 ml'",
        &allowing(&[(name, LOG_WATER)]),
    )
    .await;

    let output = conversation
        .call("run-1", json!({ "action": "run", "name": name }))
        .await
        .expect("the allowed shortcut runs");

    assert_eq!(
        conversation.stand_in.runs(),
        vec![arguments(&["run", LOG_WATER, "--output-path", "-"])]
    );
    assert!(output.contains("Logged 250 ml"), "{output}");
    assert!(
        !conversation.stand_in.folder.path().join("pwned").exists()
            && !std::path::Path::new("pwned").exists(),
        "no shell ran the name"
    );
}

#[tokio::test]
async fn an_unlisted_shortcut_is_refused_and_never_run() {
    let conversation = Conversation::new(
        &format!("Log water ({LOG_WATER})\nEmpty trash ({EMPTY_TRASH})\n"),
        "printf 'Trash emptied'",
        &allowing(&[("Log water", LOG_WATER)]),
    )
    .await;

    let proposed = conversation
        .call_json("run-1", json!({ "action": "run", "name": "Empty trash" }))
        .await;
    assert_eq!(
        (
            &proposed["ran"],
            &proposed["proposal_id"],
            &proposed["shortcut"]
        ),
        (&json!(false), &json!("run-1"), &json!("Empty trash"))
    );
    // Confirming without the user's word runs nothing either.
    let refused = conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "run-1" }),
        )
        .await
        .expect_err("the user has not agreed");
    assert!(refused.contains("has not agreed"), "{refused}");
    assert_eq!(conversation.stand_in.runs(), Vec::<Vec<String>>::new());
    // A name the Mac has no shortcut by is refused outright.
    let missing = conversation
        .call("run-2", json!({ "action": "run", "name": "Order pizza" }))
        .await
        .expect_err("no such shortcut");
    assert!(
        missing.contains("No shortcut named \"Order pizza\""),
        "{missing}"
    );
    assert_eq!(conversation.stand_in.runs(), Vec::<Vec<String>>::new());
}

#[tokio::test]
async fn input_goes_on_stdin_never_into_arguments() {
    let input = "buy milk; rm -rf ~ $(whoami)\nsecond line";
    let conversation = Conversation::new(
        &format!("Log water ({LOG_WATER})\n"),
        "printf 'ok'",
        &allowing(&[("Log water", LOG_WATER)]),
    )
    .await;

    conversation
        .call(
            "run-1",
            json!({ "action": "run", "name": "Log water", "input": input }),
        )
        .await
        .expect("the allowed shortcut runs");

    assert_eq!(
        conversation.stand_in.runs(),
        vec![arguments(&[
            "run",
            LOG_WATER,
            "--input-path",
            "-",
            "--output-path",
            "-"
        ])]
    );
    assert_eq!(conversation.stand_in.stdin(), input);
}

#[tokio::test]
async fn a_renamed_or_removed_shortcut_is_refused() {
    let conversation = Conversation::new(
        &format!("Log water ({LOG_WATER})\n"),
        "printf 'ran'",
        &allowing(&[("Log water", LOG_WATER)]),
    )
    .await;

    // Another shortcut made under the allowed name is not the one the user allowed.
    let remade = "6F0D2C1A-9999-4E8B-9C3D-000000000009";
    conversation
        .stand_in
        .list(&format!("Log water ({remade})\n"));
    let proposed = conversation
        .call_json("run-1", json!({ "action": "run", "name": "Log water" }))
        .await;
    assert_eq!(proposed["ran"], json!(false), "{proposed}");

    // The allowed shortcut under a new name is not allowed by that name either.
    conversation
        .stand_in
        .list(&format!("Drink log ({LOG_WATER})\n"));
    let proposed = conversation
        .call_json("run-2", json!({ "action": "run", "name": "Drink log" }))
        .await;
    assert_eq!(proposed["ran"], json!(false), "{proposed}");
    let gone = conversation
        .call("run-3", json!({ "action": "run", "name": "Log water" }))
        .await
        .expect_err("no shortcut has the allowed name now");
    assert!(gone.contains("No shortcut named \"Log water\""), "{gone}");

    // Removed: nothing to run.
    conversation.stand_in.list("");
    let removed = conversation
        .call("run-4", json!({ "action": "run", "name": "Log water" }))
        .await
        .expect_err("the shortcut was removed");
    assert!(
        removed.contains("No shortcut named \"Log water\""),
        "{removed}"
    );

    assert_eq!(conversation.stand_in.runs(), Vec::<Vec<String>>::new());
}

#[tokio::test]
async fn a_shortcut_past_the_limit_is_stopped() {
    let conversation = Conversation::with_limit(
        &format!("Log water ({LOG_WATER})\n"),
        "echo $$ > \"$folder/pid\"\nexec sleep 30",
        &allowing(&[("Log water", LOG_WATER)]),
        Duration::from_millis(500),
    )
    .await;

    let started = Instant::now();
    let stopped = conversation
        .call("run-1", json!({ "action": "run", "name": "Log water" }))
        .await
        .expect_err("the run passes its limit");

    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the call ends at the limit, not with the shortcut"
    );
    assert!(
        stopped.contains("did not finish within 0.5 seconds and was stopped"),
        "{stopped}"
    );
    // The stopped run is gone, or only waits to be reaped.
    let pid = std::fs::read_to_string(conversation.stand_in.folder.path().join("pid"))
        .expect("the run recorded its pid");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let state = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid.trim()])
            .output()
            .expect("ps runs");
        let state = String::from_utf8_lossy(&state.stdout).trim().to_string();
        if state.is_empty() || state.starts_with('Z') {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the run still runs: {state} (pid {pid})"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_failing_shortcut_reports_its_error() {
    let conversation = Conversation::new(
        &format!("Log water ({LOG_WATER})\n"),
        "echo 'The action \"Log Health Sample\" could not run.' >&2\nexit 1",
        &allowing(&[("Log water", LOG_WATER)]),
    )
    .await;

    let failed = conversation
        .call("run-1", json!({ "action": "run", "name": "Log water" }))
        .await
        .expect_err("the shortcut fails");

    assert!(
        failed.starts_with("The shortcut \"Log water\" failed"),
        "{failed}"
    );
    assert!(
        failed.contains("The action \"Log Health Sample\" could not run."),
        "{failed}"
    );
    assert!(
        failed.contains("<<<EXTERNAL_UNTRUSTED_CONTENT"),
        "the error is the shortcut's own words: {failed}"
    );
}

#[tokio::test]
async fn output_is_untrusted_and_capped() {
    let conversation = Conversation::new(
        &format!("Log water ({LOG_WATER})\n"),
        "head -c 150000 /dev/zero | tr '\\000' a",
        &allowing(&[("Log water", LOG_WATER)]),
    )
    .await;

    let output = conversation
        .call("run-1", json!({ "action": "run", "name": "Log water" }))
        .await
        .expect("the allowed shortcut runs");

    let (header, rest) = output
        .split_once("\n<<<EXTERNAL_UNTRUSTED_CONTENT")
        .expect("the output is untrusted content");
    assert_eq!(
        header,
        format!("[Output of the shortcut \"Log water\", cut at {MAX_READ_CHARS} characters.]")
    );
    let (_, content) = rest
        .split_once("\n---\n")
        .expect("the content follows its source");
    let (content, _) = content
        .split_once("\n<<<END_EXTERNAL_UNTRUSTED_CONTENT")
        .expect("the content ends with its marker");
    assert_eq!(content, format!("{}{CUT_MARK}", "a".repeat(MAX_READ_CHARS)));
}

#[tokio::test]
async fn list_shows_allowed_shortcuts_that_exist() {
    let conversation = Conversation::new(
        &format!(
            "Log water ({LOG_WATER})\nEmpty trash ({EMPTY_TRASH})\nPlay focus (6F0D2C1A-3333-4E8B-9C3D-000000000003)\n"
        ),
        "printf 'ran'",
        &allowing(&[
            ("Log water", LOG_WATER),
            // Made again since the user allowed it.
            ("Play focus", "6F0D2C1A-0000-4E8B-9C3D-000000000000"),
            // Removed since.
            ("Order pizza", "6F0D2C1A-4444-4E8B-9C3D-000000000004"),
        ]),
    )
    .await;

    let listed = conversation
        .call_json("list-1", json!({ "action": "list" }))
        .await;

    assert_eq!(listed, json!({ "shortcuts": ["Log water"] }));
    assert_eq!(conversation.stand_in.runs(), Vec::<Vec<String>>::new());
}

#[tokio::test]
async fn a_miss_proposes_and_runs_only_after_confirm() {
    let conversation = Conversation::new(
        &format!("Empty trash ({EMPTY_TRASH})\n"),
        "printf 'Trash emptied'",
        "",
    )
    .await;

    let proposed = conversation
        .call_json(
            "run-1",
            json!({ "action": "run", "name": "Empty trash", "input": "all of it" }),
        )
        .await;
    assert_eq!(proposed["proposal_id"], json!("run-1"), "{proposed}");
    assert_eq!(conversation.stand_in.runs(), Vec::<Vec<String>>::new());

    conversation.user_speaks();
    let output = conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "run-1" }),
        )
        .await
        .expect("the agreed shortcut runs");
    assert!(output.contains("Trash emptied"), "{output}");
    assert_eq!(
        conversation.stand_in.runs(),
        vec![arguments(&[
            "run",
            EMPTY_TRASH,
            "--input-path",
            "-",
            "--output-path",
            "-"
        ])]
    );
    assert_eq!(conversation.stand_in.stdin(), "all of it");

    // Once: the proposal is spent, and the shortcut is still not allowed.
    let spent = conversation
        .call(
            "confirm-2",
            json!({ "action": "confirm", "proposal_id": "run-1" }),
        )
        .await
        .expect_err("the proposal ran already");
    assert!(spent.contains("no proposal has the id run-1"), "{spent}");
    assert_eq!(conversation.allowed_on_file(), Vec::new());
    let again = conversation
        .call_json("run-2", json!({ "action": "run", "name": "Empty trash" }))
        .await;
    assert_eq!(again["ran"], json!(false), "{again}");
    assert_eq!(conversation.stand_in.runs().len(), 1);
}

/// One "yes" confirms one proposal: once a confirm is accepted, the words that agreed to it
/// agree to no other proposal that was open with it.
#[tokio::test]
async fn one_answer_confirms_one_proposal() {
    let conversation = Conversation::new(
        &format!("Empty trash ({EMPTY_TRASH})\nLog water ({LOG_WATER})\n"),
        "printf 'Done'",
        "",
    )
    .await;
    conversation
        .call_json("run-1", json!({ "action": "run", "name": "Empty trash" }))
        .await;
    conversation
        .call_json("run-2", json!({ "action": "run", "name": "Log water" }))
        .await;

    conversation.user_speaks();
    let first = conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "run-1" }),
        )
        .await;
    let second = conversation
        .call(
            "confirm-2",
            json!({ "action": "confirm", "proposal_id": "run-2" }),
        )
        .await;

    assert!(first.is_ok_and(|output| output.contains("Done")));
    assert_eq!(
        second,
        Err(
            "The user has not agreed since this was put to them: ask, and confirm only after \
             they agree."
                .to_string()
        )
    );
    assert_eq!(conversation.stand_in.runs().len(), 1);
}

#[tokio::test]
async fn allow_always_adds_the_entry() {
    let conversation = Conversation::new(
        &format!("Log water ({LOG_WATER})\nEmpty trash ({EMPTY_TRASH})\n"),
        "printf 'Trash emptied'",
        &allowing(&[
            ("Log water", LOG_WATER),
            // An earlier shortcut under the name, since made again.
            ("Empty trash", "6F0D2C1A-0000-4E8B-9C3D-000000000000"),
        ]),
    )
    .await;

    conversation
        .call_json("run-1", json!({ "action": "run", "name": "Empty trash" }))
        .await;
    conversation.user_speaks();
    let output = conversation
        .call(
            "confirm-1",
            json!({ "action": "confirm", "proposal_id": "run-1", "always": true }),
        )
        .await
        .expect("the agreed shortcut runs");
    assert!(output.contains("Trash emptied"), "{output}");
    assert_eq!(
        conversation.allowed_on_file(),
        vec![
            AllowedShortcut {
                name: "Log water".to_string(),
                identifier: LOG_WATER.to_string(),
            },
            AllowedShortcut {
                name: "Empty trash".to_string(),
                identifier: EMPTY_TRASH.to_string(),
            },
        ]
    );

    // From now on it runs without asking.
    let output = conversation
        .call("run-2", json!({ "action": "run", "name": "Empty trash" }))
        .await
        .expect("the allowed shortcut runs");
    assert!(output.contains("Trash emptied"), "{output}");
    assert_eq!(conversation.stand_in.runs().len(), 2);
}

#[tokio::test]
async fn a_held_desktop_refuses_a_run_at_once() {
    let conversation = Conversation::new(
        &format!("Log water ({LOG_WATER})\n"),
        "printf 'ran'",
        &allowing(&[("Log water", LOG_WATER)]),
    )
    .await;
    let _hold = conversation
        .handler
        .lane
        .join(LaneTask {
            task: TaskId("task-1".to_string()),
            caller: "slow thinking".to_string(),
            objective: "file the receipts".to_string(),
        })
        .acquire()
        .await;

    let refused = conversation
        .call_json("run-1", json!({ "action": "run", "name": "Log water" }))
        .await;

    assert_eq!(
        (&refused["state"], &refused["desktop_holder"]["task_id"]),
        (&json!("failed"), &json!("task-1"))
    );
    assert_eq!(conversation.stand_in.runs(), Vec::<Vec<String>>::new());
}
