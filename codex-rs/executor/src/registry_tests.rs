use std::collections::BTreeMap;
use std::path::Path;

use pretty_assertions::assert_eq;

use super::*;

fn executable(folder: &Path, name: &str) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, "#!/bin/sh\n").expect("write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }
    path
}

fn env_with_path(folders: &[&Path]) -> BTreeMap<String, String> {
    let path = std::env::join_paths(folders).expect("path");
    BTreeMap::from([("PATH".to_string(), path.to_string_lossy().into_owned())])
}

fn launch_of(
    id: &str,
    env: &BTreeMap<String, String>,
    carried: Option<&Path>,
) -> (PathBuf, Vec<String>) {
    let definition = executor(id).expect("known");
    let launch = resolve_launch(definition, env, carried).expect("launch");
    assert_eq!(&launch.env, env);
    (launch.program, launch.args)
}

#[test]
fn an_installed_adapter_comes_first() {
    let bin = tempfile::tempdir().expect("dir");
    let adapter = executable(bin.path(), "codex-acp");
    executable(bin.path(), "npx");
    let gemini = executable(bin.path(), "gemini");
    let env = env_with_path(&[bin.path()]);
    assert_eq!(
        (
            launch_of("codex", &env, None),
            launch_of("Gemini", &env, None)
        ),
        ((adapter, Vec::new()), (gemini, vec!["--acp".to_string()]))
    );
}

#[test]
fn a_carried_adapter_comes_before_npx_and_runs_the_users_codex() {
    let bin = tempfile::tempdir().expect("dir");
    let carried = tempfile::tempdir().expect("dir");
    executable(bin.path(), "npx");
    let codex = executable(bin.path(), "codex");
    let adapter = executable(carried.path(), "codex-acp");
    let env = env_with_path(&[bin.path()]);
    let launch = resolve_launch(
        executor("codex").expect("known"),
        &env,
        Some(carried.path()),
    )
    .expect("launch");
    let mut expected_env = env;
    expected_env.insert("CODEX_PATH".to_string(), codex.display().to_string());
    assert_eq!(
        (launch.program, launch.args, launch.env),
        (adapter, Vec::new(), expected_env)
    );
}

#[test]
fn a_carried_adapter_prefers_the_codex_beside_it_and_keeps_one_already_named() {
    let bin = tempfile::tempdir().expect("dir");
    let carried = tempfile::tempdir().expect("dir");
    executable(bin.path(), "codex");
    executable(carried.path(), "codex-acp");
    let beside = executable(carried.path(), "codex");
    let env = env_with_path(&[bin.path()]);
    let mut named = env.clone();
    named.insert("CODEX_PATH".to_string(), "/opt/codex".to_string());
    let codex_path = |env: &BTreeMap<String, String>| {
        resolve_launch(executor("codex").expect("known"), env, Some(carried.path()))
            .expect("launch")
            .env
            .get("CODEX_PATH")
            .cloned()
    };
    assert_eq!(
        (codex_path(&env), codex_path(&named)),
        (
            Some(beside.display().to_string()),
            Some("/opt/codex".to_string())
        )
    );
}

#[test]
fn without_a_codex_to_run_the_carried_adapter_is_passed_over() {
    let bin = tempfile::tempdir().expect("dir");
    let carried = tempfile::tempdir().expect("dir");
    let npx = executable(bin.path(), "npx");
    executable(carried.path(), "codex-acp");
    let env = env_with_path(&[bin.path()]);
    assert_eq!(
        launch_of("codex", &env, Some(carried.path())),
        (
            npx,
            vec![
                "-y".to_string(),
                "@agentclientprotocol/codex-acp@1.10.0".to_string()
            ]
        )
    );
}

#[test]
fn without_one_the_pinned_package_runs_through_npx() {
    let bin = tempfile::tempdir().expect("dir");
    let npx = executable(bin.path(), "npx");
    let env = env_with_path(&[bin.path()]);
    assert_eq!(
        (
            launch_of("codex", &env, None),
            launch_of("claude", &env, None)
        ),
        (
            (
                npx.clone(),
                vec![
                    "-y".to_string(),
                    "@agentclientprotocol/codex-acp@1.10.0".to_string()
                ]
            ),
            (
                npx,
                vec![
                    "-y".to_string(),
                    "@agentclientprotocol/claude-agent-acp@^0.76.0".to_string()
                ]
            ),
        )
    );
}

#[test]
fn a_missing_executor_says_what_to_install() {
    let empty = tempfile::tempdir().expect("dir");
    let env = env_with_path(&[empty.path()]);
    assert_eq!(
        (
            resolve_launch(executor("gemini").expect("known"), &env, None),
            resolve_launch(executor("codex").expect("known"), &BTreeMap::new(), None),
            executor("cursor"),
        ),
        (
            Err(LaunchError::Missing {
                name: "Gemini CLI".to_string(),
                command: "gemini".to_string(),
            }),
            Err(LaunchError::Missing {
                name: "Codex".to_string(),
                command: "codex-acp".to_string(),
            }),
            None,
        )
    );
}

#[cfg(unix)]
#[test]
fn an_adapter_the_user_cannot_execute_does_not_block_fallbacks() {
    use std::os::unix::fs::PermissionsExt;

    let blocked = tempfile::tempdir().expect("dir");
    let installed = tempfile::tempdir().expect("dir");
    let carried = tempfile::tempdir().expect("dir");
    let blocked_adapter = executable(blocked.path(), "codex-acp");
    std::fs::set_permissions(&blocked_adapter, std::fs::Permissions::from_mode(0o654))
        .expect("mode");
    // A privileged user may execute this file despite its owner permissions.
    let Err(error) = std::process::Command::new(&blocked_adapter).status() else {
        return;
    };
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    let installed_adapter = executable(installed.path(), "codex-acp");
    let carried_adapter = executable(carried.path(), "codex-acp");
    let npx = executable(blocked.path(), "npx");
    let mut env = env_with_path(&[blocked.path()]);
    // The carried adapter's Codex is named, so its launch keeps the environment as it is.
    env.insert("CODEX_PATH".to_string(), "/opt/codex".to_string());

    assert_eq!(
        (
            launch_of(
                "codex",
                &env_with_path(&[blocked.path(), installed.path()]),
                None,
            ),
            launch_of("codex", &env, Some(carried.path())),
            launch_of("codex", &env, Some(blocked.path())),
        ),
        (
            (installed_adapter, Vec::new()),
            (carried_adapter, Vec::new()),
            (
                npx,
                vec![
                    "-y".to_string(),
                    "@agentclientprotocol/codex-acp@1.10.0".to_string(),
                ],
            ),
        ),
    );
}

#[test]
fn briefing_is_one_of_jts_own_agents() {
    let briefing = executor(" Briefing ").expect("briefing");
    assert_eq!(
        (
            briefing.id,
            briefing.name,
            briefing.in_process,
            executors()
                .iter()
                .any(|definition| definition.id == BRIEFING_EXECUTOR_ID),
        ),
        ("briefing", "briefing", true, false)
    );
}

#[test]
fn pdf_form_is_an_in_process_agent() {
    let pdf_form = executor("pdf_form").expect("pdf_form");
    assert_eq!(
        (
            pdf_form.id,
            pdf_form.name,
            pdf_form.in_process,
            executors()
                .iter()
                .any(|definition| definition.id == PDF_FORM_EXECUTOR_ID),
        ),
        ("pdf_form", "pdf_form", true, false)
    );
}
