// Aggregates all former standalone integration tests as modules.
use codex_apply_patch::CODEX_CORE_APPLY_PATCH_ARG1;
#[cfg(unix)]
use codex_exec_server::CODEX_ARG0_EXEC_HELPER_ARG1;
use codex_exec_server::CODEX_FS_HELPER_ARG1;
use codex_test_binary_support::TestBinaryDispatchGuard;
use codex_test_binary_support::TestBinaryDispatchMode;
use codex_test_binary_support::configure_test_binary_dispatch;
use ctor::ctor;

// This code runs before any other tests are run.
// It allows the test binary to behave like codex and dispatch to apply_patch and filesystem/process helpers
// based on the arg0.
// NOTE: this doesn't work on ARM
#[ctor]
pub static CODEX_ALIASES_TEMP_DIR: Option<TestBinaryDispatchGuard> = {
    configure_test_binary_dispatch("codex-core-tests", |_exe_name, argv1| {
        if argv1 == Some(CODEX_CORE_APPLY_PATCH_ARG1) {
            return TestBinaryDispatchMode::DispatchArg0Only;
        }
        #[cfg(unix)]
        if argv1 == Some(CODEX_ARG0_EXEC_HELPER_ARG1) {
            return TestBinaryDispatchMode::DispatchArg0Only;
        }
        if argv1 == Some(CODEX_FS_HELPER_ARG1) {
            return TestBinaryDispatchMode::DispatchArg0Only;
        }
        TestBinaryDispatchMode::InstallAliases
    })
};

#[cfg(not(target_os = "windows"))]
mod abort_tasks;
mod additional_context;
mod agent_tools;
mod agent_websocket;
mod agents_md;
mod amazon_bedrock;
mod amazon_bedrock_mantle;
mod anthropic_messages;
#[cfg(unix)]
mod anthropic_vertex;
#[cfg(unix)]
mod apple_fm;
mod apply_patch_cli;
mod apply_patch_serialization;
#[cfg(target_os = "macos")]
mod apply_patch_system_aliases;
#[cfg(not(target_os = "windows"))]
mod approvals;
mod approvals_reviewer;
mod audio_truncation;
mod authority_gate;
mod catalog_permission_messages;
mod chat_completions;
mod client;
mod client_websockets;
mod code_mode;
mod code_mode_elicitation;
mod codex_delegation;
mod compact;
mod compact_remote;
mod compact_remote_parity;
mod compact_resume_fork;
mod content_filter;
mod context_annotations;
mod credential_profiles;
mod current_time_reminder;
mod cyber_exec_policy;
mod deprecation_notice;
mod desktop_lane;
mod exec;
mod exec_policy;
#[cfg(not(target_os = "windows"))]
mod extension_sandbox;
mod external_auth;
mod gemini;
mod git_enrichment;
mod image_rollout;
mod inbox_tool;
mod injected_models_cache;
mod items;
mod json_result;
mod live_catalog;
mod managed_requirements;
mod mcp_optional_startup_grace;
#[cfg(unix)]
mod mcp_refresh_cleanup;
mod mcp_startup_refresh_http_proxy;
mod mcp_tool_cache;
mod mcp_tool_exposure;
mod mcp_turn_metadata;
#[cfg(unix)]
mod microsoft_foundry;
mod model_overrides;
mod model_runtime_selectors;
mod model_switching;
mod model_visible_layout;
mod models_cache_ttl;
mod models_etag_responses;
mod network_approval;
mod ollama;
mod otel;
mod override_updates;
mod pending_input;
mod permissions_messages;
mod personality;
mod plugins;
mod prompt_caching;
mod prompt_debug_tests;
mod quota_exceeded;
mod radius;
mod read_transcript;
mod realtime_audio;
mod realtime_capabilities;
mod realtime_conversation;
mod realtime_delegation;
mod realtime_idle_reconnect;
mod realtime_inbox;
mod realtime_interrupted_tool;
mod realtime_news_hold;
mod realtime_push_to_talk;
mod realtime_qwen;
mod realtime_report_ids;
mod realtime_running_work;
mod realtime_session_limit;
mod realtime_sketch;
mod realtime_steps;
mod realtime_unanswered_input;
mod realtime_usage;
mod realtime_voice_delegates;
mod reasoning_effort_override;
mod regional_keys;
mod registry_providers;
mod remote_models;
#[cfg(not(target_os = "windows"))]
mod removed_sign_ins;
mod request_permissions;
#[cfg(not(target_os = "windows"))]
mod request_permissions_tool;
mod request_user_input;
mod request_user_input_async;
mod responses_lite;
mod resume;
mod resume_warning;
mod retry_after;
mod rmcp_client;
mod rollout_budget;
mod rollout_compression;
mod rollout_list_find;
mod safety_check_downgrade;
mod schedules_by_voice;
mod screen_aware_turns;
mod screen_history;
mod search_tool;
mod settings_commits;
mod shell_snapshot;
mod sign_in;
mod skills;
mod skills_extension;
mod sqlite_state;
mod step_settings;
mod step_settings_snapshots;
mod stream_error_allows_next_turn;
mod stream_no_completed;
mod thinking_modes;
mod thinking_steps;
mod token_budget;
mod token_usage_rollout;
mod tool_call_items;
mod tool_harness;
mod tool_lifecycle;
mod tool_parallelism;
mod tools;
mod truncation;
mod turn_input_submission;
mod turn_state;
mod unified_exec;
mod unified_exec_stdin_approval;
mod unified_exec_stdin_review_size;
#[cfg(unix)]
mod unstable_features_warning;
mod usage_ledger;
mod view_image;
mod web_search;
mod websocket_fallback;
mod window_headers;
mod worker_briefing;
mod worker_browser_tab;
mod worker_control;
mod worker_delegation;
mod worker_drafts;
mod worker_locked_mac;
mod worker_mode;
mod worker_needs_jt_app;
mod worker_pause;
mod worker_pdf_form;
mod worker_receipts;
mod worker_time_caps;
mod workspace_roots;
mod worktree_trust;
