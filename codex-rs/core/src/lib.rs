//! Root of the `codex-core` library.
//!
//! The OpenAI adapter is the only part that speaks OpenAI's Responses format: `client`,
//! `client_common`'s request building, `responses_metadata`, `responses_retry`,
//! `responses_records`, `history_entries` (the bridge between Responses items and JT's
//! entries), `tools::executed_tool_calls` and remote compaction (`compact_remote*`). The
//! Anthropic adapter, `anthropic_client`, speaks Anthropic's Messages API through
//! `codex-anthropic`, and the Chat Completions adapter, `chat_completions_client`, speaks Chat
//! Completions through `codex-chat-completions`; `contract_bridge` turns entries into the brain
//! contract and back, and `contract_stream` turns both adapters' events into JT's stream.
//! Everything else works on JT's entries.

// Prevent accidental direct writes to stdout/stderr in library code. All
// user-visible output must go through the appropriate abstraction (e.g.,
// backend events or the tracing stack).
#![deny(clippy::print_stdout, clippy::print_stderr)]

mod apply_patch;
mod clicks;
mod client;
mod client_common;
pub use clicks::Click;
pub use clicks::user_clicked;
mod realtime_context;
mod realtime_conversation;
pub use realtime_conversation::voice_names;
mod voice_adapters;
pub use voice_adapters::VoiceCatalog;
pub use voice_adapters::voice_catalog;
mod realtime_history;
mod realtime_playback;
pub use realtime_history::transcript_entry;
mod realtime_prompt;
mod realtime_tools;
mod reasoning_delegation;
mod responses_metadata;
mod responses_retry;
pub(crate) mod session;
pub use codex_protocol::turn_input::NotSubmittedReason;
pub use codex_protocol::turn_input::RecoverTurnRequest;
pub use codex_protocol::turn_input::StartIfIdleSubmission;
pub use codex_protocol::turn_input::SteerSubmission;
pub use codex_protocol::turn_input::TurnInput;
pub use codex_protocol::turn_input::TurnInputRequest;
pub use codex_protocol::turn_input::TurnInputSubmission;
pub use codex_protocol::turn_input::TurnStartOptions;
pub use responses_metadata::CodexResponsesMetadata;
pub use turn_metadata::detached_memory_responses_metadata;
mod codex_thread;
mod compact_model_fallback;
mod compact_remote;
mod compact_remote_history;
mod compact_remote_v2;
mod compact_token_budget;
mod contract_bridge;
mod contract_stream;
mod responses_records;
pub use codex_network_proxy::EnvironmentNetworkPolicy;
pub use codex_network_proxy::NetworkDomainPermission;
pub use codex_network_proxy::NetworkDomainPermissionEntry;
pub use codex_network_proxy::NetworkDomainPermissions;
pub use codex_network_proxy::NetworkUnixSocketPermission;
pub use codex_network_proxy::NetworkUnixSocketPermissions;
pub use codex_protocol::mcp_policy::EnvironmentMcpPolicy;
pub use codex_protocol::protocol::EnvironmentConfig;
pub use codex_thread::BackgroundTerminalInfo;
pub use codex_thread::CodexThread;
pub use codex_thread::CodexThreadSettingsOverrides;
pub use codex_thread::ThreadConfigSnapshot;
pub use session::turn_context::TurnContext;
pub use tools::app_scope::bundle_id_of as app_bundle_id;
pub use tools::handlers::invalid_arguments as invalid_tool_arguments;
pub use tools::step_context::DisplayScreenshot;
pub use tools::step_context::ScreenContext;
pub use tools::step_context::ToolStepContext;
pub use tools::step_context::ToolStepContextSource;
pub use tools::thinking_modes::ProviderSearch;
mod agent;
mod agent_tools_host;
mod anthropic_client;
mod apple_fm_client;
mod awaiting_user;
mod bedrock_client;
mod chat_completions_client;
mod command_canonicalization;
pub mod config;
pub mod context;
mod context_manager;
mod current_time;
pub mod desktop_driver;
mod elicitation;
mod environment_selection;
pub mod exec;
pub mod exec_env;
mod exec_policy;
mod executor_notices;
mod executors;
mod worker_screenshots;
mod workers;
pub use executor_notices::OpenRequest;
pub use executor_notices::UserAnswers;
pub use executor_notices::UserInput;
pub use executor_notices::feed_inbox;
pub use executors::ScheduledRun;
pub use executors::ScheduledTask;
pub use executors::Work;
pub use executors::WorkError;
pub use executors::admit as admit_work;
pub use executors::executor_env;
pub use executors::manager as executor_manager;
pub use executors::pause_everything;
pub use executors::resume_everything;
pub use executors::retry_work;
pub use executors::start_work;
pub use executors::supply_goal_judge;
pub use workers::WebSearchOffer;
#[cfg(test)]
mod git_info_tests;
mod goal_judge;
mod google_client;
mod image_preparation;
mod installation_id;
pub(crate) mod mcp;
mod mcp_tool_exposure;
mod network_policy_decision;
mod ollama_client;
mod radius_client;
pub use mcp::McpManager;
mod original_image_detail;
pub use codex_mcp::SandboxState;
mod mcp_tool_call;
pub(crate) mod mention_syntax;
pub(crate) mod utils;
pub use mention_syntax::PLUGIN_TEXT_MENTION_SIGIL;
pub use mention_syntax::TOOL_MENTION_SIGIL;
pub use utils::path_utils;
pub(crate) mod plugins;
pub use plugins::plugins_manager_for_config;
#[doc(hidden)]
pub(crate) mod prompt_debug;
#[doc(hidden)]
pub use prompt_debug::build_prompt_input;
pub(crate) mod mentions {
    pub(crate) use crate::plugins::collect_explicit_plugin_mentions;
    pub(crate) use crate::plugins::collect_tool_mentions_from_messages;
}
mod sandbox_tags;
pub mod sandboxing;
mod session_startup_prewarm;
mod skills;
pub(crate) use skills::maybe_emit_implicit_skill_invocation;
pub(crate) use skills::skills_load_input_from_config;
mod stream_events_utils;
pub mod test_support;
mod unified_exec;
pub use client::X_RESPONSESAPI_INCLUDE_TIMING_METRICS_HEADER;
pub use codex_protocol::config_types::ModelProviderAuthInfo;
mod event_mapping;
mod history_entries;
mod thread_manager;
pub use codex_protocol::models::web_search_action_detail;
pub use thread_manager::ModelsManagers;
pub use thread_manager::NewThread;
pub use thread_manager::StartThreadOptions;
pub use thread_manager::ThreadManager;
pub use thread_manager::ThreadShutdownReport;
pub use thread_manager::build_models_manager;
pub use thread_manager::local_agent_graph_store_from_state_db;
pub use thread_manager::passthrough_image_store;
pub use thread_manager::thread_store_from_config;
#[deprecated(note = "use ThreadManager")]
pub type ConversationManager = ThreadManager;
#[deprecated(note = "use NewThread")]
pub type NewConversation = NewThread;
#[deprecated(note = "use CodexThread")]
pub type CodexConversation = CodexThread;
pub(crate) mod agents_md;
mod agents_md_manager;
pub use agents_md::DEFAULT_AGENTS_MD_FILENAME;
pub use agents_md::LOCAL_AGENTS_MD_FILENAME;
pub use agents_md::LoadedAgentsMd;
mod rollout;
mod rollout_budget;
pub(crate) mod safety;
mod session_rollout_init_error;
pub mod shell;
pub(crate) mod shell_snapshot;
pub mod spawn;
pub(crate) mod state_db_bridge;
pub use state_db_bridge::StateDbHandle;
pub use state_db_bridge::init_state_db;
mod thread_rollout_truncation;
mod tools;
pub(crate) mod turn_diff_tracker;
mod turn_metadata;
mod turn_timing;
pub use rollout::ARCHIVED_SESSIONS_SUBDIR;
pub use rollout::Cursor;
pub use rollout::INTERACTIVE_SESSION_SOURCES;
pub use rollout::RolloutRecorder;
pub use rollout::RolloutRecorderParams;
pub use rollout::SESSIONS_SUBDIR;
pub use rollout::SessionMeta;
pub use rollout::SortDirection;
pub use rollout::ThreadItem;
pub use rollout::ThreadSortKey;
pub use rollout::ThreadsPage;
pub use rollout::append_thread_name;
pub use rollout::find_archived_thread_path_by_id_str;
#[deprecated(note = "use find_thread_path_by_id_str")]
pub use rollout::find_conversation_path_by_id_str;
pub use rollout::find_thread_meta_by_name_str;
pub use rollout::find_thread_name_by_id;
pub use rollout::find_thread_names_by_ids;
pub use rollout::find_thread_path_by_id_str;
pub use rollout::parse_cursor;
pub use rollout::read_session_meta_line;
pub use rollout::rollout_date_parts;
mod function_tool;
mod state;
mod tasks;
pub mod util;

pub use client::ModelClient;
pub use client::ModelClientSession;
pub use client::X_CODEX_INSTALLATION_ID_HEADER;
pub use client::X_CODEX_ROUTING_HINT_HEADER;
pub use client::X_CODEX_TURN_METADATA_HEADER;
pub use client_common::Prompt;
pub use client_common::ResponseEvent;
pub use client_common::ResponseStream;
pub use compact::message_entry_text;
pub use current_time::SleepFuture;
pub use current_time::TimeFuture;
pub use current_time::TimeProvider;
pub use event_mapping::parse_entry_turn_item;
pub use exec_policy::ExecPolicyError;
pub use exec_policy::check_execpolicy_for_warnings;
pub use exec_policy::format_exec_policy_error_with_source;
pub use exec_policy::load_exec_policy;
pub use installation_id::resolve_installation_id;
pub use responses_records::parse_turn_item;
pub mod compact;
mod memory_usage;
pub mod otel_init;
