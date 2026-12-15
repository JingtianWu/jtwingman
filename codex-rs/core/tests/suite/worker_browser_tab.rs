#![allow(clippy::unwrap_used)]
//! A `computer_use` task for a browser opens its tab on the first call, however the call names
//! that browser, with nothing for the user to approve; and after an action it has not seen the
//! effect of, the task looks before it reports a failure. Once the user lets the browser come to
//! the front, it may for the rest of that task.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use codex_core::config::Config;
use codex_extension_api::ExtensionData;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::ToolContributor;
use codex_tools::JsonToolOutput;
use codex_tools::ToolCall;
use codex_tools::ToolExecutor;
use codex_tools::ToolExecutorFuture;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

/// Requests from the `computer_use` task (true) or from the conversation (false): only the task
/// offers its result tool.
struct FromTask(bool);

impl wiremock::Match for FromTask {
    fn matches(&self, request: &wiremock::Request) -> bool {
        String::from_utf8_lossy(&request.body).contains("_use_result\"") == self.0
    }
}

/// The desktop helper's `browser_action`, keeping the calls it is given.
#[derive(Clone, Default)]
struct StandInBrowser(Arc<Mutex<Vec<Value>>>);

impl<'call> ToolExecutor<ToolCall<'call>> for StandInBrowser {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("browser_action")
    }

    fn spec(&self) -> ToolSpec {
        let name = |name: &str| (name.to_string(), codex_tools::JsonSchema::string(None));
        ToolSpec::Function(codex_tools::FunctionTool {
            name: "browser_action".to_string(),
            description: "Performs one browser action.".to_string(),
            strict: false,
            deferred: false,
            parameters: codex_tools::JsonSchema::object(
                ["action", "url", "query", "open_in", "bundle_id"]
                    .map(name)
                    .into(),
                Some(vec!["action".to_string()]),
                /*additional_properties*/ None,
            ),
            output_schema: None,
        })
    }

    fn handle<'a>(&'a self, call: ToolCall<'call>) -> ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(async move {
            let arguments = serde_json::from_str(call.function_arguments()?).unwrap();
            self.0.lock().unwrap().push(arguments);
            Ok(Box::new(JsonToolOutput::with_success(
                json!({"state": "completed", "message": "Opened play2048.co in a new tab."}),
                Some(true),
            )) as Box<dyn codex_tools::ToolOutput>)
        })
    }
}

impl ToolContributor for StandInBrowser {
    fn tools(
        &self,
        _: &ExtensionData,
        _: &ExtensionData,
    ) -> Vec<Arc<dyn for<'call> ToolExecutor<ToolCall<'call>>>> {
        vec![Arc::new(self.clone())]
    }
}

fn reply(id: &str, event: Value) -> String {
    sse(vec![ev_response_created(id), event, ev_completed(id)])
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    reply(
        id,
        ev_function_call(&format!("call-{id}"), name, &arguments.to_string()),
    )
}

/// A call of the task's to the desktop driver.
fn driver(id: &str, tool: &str, arguments: Value) -> String {
    reply(
        id,
        ev_function_call_with_namespace(
            &format!("call-{id}"),
            "mcp__cua_driver",
            tool,
            &arguments.to_string(),
        ),
    )
}

struct Ran {
    /// The calls the desktop helper was given.
    browser: Vec<Value>,
    /// The task's own steps that reached the desktop driver, by tool.
    driver: Vec<String>,
    /// What the task's model read for each of its calls, in order.
    outputs: Vec<String>,
    /// What the user was asked, in order.
    asked: Vec<String>,
    /// How the task ended.
    message: String,
}

/// JT's handles for a confirmation's "Approve once" and "Reject".
const APPROVE_ONCE: &str = "1";
const REJECT: &str = "3";

/// Runs a `computer_use` task for `app` whose model takes `steps`, to its end. A step that
/// waited for the user would never end it.
async fn run(app: &str, steps: Vec<String>) -> Ran {
    run_answering(app, steps, &[], /*retries*/ 0).await
}

/// Runs a task as `run` does, with the user's `answers` to what it asks, in order; each time it
/// fails the user retries it, `retries` times.
async fn run_answering(app: &str, steps: Vec<String>, answers: &[&str], retries: usize) -> Ran {
    let server = start_mock_server().await;
    for step in steps {
        mount_sse_once_match(&server, FromTask(true), step).await;
    }
    let delegate = json!({
        "executor": "computer_use",
        "app": app,
        "instruction": "Open a new tab at play2048.co.",
    });
    mount_sse_once_match(&server, FromTask(false), call("m1", "delegate", delegate)).await;
    mount_sse_once_match(
        &server,
        FromTask(false),
        reply("m2", ev_assistant_message("msg-m2", "On it.")),
    )
    .await;
    let stand_in =
        codex_utils_cargo_bin::find_resource!("tests/fixtures/stand_in_cua_driver.py").unwrap();
    let apps = json!([
        {"pid": 10, "name": "Notes", "bundle_id": "com.apple.Notes"},
        {"pid": 30, "name": "Safari", "bundle_id": "com.apple.Safari"},
        {"pid": 40, "name": "Google Chrome", "bundle_id": "com.google.Chrome"},
    ]);
    let windows = json!([
        {"window_id": 7, "pid": 40, "title": "New Tab", "layer": 0, "z_index": 2,
         "is_on_screen": true},
        {"window_id": 8, "pid": 30, "title": "Start Page", "layer": 0, "z_index": 3,
         "is_on_screen": true},
    ]);
    let browser = StandInBrowser::default();
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    extensions.tool_contributor(Arc::new(browser.clone()));
    let test = test_codex()
        .with_extensions(Arc::new(extensions.build()))
        .with_pre_build_hook(move |home| {
            let config = format!(
                "[mcp_servers.cua_driver]\ncommand = \"python3\"\nargs = [\"-I\", {:?}]\n\
                 required = true\nstartup_timeout_sec = 10\n\n\
                 [mcp_servers.cua_driver.env]\nSTAND_IN_DRIVER_LOG = {:?}\n\
                 STAND_IN_DRIVER_APPS = {:?}\nSTAND_IN_DRIVER_WINDOWS = {:?}\n",
                stand_in.display().to_string(),
                home.join("driver.log").display().to_string(),
                apps.to_string(),
                windows.to_string(),
            );
            std::fs::write(home.join("config.toml"), config).expect("write config.toml");
        })
        .build_with_auto_env(&server)
        .await
        .unwrap();
    test.submit_turn("Play 2048 online.").await.unwrap();

    let manager = codex_core::executor_manager(test.codex_home_path(), None);
    // The stand-in driver's tools run as JT.app's own do, with no approval of the server's.
    let mut retry_config = test.config.clone();
    retry_config
        .permissions
        .approval_policy
        .set(codex_protocol::protocol::AskForApproval::Never)
        .unwrap();
    retry_config
        .permissions
        .set_permission_profile(codex_protocol::models::PermissionProfile::Disabled)
        .unwrap();
    let mut answers = answers.iter();
    let mut asked = Vec::new();
    let mut last_question = String::new();
    let message = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(record) = manager.list().unwrap().into_iter().next() {
                if let Some(question) = record.pending.first()
                    && question.id != last_question
                    && let Some(answer) = answers.next()
                {
                    asked.push(question.title.clone().unwrap_or_default());
                    last_question = question.id.clone();
                    manager
                        .respond(&record.id, &question.id, answer, /*draft_hash*/ None)
                        .unwrap();
                } else if record.attempt as usize > retries
                    && record.status == codex_executor::DelegationStatus::Idle
                    && let Some(message) = record.last_message
                {
                    return message;
                } else if record.attempt as usize <= retries
                    && matches!(
                        record.status,
                        codex_executor::DelegationStatus::Idle
                            | codex_executor::DelegationStatus::Failed
                    )
                    && record.last_message.is_some()
                {
                    codex_core::retry_work(
                        &test.thread_manager,
                        &retry_config,
                        &record.id,
                        record.status,
                    )
                    .await
                    .unwrap();
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the task never ended: {:?}", manager.list().unwrap()));
    let requests = server.received_requests().await.unwrap_or_default();
    let last: Value = requests
        .iter()
        .filter(|request| wiremock::Match::matches(&FromTask(true), request))
        .filter_map(|request| serde_json::from_slice(&request.body).ok())
        .next_back()
        .unwrap();
    Ran {
        browser: browser.0.lock().unwrap().clone(),
        driver: std::fs::read_to_string(test.codex_home_path().join("driver.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|call| !core_test_support::is_jts_own_driver_call(call))
            .map(|call| call["tool"].as_str().unwrap_or_default().to_string())
            .collect(),
        outputs: last["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .map(|item| item["output"].to_string())
            .collect(),
        asked,
        message,
    }
}

fn result(id: &str, state: &str, message: &str) -> String {
    call(
        id,
        "computer_use_result",
        json!({"state": state, "message": message}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_for_chrome_opens_its_tab_on_the_first_call() {
    skip_if_no_network!();
    let url = "https://play2048.co";
    let opened = json!({"action": "open_url", "url": url, "open_in": "open_tab",
                        "bundle_id": "com.google.Chrome", "window_id": 7});
    for first in [
        // No browser named.
        json!({"action": "open_url", "url": url, "open_in": "open_tab"}),
        // The right one, with the destination on the tab's own action.
        json!({"action": "open_tab", "url": url, "bundle_id": "com.google.Chrome"}),
    ] {
        let ran = run(
            "Google Chrome",
            vec![
                call("w1", "browser_action", first),
                driver("w2", "get_window_state", json!({"pid": 40})),
                result("w3", "completed", "2048 is open."),
            ],
        )
        .await;
        assert_eq!(
            (ran.browser, ran.driver),
            (vec![opened.clone()], vec!["get_window_state".to_string()])
        );
        assert!(ran.message.starts_with("2048 is open."), "{}", ran.message);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_browser_or_an_app_that_is_none_is_refused_with_what_to_send() {
    skip_if_no_network!();
    for (app, arguments, told) in [
        (
            "Google Chrome",
            json!({"action": "open_tab", "bundle_id": "com.apple.Safari"}),
            "send the same call with \\\\\\\"bundle_id\\\\\\\": \\\\\\\"com.google.Chrome\\\\\\\"",
        ),
        (
            "Notes",
            json!({"action": "open_tab"}),
            "Act on Notes's own windows with the desktop driver's tools",
        ),
    ] {
        let ran = run(
            app,
            vec![
                call("w1", "browser_action", arguments),
                // Nothing was sent, so the failure is reported at once.
                result("w2", "failed", "I couldn't open a tab."),
            ],
        )
        .await;
        assert_eq!(ran.browser, Vec::<Value>::new());
        assert!(
            ran.outputs[0]
                .replace('\\', "")
                .contains(&told.replace('\\', "")),
            "{}",
            ran.outputs[0]
        );
        assert!(
            ran.message.starts_with("I couldn't open a tab."),
            "{}",
            ran.message
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_after_an_unseen_action_waits_for_one_look() {
    skip_if_no_network!();
    let ran = run(
        "Google Chrome",
        vec![
            driver("w1", "hotkey", json!({"keys": ["cmd", "t"]})),
            result("w2", "failed", "No tab could be opened."),
            driver("w3", "get_window_state", json!({"pid": 40})),
            result("w4", "completed", "The new tab is open."),
        ],
    )
    .await;
    assert_eq!(ran.driver, vec!["hotkey", "get_window_state"]);
    assert!(
        ran.outputs[1].contains("you have not looked since"),
        "{}",
        ran.outputs[1]
    );
    assert!(
        ran.message.starts_with("The new tab is open."),
        "{}",
        ran.message
    );
}

const TO_THE_FRONT: &str = "Bring Google Chrome to the front for the rest of this task? JT works \
     in the background unless you allow this.";

fn foreground(id: &str, text: &str) -> String {
    driver(
        id,
        "type_text",
        json!({"pid": 40, "text": text, "delivery_mode": "foreground"}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_approval_lets_the_app_come_to_the_front_for_the_rest_of_the_task() {
    skip_if_no_network!();
    // A new task asks afresh.
    for _ in 0..2 {
        let ran = run_answering(
            "Google Chrome",
            vec![
                foreground("w1", "play2048"),
                foreground("w2", ".co"),
                // What may submit still asks.
                foreground("w3", "go\n"),
                driver("w4", "get_window_state", json!({"pid": 40})),
                result("w5", "completed", "2048 is open."),
            ],
            &[APPROVE_ONCE, APPROVE_ONCE],
            /*retries*/ 0,
        )
        .await;
        assert_eq!(
            (ran.asked, ran.driver),
            (
                vec![
                    TO_THE_FRONT.to_string(),
                    "Type text with a line break, which may send or submit it: go\n".to_string(),
                ],
                ["type_text", "type_text", "type_text", "get_window_state"]
                    .map(str::to_string)
                    .to_vec()
            )
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_keeps_the_approval_to_come_to_the_front() {
    skip_if_no_network!();
    let ran = run_answering(
        "Google Chrome",
        vec![
            foreground("w1", "a"),
            driver("w2", "get_window_state", json!({"pid": 40})),
            result("w3", "failed", "The page did not load."),
            foreground("w4", "a"),
            driver("w5", "get_window_state", json!({"pid": 40})),
            result("w6", "completed", "2048 is open."),
        ],
        &[APPROVE_ONCE],
        /*retries*/ 1,
    )
    .await;
    assert_eq!(ran.asked, vec![TO_THE_FRONT.to_string()]);
    assert!(ran.message.starts_with("2048 is open."), "{}", ran.message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_rejection_the_task_tries_the_background_before_it_asks_again() {
    skip_if_no_network!();
    let ran = run_answering(
        "Google Chrome",
        vec![
            foreground("w1", "a"),
            // Refused without asking.
            foreground("w2", "a"),
            driver("w3", "type_text", json!({"pid": 40, "text": "a"})),
            foreground("w4", "a"),
            driver("w5", "get_window_state", json!({"pid": 40})),
            result("w6", "completed", "Typed."),
        ],
        &[REJECT, APPROVE_ONCE],
        /*retries*/ 0,
    )
    .await;
    assert_eq!(
        (ran.asked, ran.driver),
        (
            vec![TO_THE_FRONT.to_string(), TO_THE_FRONT.to_string()],
            ["type_text", "type_text", "get_window_state"]
                .map(str::to_string)
                .to_vec()
        )
    );
    for output in &ran.outputs[..2] {
        assert!(output.contains("Try a background way first"), "{output}");
    }
}
