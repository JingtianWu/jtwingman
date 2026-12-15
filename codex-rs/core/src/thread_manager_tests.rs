use super::*;
use crate::config::test_config;
use crate::init_state_db;
use crate::installation_id::INSTALLATION_ID_FILENAME;
use crate::mcp::McpEnvironmentScope;
use crate::mcp::McpThreadIdentity;
use crate::rollout::RolloutRecorder;
use crate::session::session::SessionSettingsUpdate;
use crate::tasks::InterruptedTurnHistoryMarker;
use crate::tasks::interrupted_turn_history_marker;
use codex_extension_api::empty_extension_registry;
use codex_history::InitialHistory;
use codex_history::ResumedHistory;
use codex_history::RolloutItem;
use codex_models_manager::manager::RefreshStrategy;
use codex_protocol::capabilities::CapabilityRootLocation;
use codex_protocol::capabilities::SelectedCapabilityRoot;
use codex_protocol::mcp::ClientMcpExtensions;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::InternalChatMessageMetadataPassthrough;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::protocol::EnvironmentConfigState;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionMeta;
use codex_protocol::protocol::SessionMetaLine;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::SubAgentSource;
use codex_protocol::protocol::ThreadSource;
use codex_protocol::protocol::UserMessageEvent;
use codex_utils_path_uri::PathUri;
use core_test_support::PathBufExt;
use core_test_support::PathExt;
use core_test_support::responses::mount_models_once;
use pretty_assertions::assert_eq;
use std::time::Duration;
use tempfile::tempdir;
use wiremock::MockServer;

const TEST_INSTALLATION_ID: &str = "11111111-1111-4111-8111-111111111111";

/// Controls without a custom allocation policy still produce distinct thread identifiers.
#[test]
fn thread_id_generator_defaults_to_standard_ids() {
    let agent_control = AgentControl::default();

    assert_ne!(
        agent_control.generate_thread_id(),
        agent_control.generate_thread_id()
    );
}

#[tokio::test]
async fn reserved_thread_id_is_used_without_changing_normal_id_generation() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let generated_ids = [
        ThreadId::from_u128(/*value*/ 0x018f_0000_0000_7000_8000_0000_0000_0001),
        ThreadId::from_u128(/*value*/ 0x018f_0000_0000_7000_8000_0000_0000_0002),
        ThreadId::from_u128(/*value*/ 0x018f_0000_0000_7000_8000_0000_0000_0003),
    ];
    let next_id = std::sync::atomic::AtomicUsize::new(0);
    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    )
    .with_thread_id_generator(move || generated_ids[next_id.fetch_add(1, Ordering::Relaxed)]);

    let reserved_id = manager.reserve_thread_id();
    let mut reserved_options = StartThreadOptions::new(config.clone());
    reserved_options.reserved_thread_id = Some(reserved_id);
    let reserved = manager
        .start_thread(reserved_options)
        .await
        .expect("start reserved thread");
    let mut resumed_options = StartThreadOptions::new(config.clone());
    resumed_options.initial_history = InitialHistory::Resumed(ResumedHistory {
        conversation_id: reserved.thread_id,
        history: Arc::new(Vec::new()),
        rollout_path: None,
    });
    let resumed_id = manager.reserve_thread_id();
    resumed_options.reserved_thread_id = Some(resumed_id);
    let resume_error = manager
        .start_thread(resumed_options)
        .await
        .err()
        .expect("reject reserved ID for resume");
    let generated = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start generated thread");

    assert_eq!(reserved.thread_id, generated_ids[0]);
    assert!(matches!(
        resume_error.details(),
        codex_protocol::error::CodexErrorDetails::InvalidRequest(message)
            if message == "reserved thread ID cannot be used when resuming a thread"
    ));
    assert_eq!(generated.thread_id, generated_ids[2]);
}

/// One custom ID factory supplies identifiers for roots and internal memory sessions.
#[tokio::test]
async fn thread_id_generator_applies_to_roots_and_internal_sessions() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let generated_ids = [
        ThreadId::from_u128(/*value*/ 0x018f_0000_0000_7000_8000_0000_0000_0001),
        ThreadId::from_u128(/*value*/ 0x018f_0000_0000_7000_8000_0000_0000_0002),
    ];
    let next_id = std::sync::atomic::AtomicUsize::new(0);
    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    )
    .with_thread_id_generator(move || generated_ids[next_id.fetch_add(1, Ordering::Relaxed)]);
    let root = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start root thread");
    let child = manager
        .start_thread(StartThreadOptions {
            session_source: Some(SessionSource::Internal(
                InternalSessionSource::MemoryConsolidation,
            )),
            thread_source: Some(ThreadSource::MemoryConsolidation),
            ..StartThreadOptions::new(config)
        })
        .await
        .expect("spawn internal memory session");

    assert_eq!([root.thread_id, child.thread_id], generated_ids);

    let report = manager
        .shutdown_all_threads_bounded(Duration::from_secs(10))
        .await;
    assert_eq!(report.completed.len(), 2);
}

/// Resuming a thread preserves its stored ID instead of invoking the new manager's factory.
#[tokio::test]
async fn thread_id_generator_does_not_replace_resumed_thread_id() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let original_thread_id =
        ThreadId::from_u128(/*value*/ 0x018f_0000_0000_7000_8000_0000_0000_0001);
    let original_manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    )
    .with_thread_id_generator(move || original_thread_id);
    let original = original_manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start source thread");
    original.thread.ensure_rollout_materialized().await;
    original
        .thread
        .flush_rollout()
        .await
        .expect("flush source rollout");
    let rollout_path = original
        .thread
        .rollout_path()
        .expect("source rollout path should exist");
    assert_eq!(original.thread_id, original_thread_id);
    original
        .thread
        .shutdown_and_wait()
        .await
        .expect("shut down source thread");
    let _ = original_manager.remove_thread(&original_thread_id).await;

    let resumed_manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    )
    .with_thread_id_generator(|| panic!("resuming must not allocate a new thread ID"));
    let resumed = resumed_manager
        .resume_thread_from_rollout(
            config,
            rollout_path,
            Arc::clone(&resumed_manager.state.auth_manager),
            /*parent_trace*/ None,
            ClientMcpExtensions::default(),
        )
        .await
        .expect("resume existing source thread");

    assert_eq!(resumed.thread_id, original_thread_id);
    resumed
        .thread
        .shutdown_and_wait()
        .await
        .expect("shut down resumed thread");
}

struct FakeAgentGraphStore {
    root_thread_id: ThreadId,
    descendant_thread_ids: Vec<ThreadId>,
}

impl codex_agent_graph_store::AgentGraphStore for FakeAgentGraphStore {
    fn list_thread_spawn_descendants(
        &self,
        root_thread_id: ThreadId,
        status_filter: Option<codex_agent_graph_store::ThreadSpawnEdgeStatus>,
    ) -> codex_agent_graph_store::AgentGraphStoreFuture<'_, Vec<ThreadId>> {
        assert_eq!(root_thread_id, self.root_thread_id);
        assert_eq!(status_filter, None);
        let descendant_thread_ids = self.descendant_thread_ids.clone();
        Box::pin(async move { Ok(descendant_thread_ids) })
    }
}

fn user_msg(text: &str) -> ResponseItem {
    ResponseItem::Message {
        id: None,
        role: "user".to_string(),
        content: vec![ContentItem::OutputText {
            text: text.to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    }
}

fn developer_interrupted_marker() -> ResponseItem {
    interrupted_turn_history_marker(InterruptedTurnHistoryMarker::Developer)
        .and_then(crate::history_entries::new_entry_item)
        .expect("developer interrupted marker should be enabled")
}

#[test]
fn effective_originator_prefers_thread_scoped_sources_before_env_originator() {
    for (metrics_service_name, persisted_originator, inherited_originator, expected_originator) in [
        (
            Some("codex_work_desktop"),
            Some("persisted_originator"),
            Some("inherited_originator"),
            "codex_work_desktop",
        ),
        (
            Some("codex_work_web"),
            Some("persisted_originator"),
            Some("inherited_originator"),
            "codex_work_web",
        ),
        (
            Some("codex_work_mobile"),
            Some("persisted_originator"),
            Some("inherited_originator"),
            "codex_work_mobile",
        ),
        (
            Some("codex_work_cca"),
            Some("persisted_originator"),
            Some("inherited_originator"),
            "codex_work_cca",
        ),
        (
            Some("chatgpt_cca"),
            Some("persisted_originator"),
            Some("inherited_originator"),
            "chatgpt_cca",
        ),
        (
            Some("chatgpt_cca_extra"),
            Some("persisted_originator"),
            Some("inherited_originator"),
            "persisted_originator",
        ),
        (
            None,
            Some("persisted_originator"),
            Some("inherited_originator"),
            "persisted_originator",
        ),
        (
            None,
            None,
            Some("inherited_originator"),
            "inherited_originator",
        ),
    ] {
        assert_eq!(
            effective_originator_value(
                metrics_service_name,
                Some("Codex Desktop".to_string()),
                persisted_originator.map(str::to_string),
                inherited_originator.map(str::to_string),
                "codex_cli_rs".to_string(),
            ),
            expected_originator
        );
    }
}

#[tokio::test]
async fn shutdown_all_threads_bounded_submits_shutdown_to_every_thread() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    );
    let thread_1 = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start first thread")
        .thread_id;
    let thread_2 = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start second thread")
        .thread_id;

    let report = manager
        .shutdown_all_threads_bounded(Duration::from_secs(10))
        .await;

    let mut expected_completed = vec![thread_1, thread_2];
    expected_completed.sort_by_key(std::string::ToString::to_string);
    assert_eq!(report.completed, expected_completed);
    assert!(report.submit_failed.is_empty());
    assert!(report.timed_out.is_empty());
    assert!(manager.list_thread_ids().await.is_empty());
}

#[tokio::test]
async fn code_mode_session_provider_is_shared_across_threads() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let provider: Arc<dyn CodeModeSessionProvider> = Arc::new(DisabledCodeModeSessionProvider);
    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    )
    .with_code_mode_session_provider(Arc::clone(&provider));
    let first = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start first thread");
    let second = manager
        .start_thread(StartThreadOptions::new(config))
        .await
        .expect("start second thread");

    let first_provider = first
        .thread
        .session
        .services
        .code_mode_service
        .session_provider();
    let second_provider = second
        .thread
        .session
        .services
        .code_mode_service
        .session_provider();
    assert!(Arc::ptr_eq(&first_provider, &second_provider));
    assert!(Arc::ptr_eq(&first_provider, &provider));
    assert!(Arc::ptr_eq(
        &first_provider,
        &manager.state.code_mode_session_provider
    ));

    let mut completed = vec![first.thread_id, second.thread_id];
    completed.sort_by_key(std::string::ToString::to_string);
    let report = manager
        .shutdown_all_threads_bounded(Duration::from_secs(10))
        .await;
    assert_eq!(
        report,
        ThreadShutdownReport {
            completed,
            submit_failed: Vec::new(),
            timed_out: Vec::new(),
        }
    );
}

#[tokio::test]
async fn mcp_invalidation_refreshes_threads_that_are_still_starting() {
    struct BlockingThreadStartup {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        refreshed: tokio::sync::Notify,
        projections: std::sync::atomic::AtomicUsize,
    }

    impl codex_extension_api::ThreadLifecycleContributor<Config> for BlockingThreadStartup {
        fn on_thread_start<'a>(
            &'a self,
            _input: codex_extension_api::ThreadStartInput<'a, Config>,
        ) -> codex_extension_api::ExtensionFuture<'a, ()> {
            Box::pin(async move {
                self.entered.notify_one();
                self.release.notified().await;
            })
        }
    }

    impl codex_extension_api::McpServerContributor<Config> for BlockingThreadStartup {
        fn id(&self) -> &'static str {
            "starting_mcp_runtime_refresh_test"
        }

        fn contribute<'a>(
            &'a self,
            _context: codex_extension_api::McpServerContributionContext<'a, Config>,
        ) -> codex_extension_api::ExtensionFuture<'a, Vec<codex_extension_api::McpServerContribution>>
        {
            Box::pin(async move {
                if self.projections.fetch_add(1, Ordering::AcqRel) != 0 {
                    self.refreshed.notify_one();
                }
                Vec::new()
            })
        }
    }

    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let observer = Arc::new(BlockingThreadStartup {
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        refreshed: tokio::sync::Notify::new(),
        projections: std::sync::atomic::AtomicUsize::new(0),
    });
    let mut extensions = codex_extension_api::ExtensionRegistryBuilder::new();
    extensions.thread_lifecycle_contributor(observer.clone());
    extensions.mcp_server_contributor(observer.clone());
    let auth_manager = AuthManager::from_auth_for_testing(CodexAuth::from_api_key("dummy"));
    let manager = Arc::new(ThreadManager::new(
        &config,
        Arc::clone(&auth_manager),
        build_models_manager(&config, auth_manager),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        Arc::new(extensions.build()),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    ));
    let starting = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.start_thread(StartThreadOptions::new(config)).await }
    });

    tokio::time::timeout(Duration::from_secs(5), observer.entered.notified())
        .await
        .expect("thread should enter its startup lifecycle");
    assert!(manager.list_thread_ids().await.is_empty());
    manager.invalidate_mcp_runtimes().await;
    observer.release.notify_one();
    starting
        .await
        .expect("thread startup task should finish")
        .expect("thread should start");
    tokio::time::timeout(Duration::from_secs(5), observer.refreshed.notified())
        .await
        .expect("invalidation during startup should refresh the newly published thread");
    let shutdown = manager
        .shutdown_all_threads_bounded(Duration::from_secs(5))
        .await;
    assert!(shutdown.timed_out.is_empty());
}

#[tokio::test]
async fn start_thread_keeps_internal_threads_hidden_from_normal_lookups() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    );
    let thread = manager
        .start_thread(StartThreadOptions {
            session_source: Some(SessionSource::Internal(
                InternalSessionSource::MemoryConsolidation,
            )),
            environments: Some(Vec::new()),
            ..StartThreadOptions::new(config)
        })
        .await
        .expect("internal thread should start");

    assert_eq!(manager.list_thread_ids().await, Vec::new());
    assert!(manager.get_thread(thread.thread_id).await.is_err());
    assert!(
        codex_diagnostics::snapshot()
            .gauges
            .iter()
            .any(|gauge| gauge.name == "core.threads.live" && gauge.value > 0)
    );

    let report = manager
        .shutdown_all_threads_bounded(Duration::from_secs(10))
        .await;
    assert_eq!(report.completed, vec![thread.thread_id]);
    assert!(report.submit_failed.is_empty());
    assert!(report.timed_out.is_empty());
    assert!(manager.list_thread_ids().await.is_empty());
}

#[tokio::test]
async fn computer_use_lookup_reaches_only_desktop_workers_without_exposing_them() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");
    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    );

    for source in [
        SessionSource::Internal(InternalSessionSource::ComputerUse),
        SessionSource::Internal(InternalSessionSource::BrowserUse),
        SessionSource::Internal(InternalSessionSource::MemoryConsolidation),
        SessionSource::Cli,
    ] {
        let desktop = source == SessionSource::Internal(InternalSessionSource::ComputerUse);
        let internal = source.is_internal();
        let thread = manager
            .start_thread(StartThreadOptions {
                session_source: Some(source),
                environments: Some(Vec::new()),
                ..StartThreadOptions::new(config.clone())
            })
            .await
            .expect("start thread");
        let found = manager.get_computer_use_thread(thread.thread_id).await;
        assert_eq!(found.is_ok(), desktop);
        if let Ok(found) = found {
            assert!(Arc::ptr_eq(&found, &thread.thread));
        }
        assert_eq!(
            manager.get_thread(thread.thread_id).await.is_ok(),
            !internal
        );
        assert_eq!(
            manager.list_thread_ids().await.contains(&thread.thread_id),
            !internal
        );
    }
    assert!(
        manager
            .get_computer_use_thread(ThreadId::new())
            .await
            .is_err()
    );
    let report = manager
        .shutdown_all_threads_bounded(Duration::from_secs(10))
        .await;
    assert!(report.submit_failed.is_empty());
    assert!(report.timed_out.is_empty());
    assert_eq!(report.completed.len(), 4);
}

#[tokio::test]
async fn start_thread_seeds_extension_data_for_mcp_and_lifecycle_contributors() {
    struct InitialDataRecorder {
        lifecycle_observed: Arc<std::sync::Mutex<Vec<(String, String)>>>,
        mcp_observed: Arc<std::sync::Mutex<Vec<(String, SessionSource)>>>,
    }

    impl codex_extension_api::ThreadLifecycleContributor<Config> for InitialDataRecorder {
        fn on_thread_start<'a>(
            &'a self,
            input: codex_extension_api::ThreadStartInput<'a, Config>,
        ) -> codex_extension_api::ExtensionFuture<'a, ()> {
            Box::pin(async move {
                let selected_root = input
                    .thread_store
                    .get::<Vec<SelectedCapabilityRoot>>()
                    .and_then(|roots| roots.first().cloned())
                    .expect("selected root should be available");
                self.lifecycle_observed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((input.thread_store.level_id().to_string(), selected_root.id));
                input
                    .thread_store
                    .insert(Vec::<SelectedCapabilityRoot>::new());
            })
        }
    }

    impl codex_extension_api::McpServerContributor<Config> for InitialDataRecorder {
        fn id(&self) -> &'static str {
            "selected_root_test"
        }

        fn contribute<'a>(
            &'a self,
            context: codex_extension_api::McpServerContributionContext<'a, Config>,
        ) -> codex_extension_api::ExtensionFuture<'a, Vec<codex_extension_api::McpServerContribution>>
        {
            Box::pin(async move {
                let thread_init = context
                    .thread_init()
                    .expect("initial MCP resolution should be thread-scoped");
                let selected_root = thread_init
                    .get::<Vec<SelectedCapabilityRoot>>()
                    .and_then(|roots| roots.first().cloned())
                    .expect("selected root should be available");
                self.mcp_observed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((
                        selected_root.id.clone(),
                        context
                            .session_source()
                            .expect("thread-scoped MCP resolution should identify its source")
                            .clone(),
                    ));
                let mut server = serde_json::from_value::<codex_config::McpServerConfig>(
                    serde_json::json!({"url":"https://selected.invalid"}),
                )
                .expect("selected MCP config");
                let CapabilityRootLocation::Environment { environment_id, .. } =
                    &selected_root.location;
                server.environment_id = environment_id.clone();
                server.enabled = false;
                let plugin_id = selected_root.id;
                vec![codex_extension_api::McpServerContribution::SelectedPlugin {
                    name: plugin_id.clone(),
                    plugin_display_name: plugin_id.clone(),
                    plugin_id,
                    selection_order: 0,
                    config: Box::new(server),
                }]
            })
        }
    }

    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let lifecycle_observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mcp_observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = Arc::new(InitialDataRecorder {
        lifecycle_observed: Arc::clone(&lifecycle_observed),
        mcp_observed: Arc::clone(&mcp_observed),
    });
    let mut extensions = codex_extension_api::ExtensionRegistryBuilder::new();
    extensions.thread_lifecycle_contributor(recorder.clone());
    extensions.mcp_server_contributor(recorder);
    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        Arc::new(extensions.build()),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );
    let selected_root_init = |id: &str, environment_id: &str| {
        let mut init = codex_extension_api::ExtensionDataInit::new();
        init.insert(vec![SelectedCapabilityRoot {
            id: id.to_string(),
            location: CapabilityRootLocation::Environment {
                environment_id: environment_id.to_string(),
                path: PathUri::parse(&format!("file:///plugins/{id}")).expect("plugin root URI"),
            },
        }]);
        init
    };

    let first_thread = manager
        .start_thread(StartThreadOptions {
            metrics_service_name: Some("codex_work_desktop".to_string()),
            environments: Some(Vec::new()),
            thread_extension_init: selected_root_init("selected-a", "env-a"),
            ..StartThreadOptions::new(config.clone())
        })
        .await
        .expect("start first thread");
    let second_session_source = SessionSource::SubAgent(SubAgentSource::Review);
    let second_thread = manager
        .start_thread(StartThreadOptions {
            environments: Some(Vec::new()),
            session_source: Some(second_session_source.clone()),
            thread_extension_init: selected_root_init("selected-b", "env-b"),
            ..StartThreadOptions::new(config.clone())
        })
        .await
        .expect("start second thread");
    let first_session = &first_thread.thread.session;
    let first_originator = first_session.originator().await;
    let first_resolved = first_session
        .services
        .mcp_manager
        .runtime_config_for_step(
            &config,
            &first_session.services.mcp_thread_init,
            &first_session.services.thread_extension_data,
            McpThreadIdentity {
                session_source: &SessionSource::Exec,
                originator: &first_originator,
                environments: McpEnvironmentScope::Live(&first_session.services.turn_environments),
            },
            /*ready_selected_capability_roots*/ &[],
            /*executor_capability_discovery*/ None,
        )
        .await;
    let second_session = &second_thread.thread.session;
    let second_originator = second_session.originator().await;
    let second_resolved = second_session
        .services
        .mcp_manager
        .runtime_config_for_step(
            &config,
            &second_session.services.mcp_thread_init,
            &second_session.services.thread_extension_data,
            McpThreadIdentity {
                session_source: &second_session_source,
                originator: &second_originator,
                environments: McpEnvironmentScope::Live(&second_session.services.turn_environments),
            },
            /*ready_selected_capability_roots*/ &[],
            /*executor_capability_discovery*/ None,
        )
        .await;

    assert_eq!(
        *lifecycle_observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec![
            (first_thread.thread_id.to_string(), "selected-a".to_string()),
            (
                second_thread.thread_id.to_string(),
                "selected-b".to_string()
            ),
        ]
    );
    assert_eq!(
        *mcp_observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec![
            ("selected-a".to_string(), SessionSource::Exec),
            ("selected-b".to_string(), second_session_source.clone()),
            ("selected-a".to_string(), SessionSource::Exec),
            ("selected-b".to_string(), second_session_source),
        ]
    );
    let selected_servers = |config: &codex_mcp::McpConfig| {
        codex_mcp::configured_mcp_servers(config)
            .into_iter()
            .filter(|(name, _)| name.starts_with("selected-"))
            .map(|(name, server)| (name, server.environment_id))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(
        selected_servers(&first_resolved.config),
        std::collections::BTreeMap::from([("selected-a".to_string(), "env-a".to_string())])
    );
    assert_eq!(
        selected_servers(&second_resolved.config),
        std::collections::BTreeMap::from([("selected-b".to_string(), "env-b".to_string())])
    );
}

#[tokio::test]
async fn selected_capability_roots_round_trip_through_fork() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let manager = ThreadManager::with_models_provider_and_home_for_tests(
        CodexAuth::from_api_key("dummy"),
        config.model_provider.clone(),
        config.codex_home.to_path_buf(),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
    );
    let selected_roots = vec![SelectedCapabilityRoot {
        id: "demo@1".to_string(),
        location: CapabilityRootLocation::Environment {
            environment_id: "build".to_string(),
            path: PathUri::parse("file:///plugins/demo").expect("plugin root URI"),
        },
    }];
    let inherited = manager
        .start_thread(StartThreadOptions {
            initial_history: InitialHistory::Forked(vec![RolloutItem::SessionMeta(
                SessionMetaLine {
                    meta: SessionMeta {
                        selected_capability_roots: selected_roots.clone(),
                        ..SessionMeta::default()
                    },
                    git: None,
                },
            )]),
            environments: Some(Vec::new()),
            ..StartThreadOptions::new(config)
        })
        .await
        .expect("start inherited fork");
    inherited.thread.ensure_rollout_materialized().await;
    inherited
        .thread
        .flush_rollout()
        .await
        .expect("flush inherited fork");
    let inherited_history = RolloutRecorder::get_rollout_history(
        &inherited
            .thread
            .rollout_path()
            .expect("inherited fork rollout path"),
    )
    .await
    .expect("read inherited fork rollout");

    assert_eq!(
        inherited_history.get_selected_capability_roots(),
        selected_roots
    );
}

#[tokio::test]
async fn resume_does_not_restore_thread_environments_from_rollout() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager.clone()),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );
    let selected_cwd =
        AbsolutePathBuf::try_from(config.cwd.as_path().join("selected")).expect("absolute path");
    std::fs::create_dir_all(&selected_cwd).expect("create selected cwd");
    let environments = vec![TurnEnvironmentSelection {
        environment_id: "local".to_string(),
        cwd: PathUri::from_abs_path(&selected_cwd),
        workspace_roots: Vec::new(),
        config: EnvironmentConfigState::FromThread,
    }];
    let default_cwd = config.cwd.clone();
    let mut source_config = config.clone();
    source_config.cwd = selected_cwd.clone();
    let source = manager
        .start_thread(StartThreadOptions {
            environments: Some(environments.clone()),
            ..StartThreadOptions::new(source_config)
        })
        .await
        .expect("start source thread");
    source.thread.ensure_rollout_materialized().await;
    source
        .thread
        .flush_rollout()
        .await
        .expect("flush source rollout");
    let rollout_path = source
        .thread
        .rollout_path()
        .expect("source rollout path should exist");
    source
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown source thread before resume");
    let _ = manager.remove_thread(&source.thread_id).await;

    let resumed = manager
        .resume_thread_from_rollout(
            config.clone(),
            rollout_path.clone(),
            auth_manager,
            /*parent_trace*/ None,
            ClientMcpExtensions::default(),
        )
        .await
        .expect("resume source thread");
    let (prepared_turn, _) = resumed
        .thread
        .session
        .new_turn_with_sub_id(
            "resume-turn".to_string(),
            SessionSettingsUpdate::default(),
            Default::default(),
        )
        .await
        .expect("build resumed turn context");
    let resumed_turn = prepared_turn;
    assert_eq!(resumed_turn.environments.turn_environments().count(), 1);
    assert_eq!(
        resumed_turn
            .environments
            .primary()
            .expect("primary environment")
            .cwd(),
        &PathUri::from_abs_path(&default_cwd)
    );
    assert_ne!(
        resumed_turn
            .environments
            .primary()
            .expect("primary environment")
            .cwd(),
        &PathUri::from_abs_path(&selected_cwd)
    );
}

#[tokio::test]
async fn explicit_installation_id_skips_codex_home_file() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let installation_id = uuid::Uuid::new_v4().to_string();
    let state_db = init_state_db(&config).await;
    let thread_store = thread_store_from_config(&config, state_db.clone());
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store,
        local_agent_graph_store_from_state_db(state_db.as_ref()),
        installation_id.clone(),
        /*external_time_provider*/ None,
    );

    let thread = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start thread with explicit installation id");

    assert!(!config.codex_home.join(INSTALLATION_ID_FILENAME).exists());
    assert_eq!(thread.thread.session.installation_id, installation_id);

    thread
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown thread");
    let _ = manager.remove_thread(&thread.thread_id).await;
}

#[tokio::test]
async fn resume_active_thread_from_rollout_returns_running_thread() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager.clone()),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );

    let source = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start source thread");
    source.thread.ensure_rollout_materialized().await;
    source
        .thread
        .flush_rollout()
        .await
        .expect("flush source rollout");
    let rollout_path = source
        .thread
        .rollout_path()
        .expect("source rollout path should exist");

    let resumed = manager
        .resume_thread_from_rollout(
            config,
            rollout_path,
            auth_manager,
            /*parent_trace*/ None,
            ClientMcpExtensions::default(),
        )
        .await
        .expect("resume active source thread");
    assert_eq!(resumed.thread_id, source.thread_id);
    assert!(Arc::ptr_eq(&resumed.thread, &source.thread));

    source
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown source thread");
}

#[tokio::test]
async fn resume_stopped_thread_from_rollout_spawns_new_thread() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager.clone()),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );

    let source = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start source thread");
    source.thread.ensure_rollout_materialized().await;
    source
        .thread
        .flush_rollout()
        .await
        .expect("flush source rollout");
    let rollout_path = source
        .thread
        .rollout_path()
        .expect("source rollout path should exist");
    source
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown source thread");

    let resumed = manager
        .resume_thread_from_rollout(
            config,
            rollout_path,
            auth_manager,
            /*parent_trace*/ None,
            ClientMcpExtensions::default(),
        )
        .await
        .expect("resume stopped source thread");
    assert_eq!(resumed.thread_id, source.thread_id);
    assert!(!Arc::ptr_eq(&resumed.thread, &source.thread));

    resumed
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown resumed thread");
}

#[tokio::test]
async fn resume_stopped_thread_from_rollout_preserves_thread_source() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let state_db = init_state_db(&config).await;
    let thread_store = thread_store_from_config(&config, state_db.clone());
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager.clone()),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store,
        local_agent_graph_store_from_state_db(state_db.as_ref()),
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );

    let source = manager
        .start_thread(StartThreadOptions {
            thread_source: Some(ThreadSource::User),
            environments: Some(Vec::new()),
            ..StartThreadOptions::new(config.clone())
        })
        .await
        .expect("start source thread");
    source.thread.ensure_rollout_materialized().await;
    source
        .thread
        .flush_rollout()
        .await
        .expect("flush source rollout");
    let rollout_path = source
        .thread
        .rollout_path()
        .expect("source rollout path should exist");
    source
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown source thread before resume");
    let _ = manager.remove_thread(&source.thread_id).await;

    let resumed = manager
        .resume_thread_from_rollout(
            config,
            rollout_path,
            auth_manager,
            /*parent_trace*/ None,
            ClientMcpExtensions::default(),
        )
        .await
        .expect("resume source thread");

    assert_eq!(
        resumed
            .thread
            .config_snapshot()
            .await
            .thread_source
            .as_ref(),
        Some(&ThreadSource::User)
    );

    resumed
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown resumed thread");
}

#[tokio::test]
async fn subtree_listing_uses_injected_graph_store_without_state_db() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let root_thread_id = ThreadId::new();
    let descendant_thread_ids = vec![ThreadId::new(), ThreadId::new()];
    let agent_graph_store = Arc::new(FakeAgentGraphStore {
        root_thread_id,
        descendant_thread_ids: descendant_thread_ids.clone(),
    });
    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        Some(agent_graph_store),
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );

    let mut expected_thread_ids = vec![root_thread_id];
    expected_thread_ids.extend(descendant_thread_ids);
    assert_eq!(
        manager
            .list_agent_subtree_thread_ids(root_thread_id)
            .await
            .expect("subtree should load from injected graph store"),
        expected_thread_ids
    );
}

#[tokio::test]
async fn rollout_path_resume_reads_history_through_thread_store() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    config.experimental_thread_store = ThreadStoreConfig::InMemory {
        id: format!("thread-manager-{}", uuid::Uuid::new_v4()),
    };
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let state_db = init_state_db(&config).await;
    let thread_store = thread_store_from_config(&config, state_db.clone());
    let in_memory_store = thread_store
        .as_any()
        .downcast_ref::<InMemoryThreadStore>()
        .expect("configured in-memory store");
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager.clone()),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store.clone(),
        local_agent_graph_store_from_state_db(state_db.as_ref()),
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );

    let source = manager
        .start_thread(StartThreadOptions::new(config.clone()))
        .await
        .expect("start source thread");
    source
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown source thread");
    let _ = manager.remove_thread(&source.thread_id).await;

    let rollout_path = config
        .codex_home
        .join("rollouts/source.jsonl")
        .to_path_buf();
    let resumed = manager
        .resume_thread_with_history(
            config.clone(),
            InitialHistory::Resumed(ResumedHistory {
                conversation_id: source.thread_id,
                history: Arc::new(vec![
                    RolloutItem::from_unrecorded_response_item(user_msg("hello")).expect("entry"),
                ]),
                rollout_path: Some(rollout_path.clone()),
            }),
            auth_manager.clone(),
            /*parent_trace*/ None,
            ClientMcpExtensions::default(),
        )
        .await
        .expect("seed rollout path in store");
    resumed
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown seeded resumed thread");
    let _ = manager.remove_thread(&resumed.thread_id).await;

    let resumed_from_path = manager
        .resume_thread_from_rollout(
            config.clone(),
            rollout_path.clone(),
            auth_manager,
            /*parent_trace*/ None,
            ClientMcpExtensions::default(),
        )
        .await
        .expect("resume from rollout path");
    assert_eq!(resumed_from_path.thread_id, resumed.thread_id);

    let calls = in_memory_store.calls().await;
    assert_eq!(calls.read_thread_by_rollout_path, 1);

    resumed_from_path
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown path-resumed thread");
}

#[tokio::test]
async fn metadata_update_without_result_reads_only_when_the_caller_needs_the_thread() {
    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    config.experimental_thread_store = ThreadStoreConfig::InMemory {
        id: format!("metadata-update-none-{}", uuid::Uuid::new_v4()),
    };
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let thread_store = thread_store_from_config(&config, /*state_db*/ None);
    let in_memory_store = thread_store
        .as_any()
        .downcast_ref::<InMemoryThreadStore>()
        .expect("configured in-memory store");
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store.clone(),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );
    let started = manager
        .start_thread(StartThreadOptions::new(config))
        .await
        .expect("start thread");
    started
        .thread
        .flush_rollout()
        .await
        .expect("flush initial metadata");
    manager
        .update_thread_metadata(
            started.thread_id,
            ThreadMetadataPatch {
                name: Some(Some("initial name".to_string())),
                ..Default::default()
            },
            /*include_archived*/ false,
        )
        .await
        .expect("flush pending live metadata before measuring calls");
    in_memory_store.omit_metadata_update_result_for_testing();

    let before_loaded_update = in_memory_store.calls().await;
    let loaded = manager
        .update_thread_metadata(
            started.thread_id,
            ThreadMetadataPatch {
                name: Some(Some("loaded name".to_string())),
                ..Default::default()
            },
            /*include_archived*/ false,
        )
        .await
        .expect("update loaded thread metadata");
    assert_eq!(loaded.name.as_deref(), Some("loaded name"));
    let after_loaded_update = in_memory_store.calls().await;
    assert_eq!(
        after_loaded_update.update_thread_metadata,
        before_loaded_update.update_thread_metadata + 1
    );
    assert_eq!(
        after_loaded_update.read_thread,
        before_loaded_update.read_thread + 1
    );

    started
        .thread
        .append_rollout_items(&[RolloutItem::EventMsg(EventMsg::UserMessage(
            UserMessageEvent {
                message: "completion-only metadata".to_string(),
                ..Default::default()
            },
        ))])
        .await
        .expect("append item with derived metadata");
    let after_completion_only_update = in_memory_store.calls().await;
    assert_eq!(
        after_completion_only_update.update_thread_metadata,
        after_loaded_update.update_thread_metadata + 1
    );
    assert_eq!(
        after_completion_only_update.read_thread,
        after_loaded_update.read_thread
    );

    started
        .thread
        .shutdown_and_wait()
        .await
        .expect("shutdown loaded thread");
    let _ = manager.remove_thread(&started.thread_id).await;
    let before_cold_update = in_memory_store.calls().await;
    let cold = manager
        .update_thread_metadata(
            started.thread_id,
            ThreadMetadataPatch {
                name: Some(Some("cold name".to_string())),
                ..Default::default()
            },
            /*include_archived*/ false,
        )
        .await
        .expect("update cold thread metadata");
    assert_eq!(cold.name.as_deref(), Some("cold name"));
    let after_cold_update = in_memory_store.calls().await;
    assert_eq!(
        after_cold_update.update_thread_metadata,
        before_cold_update.update_thread_metadata + 1
    );
    assert_eq!(
        after_cold_update.read_thread,
        before_cold_update.read_thread + 1
    );
}

#[tokio::test]
async fn new_uses_active_provider_for_model_refresh() {
    let server = MockServer::start().await;
    let models_mock = mount_models_once(&server, ModelsResponse { models: vec![] }).await;

    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");
    config.model_catalog = None;
    config.model_provider.base_url = Some(server.uri());
    config.model_provider.auth = Some(core_test_support::test_codex::model_catalog_auth());
    config.model_provider.requires_openai_auth = false;

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );

    let _ = manager
        .models_managers()
        .for_config(&config)
        .list_models(
            RefreshStrategy::Online,
            crate::test_support::default_http_client_factory(),
        )
        .await;
    assert_eq!(models_mock.requests().len(), 1);
}

#[tokio::test]
async fn injected_models_manager_controls_refresh_policy() {
    let server = MockServer::start().await;
    let _ = mount_models_once(&server, ModelsResponse { models: vec![] }).await;
    let _ = mount_models_once(&server, ModelsResponse { models: vec![] }).await;

    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");
    config.model_catalog = None;
    config.model_provider.base_url = Some(server.uri());
    config.model_provider.auth = Some(core_test_support::test_codex::model_catalog_auth());
    config.model_provider.requires_openai_auth = false;

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let provider = create_model_provider(
        config.model_provider.clone(),
        Some(Arc::clone(&auth_manager)),
    );
    let models_manager = provider.models_manager_without_cache(config.model_catalog.clone());
    let manager = ThreadManager::new(
        &config,
        auth_manager,
        models_manager,
        SessionSource::Custom("test-embedder".to_string()),
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );

    let http_client_factory = crate::test_support::default_http_client_factory();
    let _ = manager
        .models_managers()
        .for_config(&config)
        .list_models(
            RefreshStrategy::OnlineIfUncached,
            http_client_factory.clone(),
        )
        .await;
    let _ = manager
        .models_managers()
        .for_config(&config)
        .list_models(RefreshStrategy::OnlineIfUncached, http_client_factory)
        .await;

    assert_eq!(
        server.received_requests().await.unwrap_or_default().len(),
        2
    );
    assert!(
        !models_cache_path(
            &config.codex_home,
            &config.model_provider_id,
            &config.model_provider
        )
        .exists()
    );
}

#[test]
fn multi_agent_v2_interrupted_marker_uses_developer_input_message() {
    assert_eq!(
        developer_interrupted_marker(),
        ResponseItem::Message {
            id: None,
            role: "developer".to_string(),
            content: vec![ContentItem::InputText {
                text: format!(
                    "<turn_aborted>\n{}\n</turn_aborted>",
                    crate::context::TurnAborted::INTERRUPTED_DEVELOPER_GUIDANCE
                ),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: Some(
                InternalChatMessageMetadataPassthrough {
                    content_item_kinds: Some(vec![ContentItemKind(
                        "generic.turn_aborted".to_string()
                    )]),
                    ..Default::default()
                }
            ),
        }
    );
}

#[tokio::test]
async fn each_provider_lists_its_own_catalog_and_caches_it_apart() {
    let reasoning_server = MockServer::start().await;
    let reasoning_models =
        mount_models_once(&reasoning_server, ModelsResponse { models: vec![] }).await;
    let other_server = MockServer::start().await;
    let other_models = mount_models_once(&other_server, ModelsResponse { models: vec![] }).await;

    let temp_dir = tempdir().expect("tempdir");
    let mut config = test_config().await;
    config.codex_home = temp_dir.path().join("codex-home").abs();
    config.cwd = config.codex_home.abs();
    std::fs::create_dir_all(&config.codex_home).expect("create codex home");
    config.model_catalog = None;
    config.model_provider.base_url = Some(reasoning_server.uri());
    config.model_provider.auth = Some(core_test_support::test_codex::model_catalog_auth());
    config.model_provider.requires_openai_auth = false;
    let mut other = config.model_provider.clone();
    other.base_url = Some(other_server.uri());

    let auth_manager =
        AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-access-token"));
    let manager = ThreadManager::new(
        &config,
        auth_manager.clone(),
        build_models_manager(&config, auth_manager),
        SessionSource::Exec,
        Arc::new(codex_exec_server::EnvironmentManager::default_for_tests()),
        empty_extension_registry(),
        Arc::new(crate::test_support::EmptyUserInstructionsProvider),
        passthrough_image_store(),
        thread_store_from_config(&config, /*state_db*/ None),
        /*agent_graph_store*/ None,
        TEST_INSTALLATION_ID.to_string(),
        /*external_time_provider*/ None,
    );
    let managers = manager.models_managers();
    let http_client_factory = crate::test_support::default_http_client_factory();

    let reasoning = managers.for_config(&config);
    let _ = reasoning
        .list_models(RefreshStrategy::Online, http_client_factory.clone())
        .await;
    // Another provider does not take the first one's fresh cache for its own catalog.
    let other_manager = managers.for_provider("standin", &other, /*model_catalog*/ None);
    let _ = other_manager
        .list_models(RefreshStrategy::OnlineIfUncached, http_client_factory)
        .await;

    assert_eq!(reasoning_models.requests().len(), 1);
    assert_eq!(other_models.requests().len(), 1);
    assert!(
        models_cache_path(
            &config.codex_home,
            &config.model_provider_id,
            &config.model_provider
        )
        .exists()
    );
    assert!(models_cache_path(&config.codex_home, "standin", &other).exists());

    // The same definition keeps its manager; an edited one gets a new one.
    assert!(Arc::ptr_eq(&reasoning, &managers.for_config(&config)));
    assert!(Arc::ptr_eq(
        &other_manager,
        &managers.for_provider("standin", &other, /*model_catalog*/ None)
    ));
    let mut edited = other.clone();
    edited.base_url = Some(format!("{}/v2", other_server.uri()));
    assert!(!Arc::ptr_eq(
        &other_manager,
        &managers.for_provider("standin", &edited, /*model_catalog*/ None)
    ));
    assert_eq!(managers.all().len(), 3);
}

#[tokio::test]
async fn identical_provider_definitions_keep_separate_catalog_managers() {
    let config = test_config().await;
    let auth = AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-key"));
    let managers = ModelsManagers::new(
        config.codex_home.to_path_buf(),
        auth.clone(),
        config.model_provider_id.clone(),
        config.model_provider.clone(),
        config.model_catalog.clone(),
        build_models_manager(&config, auth),
    );
    assert!(!Arc::ptr_eq(
        &managers.for_config(&config),
        &managers.for_provider(
            "other-id",
            &config.model_provider,
            config.model_catalog.clone()
        ),
    ));
}

#[tokio::test]
async fn edited_provider_does_not_reload_the_previous_endpoints_cache() {
    let home = tempdir().expect("tempdir");
    let original_server = MockServer::start().await;
    let edited_server = MockServer::start().await;
    let original_models =
        mount_models_once(&original_server, ModelsResponse { models: vec![] }).await;
    let edited_models = mount_models_once(&edited_server, ModelsResponse { models: vec![] }).await;
    let mut config = test_config().await;
    config.codex_home = home.path().abs();
    config.model_provider_id = "custom".to_string();
    config.model_catalog = None;
    config.model_provider.base_url = Some(original_server.uri());
    config.model_provider.auth = Some(core_test_support::test_codex::model_catalog_auth());
    config.model_provider.requires_openai_auth = false;
    let auth = AuthManager::from_auth_for_testing(CodexAuth::from_api_key("test-key"));
    let managers = ModelsManagers::new(
        config.codex_home.to_path_buf(),
        auth.clone(),
        config.model_provider_id.clone(),
        config.model_provider.clone(),
        /*model_catalog*/ None,
        build_models_manager(&config, auth),
    );
    let http = crate::test_support::default_http_client_factory();
    managers
        .for_config(&config)
        .list_models(RefreshStrategy::Online, http.clone())
        .await;
    config.model_provider.base_url = Some(edited_server.uri());
    managers
        .for_config(&config)
        .list_models(RefreshStrategy::OnlineIfUncached, http)
        .await;
    assert_eq!(
        (
            original_models.requests().len(),
            edited_models.requests().len()
        ),
        (1, 1)
    );
}
