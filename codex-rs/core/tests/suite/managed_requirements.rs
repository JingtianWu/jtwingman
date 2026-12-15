use anyhow::Context;
use anyhow::Result;
use codex_core::CodexThreadSettingsOverrides;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_utils_absolute_path::AbsolutePathBuf;
use core_test_support::responses::start_mock_server;
use core_test_support::submit_thread_settings;
use core_test_support::test_codex::test_codex;
use std::sync::Arc;
use tempfile::TempDir;

#[tokio::test]
async fn managed_deny_read_requirements_follow_thread_permission_updates() -> Result<()> {
    let server = start_mock_server().await;
    let home = Arc::new(TempDir::new()?);
    let denied_root = home.path().join("managed-private");
    let nested_root = denied_root.join("nested");
    std::fs::create_dir_all(&nested_root)?;
    let nested_root = AbsolutePathBuf::from_absolute_path(nested_root)?;

    let mut builder = test_codex()
        .with_home(home)
        .with_requirements(format!(
            "[permissions.filesystem]\ndeny_read = [{denied_root:?}]\n"
        ))
        .with_config(|config| {
            config
                .permissions
                .set_permission_profile(PermissionProfile::workspace_write())
                .expect("safe workspace permissions should preserve managed denies");
        });
    let test = builder.build_with_auto_env(&server).await?;

    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            permission_profile: Some(PermissionProfile::read_only()),
            ..Default::default()
        },
    )
    .await?;
    let snapshot = test.codex.config_snapshot().await;
    assert!(
        !snapshot
            .permission_profile
            .file_system_sandbox_policy()
            .can_read_local_path_with_cwd(nested_root.as_path(), snapshot.cwd().as_path()),
        "a live permission change must preserve managed deny-read rules"
    );

    let conflicting_profile = PermissionProfile::workspace_write_with(
        std::slice::from_ref(&nested_root),
        NetworkSandboxPolicy::Restricted,
        /*exclude_tmpdir_env_var*/ false,
        /*exclude_slash_tmp*/ false,
    );
    let error = test
        .codex
        .preview_thread_settings_overrides(CodexThreadSettingsOverrides {
            permission_profile: Some(conflicting_profile),
            ..Default::default()
        })
        .await
        .err()
        .context("a concrete writable root must not override a managed deny")?;
    assert!(error.to_string().contains("permissions.filesystem"));

    Ok(())
}
