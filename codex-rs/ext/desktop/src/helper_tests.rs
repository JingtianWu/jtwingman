use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;

use pretty_assertions::assert_eq;

use super::*;

/// A stand-in helper: answers each call with the tool's name and each context request with a
/// fixed text, records each start in `starts`, and stops after `limit` answers.
fn stand_in(dir: &Path, limit: usize) -> PathBuf {
    let program = dir.join("jt-desktop");
    std::fs::write(
        &program,
        format!(
            r#"#!/bin/sh
echo start >> "{starts}"
count=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"op":"context"'*) printf '{{"id":%s,"context":"stand-in context"}}\n' "$id" ;;
    *'"tool":"open_app"'*) printf '{{"id":%s,"output":"{{\\"state\\":\\"completed\\"}}"}}\n' "$id" ;;
    *'"tool":"host"'*) printf '{{"id":%s,"output":"%s"}}\n' "$id" "$(printf '%s' "$line" | sed -n 's/.*"host_pid":\([0-9]*\).*/\1/p')" ;;
    *'"tool":"look_at_screen"'*) printf '{{"id":%s,"output":"{{\\"state\\":\\"completed\\"}}","images":[{{"mime_type":"image/png","data":"aGk="}}]}}\n' "$id" ;;
    *) printf '{{"id":%s,"invalid_arguments":"no such tool"}}\n' "$id" ;;
  esac
  count=$((count + 1))
  [ "$count" -ge {limit} ] && exit 0
done
"#,
            starts = dir.join("starts").display(),
        ),
    )
    .expect("write stand-in helper");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .expect("make stand-in executable");
    program
}

fn starts(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("starts"))
        .unwrap_or_default()
        .lines()
        .count()
}

#[tokio::test]
async fn the_helper_answers_calls_and_context_by_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helper = DesktopHelper::new(stand_in(dir.path(), 100));

    let (call, context, unknown) = tokio::join!(
        helper.call(
            "thread-0",
            "open_app",
            r#"{"bundle_id":"com.apple.TextEdit"}"#
        ),
        helper.context("thread-0", ScreenContext::Off),
        helper.call("thread-0", "quit_app", "{}"),
    );

    assert_eq!(
        call.expect("call answered").output.as_deref(),
        Some(r#"{"state":"completed"}"#)
    );
    assert_eq!(
        context.expect("context answered").context.as_deref(),
        Some("stand-in context")
    );
    assert_eq!(
        unknown.expect("call answered").invalid_arguments.as_deref(),
        Some("no such tool")
    );
    assert_eq!(starts(dir.path()), 1, "one helper serves every request");
}

/// A look's images come beside its output, with their media type; other answers have none.
#[tokio::test]
async fn a_looks_images_come_beside_its_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helper = DesktopHelper::new(stand_in(dir.path(), 100));

    let look = helper
        .call("thread-0", "look_at_screen", "{}")
        .await
        .expect("call answered");
    let open = helper
        .call(
            "thread-0",
            "open_app",
            r#"{"bundle_id":"com.apple.TextEdit"}"#,
        )
        .await
        .expect("call answered");

    assert_eq!(
        (look.output.as_deref(), look.images),
        (
            Some(r#"{"state":"completed"}"#),
            vec![Image {
                mime_type: "image/png".to_string(),
                data: "aGk=".to_string(),
            }]
        )
    );
    assert_eq!(open.images, Vec::new());
}

#[tokio::test]
async fn a_stopped_helper_starts_again_on_the_next_request() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helper = DesktopHelper::new(stand_in(dir.path(), 1));

    helper
        .context("thread-0", ScreenContext::Off)
        .await
        .expect("first answer");
    // The stand-in exits after its answer; wait until its output closes.
    for _ in 0..100 {
        let stopped = helper
            .running
            .lock()
            .await
            .as_ref()
            .is_none_or(|running| !running.alive.load(Ordering::SeqCst));
        if stopped {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let again = helper
        .context("thread-0", ScreenContext::Off)
        .await
        .expect("second answer");

    assert_eq!(again.context.as_deref(), Some("stand-in context"));
    assert_eq!(starts(dir.path()), 2);
}

#[tokio::test]
async fn a_missing_helper_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helper = DesktopHelper::new(dir.path().join("missing"));

    assert!(matches!(
        helper.context("thread-0", ScreenContext::Off).await,
        Err(HelperError::Start(_))
    ));
}

#[test]
fn the_carried_helper_sits_beside_the_backend() {
    let dir = tempfile::tempdir().expect("tempdir");
    let backend = dir.path().join("codex-app-server");
    if std::env::var_os(HELPER_ENV).is_some_and(|helper| !helper.is_empty()) {
        return;
    }
    assert_eq!(location(Some(&backend)), None);
    stand_in(dir.path(), 1);
    assert_eq!(
        location(Some(&backend)),
        cfg!(target_os = "macos").then_some(HelperSource::JtApp)
    );
}

/// The helper JT carries is never started by the backend, which macOS would ask for permissions
/// by its own name: a call while JT.app is closed is refused, saying to open JT.
#[tokio::test]
async fn the_carried_helper_waits_for_jt_app() {
    let helper = DesktopHelper::new(HelperSource::JtApp);

    let context = helper.context("thread-0", ScreenContext::Off).await;
    let closed = helper.call("thread-0", "open_app", "{}").await;

    assert!(matches!(context, Err(HelperError::JtAppClosed)));
    assert!(matches!(closed, Err(HelperError::JtAppClosed)));
}

/// With JT.app attached, the backend speaks to the helper JT.app runs, on the socket it named,
/// also one that starts listening a moment later, and reaches the next one after a restart.
#[tokio::test]
async fn an_attached_jt_apps_helper_serves_the_backend_on_its_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("helper.sock");
    let host = codex_core::desktop_driver::Host {
        bundle_id: "com.jtwingman.jt".to_string(),
        pid: 4242,
    };
    codex_core::desktop_driver::attach(51, host, /*socket*/ None);
    codex_core::desktop_driver::attach_helper(/*owner*/ 50, "/another/connection".to_string());
    assert_eq!(codex_core::desktop_driver::helper_socket(), None);
    codex_core::desktop_driver::attach_helper(51, socket.display().to_string());
    // Two helpers one after the other, each answering once and then gone.
    let helpers = tokio::spawn({
        let socket = socket.clone();
        async move {
            for answer in ["first", "second"] {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let listener = tokio::net::UnixListener::bind(&socket).expect("listen");
                let (stream, _) = listener.accept().await.expect("connection");
                std::fs::remove_file(&socket).expect("remove socket");
                drop(listener);
                let (input, mut output) = stream.into_split();
                let line = BufReader::new(input)
                    .lines()
                    .next_line()
                    .await
                    .expect("read")
                    .expect("request");
                let id =
                    serde_json::from_str::<serde_json::Value>(&line).expect("json")["id"].clone();
                let line = format!("{}\n", json!({"id": id, "context": answer}));
                output.write_all(line.as_bytes()).await.expect("answer");
            }
        }
    });
    let helper = DesktopHelper::new(HelperSource::JtApp);

    let first = helper.context("thread-0", ScreenContext::Off).await;
    while helper
        .running
        .lock()
        .await
        .as_ref()
        .is_some_and(|running| running.alive.load(Ordering::SeqCst))
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let second = helper.context("thread-0", ScreenContext::Off).await;
    helpers.await.expect("helpers");
    codex_core::desktop_driver::detach(51);

    assert_eq!(
        [first, second].map(|answer| answer.expect("answered").context),
        [Some("first".to_string()), Some("second".to_string())]
    );
    assert_eq!(codex_core::desktop_driver::helper_socket(), None);
}

#[tokio::test]
async fn dropping_a_call_cancels_only_its_helper_request() {
    let dir = tempfile::tempdir().expect("tempdir");
    let program = dir.path().join("jt-desktop");
    let calls = dir.path().join("calls");
    std::fs::write(
        &program,
        format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{calls}"
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"op":"context"'*) printf '{{"id":%s,"context":"still running"}}\n' "$id" ;;
  esac
done
"#,
            calls = calls.display(),
        ),
    )
    .expect("write helper");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let helper = Arc::new(DesktopHelper::new(program));
    let call = tokio::spawn({
        let helper = Arc::clone(&helper);
        async move { helper.call("thread-0", "open_app", "{}").await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !calls.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("call reached helper");
    call.abort();
    assert!(call.await.expect_err("aborted").is_cancelled());
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let requests = std::fs::read_to_string(&calls).expect("calls");
            if requests.contains(r#""op":"cancel""#) {
                let requests: Vec<serde_json::Value> = requests
                    .lines()
                    .map(|line| serde_json::from_str(line).expect("request"))
                    .collect();
                assert_eq!(requests[0]["id"], requests[1]["id"]);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancellation reached helper");
    assert_eq!(
        helper
            .context("thread-0", ScreenContext::Off)
            .await
            .expect("context")
            .context
            .as_deref(),
        Some("still running")
    );
}

#[tokio::test]
async fn requests_name_their_thread_and_an_ended_thread_is_forgotten() {
    let dir = tempfile::tempdir().expect("tempdir");
    let program = dir.path().join("jt-desktop");
    let requests = dir.path().join("requests");
    std::fs::write(
        &program,
        format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{requests}"
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"op":"context"'*) printf '{{"id":%s,"context":"context"}}\n' "$id" ;;
  esac
done
"#,
            requests = requests.display(),
        ),
    )
    .expect("write helper");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let helper = DesktopHelper::new(program);

    // Nothing to forget before the helper runs: it is not started for that.
    helper.forget("thread-0").await;
    helper
        .context("thread-1", ScreenContext::Off)
        .await
        .expect("context");
    helper
        .context("thread-2", ScreenContext::Off)
        .await
        .expect("context");
    helper.forget("thread-1").await;
    // Answered after the forgetting, which the helper read first.
    helper
        .context("thread-2", ScreenContext::Off)
        .await
        .expect("context");

    let sent = std::fs::read_to_string(&requests)
        .expect("requests")
        .lines()
        .map(|line| {
            let request: serde_json::Value = serde_json::from_str(line).expect("request");
            (
                request["op"].as_str().unwrap_or_default().to_string(),
                request["thread"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        sent,
        [
            ("context", "thread-1"),
            ("context", "thread-2"),
            ("forget", "thread-1"),
            ("context", "thread-2"),
        ]
        .map(|(op, thread)| (op.to_string(), thread.to_string()))
    );
}

/// A stand-in helper that records each request line in `requests` and answers each call with
/// `output`.
fn recording_stand_in(dir: &Path, output: &str) -> PathBuf {
    let program = dir.join("jt-desktop");
    let answer = serde_json::to_string(output).expect("encode output");
    std::fs::write(
        &program,
        format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{requests}"
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"op":"call"'*) printf '{{"id":%s,"output":%s}}\n' "$id" '{answer}' ;;
  esac
done
"#,
            requests = dir.join("requests").display(),
        ),
    )
    .expect("write stand-in helper");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .expect("make stand-in executable");
    program
}

/// The requests the recording stand-in received, without their ids, once `count` arrived.
async fn requests(dir: &Path, count: usize) -> Vec<serde_json::Value> {
    for _ in 0..250 {
        let lines = std::fs::read_to_string(dir.join("requests")).unwrap_or_default();
        if lines.lines().count() >= count {
            return lines
                .lines()
                .map(|line| {
                    let mut request: serde_json::Value =
                        serde_json::from_str(line).expect("request is JSON");
                    request.as_object_mut().expect("object").remove("id");
                    request
                })
                .collect();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the helper never received {count} requests");
}

#[tokio::test]
async fn activating_an_app_opens_it_and_keeps_no_catalog_for_the_next_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helper = DesktopHelper::new(recording_stand_in(dir.path(), r#"{"state":"completed"}"#));

    let activated = helper.activate("com.apple.TextEdit").await;

    assert_eq!(activated, Ok(()));
    assert_eq!(
        requests(dir.path(), 2).await,
        vec![
            serde_json::json!({
                "op": "call",
                "thread": "take-control",
                "tool": "open_app",
                "arguments": r#"{"bundle_id":"com.apple.TextEdit"}"#,
            }),
            serde_json::json!({"op": "forget", "thread": "take-control"}),
        ]
    );
}

#[tokio::test]
async fn an_app_open_app_cannot_bring_forward_is_refused_with_its_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helper = DesktopHelper::new(recording_stand_in(
        dir.path(),
        r#"{"state":"failed","message":"The selected app is no longer available."}"#,
    ));

    let activated = helper.activate("com.example.Gone").await;

    assert_eq!(
        activated,
        Err("The selected app is no longer available.".to_string())
    );
}

/// A capture of the displays names its thread and comes back as each display's screenshot under
/// its monitor; a context request carries `screen_context` only while screen context is on.
#[tokio::test]
async fn displays_are_captured_for_the_thread_and_screen_context_rides_on_its_context() {
    let dir = tempfile::tempdir().expect("tempdir");
    let program = dir.path().join("jt-desktop");
    std::fs::write(
        &program,
        format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{requests}"
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"op":"displays"'*) printf '{{"id":%s,"displays":{{"screen_context":"enabled","monitors":[{{"number":1,"label":"Built-in (main)"}},{{"number":2,"label":"Studio"}}],"captured":[{{"monitor":{{"number":1,"label":"Built-in (main)"}},"image":{{"mime_type":"image/png","data":"aGk="}}}}]}}}}\n' "$id" ;;
    *'"op":"context"'*) printf '{{"id":%s,"context":"context"}}\n' "$id" ;;
  esac
done
"#,
            requests = dir.path().join("requests").display(),
        ),
    )
    .expect("write helper");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let helper = DesktopHelper::new(program);

    let displays = helper.displays("thread-1").await.expect("displays");
    helper
        .context("thread-1", ScreenContext::On)
        .await
        .expect("context");
    helper
        .context("thread-1", ScreenContext::Off)
        .await
        .expect("context");

    assert_eq!(
        displays.displays,
        Some(Displays {
            captured: vec![CapturedDisplay {
                monitor: Monitor {
                    number: 1,
                    label: "Built-in (main)".to_string(),
                },
                image: Image {
                    mime_type: "image/png".to_string(),
                    data: "aGk=".to_string(),
                },
            }],
        })
    );
    assert_eq!(
        requests(dir.path(), 3).await,
        vec![
            serde_json::json!({"op": "displays", "thread": "thread-1"}),
            serde_json::json!({"op": "context", "thread": "thread-1", "screen_context": true}),
            serde_json::json!({"op": "context", "thread": "thread-1"}),
        ]
    );
}

/// Each request names JT.app's process as the attached JT.app named itself, and none once it
/// has gone, so the helper never reads a stale HUD from its environment.
#[tokio::test]
async fn each_request_names_the_attached_jt_apps_process() {
    let dir = tempfile::tempdir().expect("tempdir");
    let helper = DesktopHelper::new(stand_in(dir.path(), 100));

    codex_core::desktop_driver::attach(
        41,
        codex_core::desktop_driver::Host {
            bundle_id: "com.jtwingman.jt".to_string(),
            pid: 4242,
        },
        /*socket*/ None,
    );
    let attached = helper.call("thread-0", "host", "{}").await;
    codex_core::desktop_driver::detach(41);
    let gone = helper.call("thread-0", "host", "{}").await;

    assert_eq!(
        [
            attached.expect("call answered").output,
            gone.expect("call answered").output,
        ],
        [Some("4242".to_string()), Some(String::new())]
    );
}
