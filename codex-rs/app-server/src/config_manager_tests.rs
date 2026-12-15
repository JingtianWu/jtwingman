use pretty_assertions::assert_eq;

use super::*;

#[tokio::test]
async fn runtime_executable_locates_carried_executor_adapters() {
    let home = tempfile::tempdir().expect("home");
    let executable = home.path().join("bin/jt");
    let manager = ConfigManager::new(
        home.path().to_path_buf(),
        Vec::new(),
        LoaderOverrides::without_managed_config_for_tests(),
        /*strict_config*/ false,
        Arg0DispatchPaths {
            codex_self_exe: Some(executable),
            ..Default::default()
        },
        Arc::new(codex_config::NoopThreadConfigLoader),
    );
    let config = manager.load_default_config().await.expect("config");
    assert_eq!(
        config.executor_adapters_dir,
        Some(home.path().join("bin/executors"))
    );
    let config = manager
        .load_latest_config(Some(home.path().to_path_buf()))
        .await
        .expect("config");
    assert_eq!(
        config.executor_adapters_dir,
        Some(home.path().join("bin/executors"))
    );
}
