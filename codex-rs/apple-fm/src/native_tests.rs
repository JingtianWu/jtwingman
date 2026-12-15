use std::os::unix::fs::PermissionsExt;

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[tokio::test]
async fn cancelling_a_run_stops_the_helpers_children() {
    let dir = tempfile::tempdir().expect("dir");
    let helper = stand_in(
        dir.path(),
        r#"
cd "$(dirname "$0")"
(touch ready; while [ ! -f release ]; do sleep 0.01; done; sleep 0.2; touch survived) &
echo $$ > pid
wait
"#,
    )
    .expect("helper");
    let apple = AppleFm::with_helper(dir.path().to_path_buf(), Some(helper));
    let run = tokio::spawn(async move { apple.run(&json!({})).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !dir.path().join("ready").exists() || !dir.path().join("pid").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("helper started");
    run.abort();
    assert!(run.await.expect_err("cancelled").is_cancelled());
    std::fs::write(dir.path().join("release"), "").expect("release child");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let survived = dir.path().join("survived").exists();
    let pid = std::fs::read_to_string(dir.path().join("pid"))
        .expect("pid")
        .trim()
        .parse()
        .expect("pid number");
    let _ = codex_utils_pty::process_group::kill_process_group(pid);
    assert!(!survived, "helper descendant survived cancellation");
}

/// A stand-in helper: `info` reports the model, `run` echoes the request's last message text.
fn stand_in(dir: &Path, script: &str) -> std::io::Result<PathBuf> {
    let path = dir.join("helper");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

#[tokio::test]
async fn info_and_run_go_through_the_helper() {
    let dir = tempfile::tempdir().expect("dir");
    let helper = stand_in(
        dir.path(),
        r#"if [ "$1" = info ]; then
  echo '{"available":true,"modelName":"Apple Intelligence","contextWindow":16384}'
else
  input=$(cat)
  case "$input" in
    *'"maxTokens":1024'*) echo '{"text":"hi","toolCalls":[{"id":"c1","name":"read","arguments":{"n":9007199254740993}}],"inputTokens":12,"outputTokens":3}' ;;
    *) echo '{"error":"no maxTokens"}' ;;
  esac
fi"#,
    )
    .expect("stand-in helper");
    let apple = AppleFm::with_helper(dir.path().to_path_buf(), Some(helper));
    assert_eq!(
        apple.info().await,
        Ok(Some(Facts {
            available: true,
            reason: None,
            model_name: "Apple Intelligence".to_string(),
            context_window: 16384,
        }))
    );
    let result = apple
        .run(&json!({ "messages": [], "maxTokens": 1024 }))
        .await
        .expect("runs");
    assert_eq!(
        (
            result.text.as_str(),
            result.tool_calls[0].arguments.get("n"),
            result.input_tokens
        ),
        ("hi", Some(&json!("9007199254740993")), 12)
    );
    assert_eq!(
        apple.run(&json!({ "messages": [] })).await,
        Err("no maxTokens".to_string())
    );
}

#[tokio::test]
async fn a_failing_or_silent_helper_is_an_error() {
    let dir = tempfile::tempdir().expect("dir");
    let helper = stand_in(dir.path(), "echo broken >&2\nexit 3").expect("stand-in helper");
    let apple = AppleFm::with_helper(dir.path().to_path_buf(), Some(helper));
    let error = apple.info().await.expect_err("fails");
    assert!(
        error.contains("exit 3") && error.contains("broken"),
        "{error}"
    );
}

#[tokio::test]
async fn without_a_ready_helper_nothing_runs() {
    let dir = tempfile::tempdir().expect("dir");
    let apple = AppleFm::with_helper(dir.path().to_path_buf(), None);
    assert_eq!(apple.info().await, Ok(None));
    assert!(apple.ready_helper().await.is_none());
    // The helper is kept per source and Darwin release, under the data folder.
    let path = apple.helper_path();
    assert!(path.starts_with(dir.path().join("tools").join("apple-fm")));
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some("helper")
    );
}
