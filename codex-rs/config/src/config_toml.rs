//! Schema-heavy configuration TOML types used by Codex.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::Path;

use crate::permissions_toml::PermissionsToml;
use crate::profile_toml::ConfigProfile;
use crate::types::MarketplaceConfig;
use crate::types::McpServerConfig;
use crate::types::MemoriesToml;
use crate::types::OAuthCredentialsStoreMode;
use crate::types::OtelConfigToml;
use crate::types::PluginConfig;
use crate::types::SandboxWorkspaceWrite;
use crate::types::ShellEnvironmentPolicyToml;
use crate::types::SkillsConfig;
use codex_features::FeaturesToml;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::OPENAI_PROVIDER_ID;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::config_types::AutoCompactTokenLimitScope;
use codex_protocol::config_types::Personality;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::config_types::SandboxMode;
use codex_protocol::config_types::TrustLevel;
use codex_protocol::config_types::Verbosity;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::config_types::WebSearchToolConfig;
use codex_protocol::models::PermissionProfile;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_protocol::protocol::AskForApproval;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path::normalize_for_path_comparison;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;

const RESERVED_MODEL_PROVIDER_IDS: &[&str] = &[OPENAI_PROVIDER_ID];

pub const DEFAULT_PROJECT_DOC_MAX_BYTES: usize = 32 * 1024;

const fn default_project_doc_max_bytes() -> Option<usize> {
    Some(DEFAULT_PROJECT_DOC_MAX_BYTES)
}

fn default_project_doc_fallback_filenames() -> Option<Vec<String>> {
    Some(Vec::new())
}

const fn default_true() -> bool {
    true
}

/// Base config deserialized from ~/.jtwingman/config.toml.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ConfigToml {
    /// Optional override of model selection.
    pub model: Option<String>,

    /// Provider to use from the model_providers map.
    pub model_provider: Option<String>,

    /// Provider voice uses, from the model_providers map; `openai` when absent.
    pub voice_provider: Option<String>,

    /// The voice provider's model voice uses; the provider's default when absent.
    pub voice_model: Option<String>,

    /// Provider voice summaries use, from the model_providers map; when absent, the reasoning
    /// provider if it speaks the Responses API, else `openai`.
    pub voice_summary_provider: Option<String>,

    /// Provider web search uses, from the model_providers map; when absent, the reasoning
    /// provider if it speaks the Responses API, else `openai`.
    pub web_search_provider: Option<String>,

    /// Provider that transcribes attached audio, from the model_providers map; when absent, the
    /// reasoning provider if it speaks the Responses API, else `openai`.
    pub transcription_provider: Option<String>,

    /// Provider the approvals reviewer uses, from the model_providers map; `anthropic` when
    /// absent.
    pub approvals_reviewer_provider: Option<String>,

    /// Model the approvals reviewer uses; when absent, `claude-haiku-5-5` on the default
    /// provider, else the named provider's default model.
    pub approvals_reviewer_model: Option<String>,

    /// How long the approvals reviewer may take before the user decides, in milliseconds;
    /// 30 seconds when absent, at least one second.
    pub approvals_reviewer_timeout_ms: Option<u64>,

    /// Size of the context window for the model, in tokens.
    pub model_context_window: Option<i64>,

    /// Token usage threshold triggering auto-compaction of conversation history.
    pub model_auto_compact_token_limit: Option<i64>,

    /// Controls whether the auto-compaction limit applies to the full context or
    /// only to tokens after the carried prefix in the current compaction window.
    pub model_auto_compact_token_limit_scope: Option<AutoCompactTokenLimitScope>,

    /// Default approval policy for executing commands.
    #[schemars(with = "Option<crate::schema::ConfigAskForApproval>")]
    pub approval_policy: Option<AskForApproval>,

    /// Who reviews approval requests once they have been escalated: the user, or the
    /// approvals reviewer, which asks the user only when it cannot decide.
    pub approvals_reviewer: Option<ApprovalsReviewer>,

    #[serde(default)]
    pub shell_environment_policy: ShellEnvironmentPolicyToml,

    /// Whether the model may request a login shell for shell-based tools.
    /// Default to `true`
    ///
    /// If `true`, the model may request a login shell (`login = true`), and
    /// omitting `login` defaults to using a login shell.
    /// If `false`, the model can never use a login shell: `login = true`
    /// requests are rejected, and omitting `login` defaults to a non-login
    /// shell.
    pub allow_login_shell: Option<bool>,

    /// Sandbox mode to use.
    pub sandbox_mode: Option<SandboxMode>,

    /// Allow macOS sandbox writable roots at or beneath CODEX_HOME to traverse
    /// symlinks. Read only from the host's user config at startup; defaults to false.
    /// This grants no write access by itself, but trusts symlink targets even if
    /// they change between commands or lie outside CODEX_HOME.
    /// This setting has no effect on Linux or Windows.
    pub allow_symlinked_codex_home: Option<bool>,

    /// Sandbox configuration to apply if `sandbox` is `WorkspaceWrite`.
    pub sandbox_workspace_write: Option<SandboxWorkspaceWrite>,

    /// Default permissions profile to apply. Names starting with `:` refer to
    /// built-in profiles; other names are resolved from the `[permissions]`
    /// table.
    pub default_permissions: Option<String>,

    /// Named permissions profiles.
    #[serde(default)]
    pub permissions: Option<PermissionsToml>,

    /// System instructions.
    pub instructions: Option<String>,

    /// Developer instructions inserted as a `developer` role message.
    #[serde(default)]
    pub developer_instructions: Option<String>,

    /// Whether to inject the `<permissions instructions>` developer block.
    pub include_permissions_instructions: Option<bool>,

    /// Whether to inject the `<environment_context>` user block.
    pub include_environment_context: Option<bool>,

    /// Optional path to a file containing model instructions that will override
    /// the built-in instructions for the selected model. Users are STRONGLY
    /// DISCOURAGED from using this field, as deviating from the instructions
    /// sanctioned by Codex will likely degrade model performance.
    pub model_instructions_file: Option<AbsolutePathBuf>,

    /// Compact prompt used for history compaction.
    pub compact_prompt: Option<String>,

    /// Definition for MCP servers that Codex can reach out to for tool calls.
    #[serde(default)]
    // Uses the raw MCP input shape (custom deserialization) rather than `McpServerConfig`.
    #[schemars(schema_with = "crate::schema::mcp_servers_schema")]
    pub mcp_servers: HashMap<String, McpServerConfig>,

    /// Preferred backend for storing MCP OAuth credentials.
    /// keyring: Use an OS-specific keyring service.
    ///          https://github.com/openai/codex/blob/main/codex-rs/rmcp-client/src/oauth.rs#L2
    /// file: Use a file in the Codex home directory.
    /// auto (default): Use the OS-specific keyring service if available, otherwise use a file.
    #[serde(default)]
    pub mcp_oauth_credentials_store: Option<OAuthCredentialsStoreMode>,

    /// Optional fixed port for the local HTTP callback server used during MCP OAuth login.
    /// When unset, Codex will bind to an ephemeral port chosen by the OS.
    pub mcp_oauth_callback_port: Option<u16>,

    /// Optional redirect URI to use during MCP OAuth login.
    /// When set, this URI is used in the OAuth authorization request instead
    /// of the local listener address. The local callback listener still binds
    /// to 127.0.0.1 (using `mcp_oauth_callback_port` when provided).
    pub mcp_oauth_callback_url: Option<String>,

    /// Milliseconds to wait for optional MCP servers while building the initial tool catalog.
    ///
    /// Defaults to 1000. Set to 0 to disable the shared grace and wait for each
    /// server's configured `startup_timeout_sec` instead.
    pub mcp_optional_startup_grace_ms: Option<u64>,

    /// User-defined provider entries that extend the built-in list. Built-in
    /// IDs cannot be overridden.
    #[serde(default, deserialize_with = "deserialize_model_providers")]
    pub model_providers: HashMap<String, ModelProviderInfo>,

    /// Maximum total bytes of project instruction content across all selected environments.
    #[serde(default = "default_project_doc_max_bytes")]
    pub project_doc_max_bytes: Option<usize>,

    /// Ordered list of fallback filenames to look for when AGENTS.md is missing.
    #[serde(default = "default_project_doc_fallback_filenames")]
    pub project_doc_fallback_filenames: Option<Vec<String>>,

    /// Token budget applied when storing tool/function outputs in the context manager.
    pub tool_output_token_limit: Option<usize>,

    /// Maximum poll window for background terminal output (`write_stdin`), in milliseconds.
    /// Default: `300000` (5 minutes).
    pub background_terminal_max_timeout: Option<u64>,

    /// Seconds a thread must have no subscribers and no activity before app-server
    /// unloads it. Defaults to 60; zero unloads immediately. Changes require a server restart.
    pub thread_unload_delay_secs: Option<u64>,

    /// Profile to use from the `profiles` map.
    pub profile: Option<String>,

    /// Named profiles to facilitate switching between different configurations.
    #[serde(default)]
    pub profiles: HashMap<String, ConfigProfile>,

    /// Directory where Codex stores the SQLite state DB.
    /// Defaults to `$CODEX_SQLITE_HOME` when set. Otherwise uses `$CODEX_HOME`.
    pub sqlite_home: Option<AbsolutePathBuf>,

    /// Directory where the backend writes log files.
    /// Defaults to `$CODEX_HOME/log`.
    pub log_dir: Option<AbsolutePathBuf>,

    /// When set to `true`, `AgentReasoningRawContentEvent` events will be shown in the UI/output.
    /// Defaults to `false`.
    pub show_raw_agent_reasoning: Option<bool>,

    pub model_reasoning_effort: Option<ReasoningEffort>,
    pub model_reasoning_summary: Option<ReasoningSummary>,
    /// Optional verbosity control for GPT-5 models (Responses API `text.verbosity`).
    pub model_verbosity: Option<Verbosity>,

    /// Optional path to a JSON model catalog (applied on startup only).
    /// Per-thread `config` overrides are accepted but do not reapply this (no-ops).
    pub model_catalog_json: Option<AbsolutePathBuf>,

    /// Optionally specify a personality for the model
    pub personality: Option<Personality>,

    /// Optional explicit service tier request id for new turns (for example
    /// `default`, `priority`, or `flex`; legacy `fast` also works).
    pub service_tier: Option<String>,

    /// Bounded, product-owned metadata attached to every Responses API request.
    pub responses_api_metadata: Option<BTreeMap<String, String>>,

    /// Base URL override for the built-in `openai` model provider.
    pub openai_base_url: Option<String>,

    /// Experimental / do not use. Overrides only the realtime conversation
    /// websocket transport base URL (the `Op::RealtimeConversation`
    /// `/v1/realtime`
    /// connection) without changing normal provider HTTP requests. OpenAI's
    /// voice only.
    pub experimental_realtime_ws_base_url: Option<String>,
    /// Experimental / do not use. Overrides the realtime conversation
    /// websocket base URL of Qwen's voice, in place of the endpoint of the
    /// Qwen key's region.
    pub experimental_qwen_realtime_ws_base_url: Option<String>,
    /// Experimental / do not use. Realtime websocket session selection.
    /// Uses the public Realtime session configuration.
    #[serde(default)]
    pub realtime: Option<RealtimeToml>,
    /// Experimental / do not use. Overrides only the realtime conversation
    /// websocket transport instructions (the `Op::RealtimeConversation`
    /// `/ws` session.update instructions) without changing normal prompts.
    pub experimental_realtime_ws_backend_prompt: Option<String>,
    /// Experimental / do not use. Replaces the synthesized realtime startup
    /// context appended to websocket session instructions. An empty string
    /// disables startup context injection entirely.
    pub experimental_realtime_ws_startup_context: Option<String>,

    /// Experimental / do not use. Selects the thread store implementation.
    pub experimental_thread_store: Option<ThreadStoreToml>,
    pub projects: Option<HashMap<String, ProjectConfig>>,

    /// Controls the web search tool mode: disabled, cached, indexed, or live.
    pub web_search: Option<WebSearchMode>,

    /// Nested tools section for feature toggles
    pub tools: Option<ToolsToml>,

    /// Internal execution interruption settings.
    pub agents: Option<AgentsToml>,

    /// Memories subsystem settings.
    pub memories: Option<MemoriesToml>,

    /// User-level skill config entries keyed by SKILL.md path.
    pub skills: Option<SkillsConfig>,

    /// The shortcuts from the Shortcuts app that JT may run.
    pub shortcuts: Option<ShortcutsToml>,

    /// User-level plugin config entries keyed by plugin name.
    #[serde(default)]
    pub plugins: HashMap<String, PluginConfig>,

    /// User-level marketplace entries keyed by marketplace name.
    #[serde(default)]
    pub marketplaces: HashMap<String, MarketplaceConfig>,

    /// Centralized feature flags (new). Prefer this over individual toggles.
    #[serde(default)]
    // Injects known feature keys into the schema and forbids unknown keys.
    #[schemars(schema_with = "crate::schema::features_schema")]
    pub features: Option<FeaturesToml>,

    /// Suppress warnings about unstable (under development) features.
    pub suppress_unstable_features_warning: Option<bool>,

    /// Markers used to detect the project root when searching parent
    /// directories for `.jtwingman` folders. Defaults to [".git"] when unset.
    #[serde(default)]
    pub project_root_markers: Option<Vec<String>>,

    /// OTEL configuration.
    pub otel: Option<OtelConfigToml>,

    pub experimental_compact_prompt_file: Option<AbsolutePathBuf>,
    pub experimental_use_unified_exec_tool: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadStoreToml {
    Local {},
    #[schemars(skip)]
    InMemory {
        id: String,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ProjectConfig {
    pub trust_level: Option<TrustLevel>,
}

impl ProjectConfig {
    pub fn is_trusted(&self) -> bool {
        matches!(self.trust_level, Some(TrustLevel::Trusted))
    }

    pub fn is_untrusted(&self) -> bool {
        matches!(self.trust_level, Some(TrustLevel::Untrusted))
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RealtimeWsMode {
    #[default]
    Conversational,
    Transcription,
}

pub use codex_protocol::protocol::RealtimeVoice;

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct RealtimeConfig {
    #[serde(rename = "type")]
    pub session_type: RealtimeWsMode,
    /// The voice's name, one the voice adapter offers; its default when absent.
    pub voice: Option<String>,
    /// The model that transcribes what the user says; the voice adapter's default when absent.
    pub transcription_model: Option<String>,
    /// The model that transcribes audio the user attaches; the default when absent.
    pub attachment_transcription_model: Option<String>,
    /// Availability by canonical tool name; execution authority remains unchanged. A tool the
    /// map does not name reaches voice only when it is one of [`DEFAULT_VOICE_TOOLS`].
    #[serde(default)]
    pub tool_exposure: std::collections::BTreeMap<String, bool>,
    /// Whether each of the user's voice turns carries every display's screenshot as temporary
    /// context, on a voice that takes images and can remove them again.
    #[serde(default)]
    pub screen_context: bool,
}

/// The shared tools voice gets when the settings name none: voice hands its requests to
/// reasoning, so beside its own tools it keeps only the time.
pub const DEFAULT_VOICE_TOOLS: [&str; 1] = ["clock.curr_time"];

impl RealtimeConfig {
    /// Whether voice gets the tool, by its canonical name (`namespace.name`, `functions.name`
    /// without one) or its bare name.
    pub fn exposes(&self, canonical: &str, name: &str) -> bool {
        self.tool_exposure
            .get(canonical)
            .or_else(|| self.tool_exposure.get(name))
            .copied()
            .unwrap_or_else(|| DEFAULT_VOICE_TOOLS.contains(&canonical))
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct RealtimeToml {
    #[serde(rename = "type")]
    pub session_type: Option<RealtimeWsMode>,
    /// The voice's name, one the voice adapter offers; its default when absent.
    pub voice: Option<String>,
    /// The model that transcribes what the user says; the voice adapter's default when absent.
    pub transcription_model: Option<String>,
    /// The model that transcribes audio the user attaches; the default when absent.
    pub attachment_transcription_model: Option<String>,
    pub tool_exposure: Option<std::collections::BTreeMap<String, bool>>,
    /// Whether each of the user's voice turns carries every display's screenshot as temporary
    /// context, on a voice that takes images and can remove them again; off unless set.
    pub screen_context: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ToolsToml {
    #[serde(
        default,
        deserialize_with = "deserialize_optional_web_search_tool_config"
    )]
    pub web_search: Option<WebSearchToolConfig>,
    pub experimental_request_user_input: Option<ExperimentalRequestUserInput>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ExperimentalRequestUserInput {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WebSearchToolConfigInput {
    Enabled(bool),
    Config(WebSearchToolConfig),
}

fn deserialize_optional_web_search_tool_config<'de, D>(
    deserializer: D,
) -> Result<Option<WebSearchToolConfig>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<WebSearchToolConfigInput>::deserialize(deserializer)?;

    Ok(match value {
        None => None,
        Some(WebSearchToolConfigInput::Enabled(enabled)) => {
            let _ = enabled;
            None
        }
        Some(WebSearchToolConfigInput::Config(config)) => Some(config),
    })
}

/// The shortcuts from the Shortcuts app that JT may run.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ShortcutsToml {
    /// The shortcuts JT runs without asking, each by its name and the identifier it had when the
    /// user allowed it. Empty by default, so nothing runs until the user allows it.
    #[serde(default)]
    pub allowed: Vec<AllowedShortcut>,
}

/// A shortcut the user allowed. A shortcut renamed, or another one given its name, needs allowing
/// again.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct AllowedShortcut {
    /// The shortcut's name in the Shortcuts app.
    pub name: String,
    /// The shortcut's identifier, as `shortcuts list --show-identifiers` shows it.
    pub identifier: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct AgentsToml {
    /// Whether to record a model-visible message when an agent turn is interrupted.
    /// Defaults to true.
    pub interrupt_message: Option<bool>,
}

impl ConfigToml {
    /// Derive the effective permission profile from legacy sandbox config.
    ///
    /// Call this only after ruling out `default_permissions`: named
    /// `[permissions]` profiles must be compiled through the permissions
    /// profile pipeline, not reconstructed from `sandbox_mode`.
    pub async fn derive_permission_profile(
        &self,
        sandbox_mode_override: Option<SandboxMode>,
        active_project: Option<&ProjectConfig>,
        permission_profile_constraint: Option<&crate::Constrained<PermissionProfile>>,
    ) -> PermissionProfile {
        let configured_sandbox_mode = sandbox_mode_override.or(self.sandbox_mode);
        let resolved_sandbox_mode = configured_sandbox_mode
            .or_else(|| {
                // If no sandbox_mode is set but this directory has a trust decision,
                // default to workspace-write except on unsandboxed Windows where we
                // default to read-only.
                active_project
                    .filter(|project| project.is_trusted() || project.is_untrusted())
                    .map(|_| SandboxMode::WorkspaceWrite)
            })
            .unwrap_or_default();
        let effective_sandbox_mode = { resolved_sandbox_mode };

        let permission_profile = match effective_sandbox_mode {
            SandboxMode::ReadOnly => PermissionProfile::read_only(),
            SandboxMode::WorkspaceWrite => match self.sandbox_workspace_write.as_ref() {
                Some(SandboxWorkspaceWrite {
                    writable_roots,
                    network_access,
                    exclude_tmpdir_env_var,
                    exclude_slash_tmp,
                }) => {
                    let network_policy = if *network_access {
                        NetworkSandboxPolicy::Enabled
                    } else {
                        NetworkSandboxPolicy::Restricted
                    };
                    PermissionProfile::workspace_write_with(
                        writable_roots,
                        network_policy,
                        *exclude_tmpdir_env_var,
                        *exclude_slash_tmp,
                    )
                }
                None => PermissionProfile::workspace_write(),
            },
            SandboxMode::DangerFullAccess => PermissionProfile::Disabled,
        };
        if configured_sandbox_mode.is_none()
            && let Some(constraint) = permission_profile_constraint
            && let Err(err) = constraint.can_set(&permission_profile)
        {
            tracing::warn!(
                error = %err,
                "default sandbox policy is disallowed by requirements; falling back to required default"
            );
            PermissionProfile::read_only()
        } else {
            permission_profile
        }
    }

    /// Resolves the cwd to an existing project, or returns None if ConfigToml
    /// does not contain a project corresponding to cwd or the resolved git repo
    /// root for cwd.
    pub fn get_active_project(
        &self,
        resolved_cwd: &Path,
        repo_root: Option<&Path>,
    ) -> Option<ProjectConfig> {
        let projects = self.projects.as_ref()?;

        for normalized_cwd in normalized_project_lookup_keys(resolved_cwd) {
            if let Some(project_config) = project_config_for_lookup_key(projects, &normalized_cwd) {
                return Some(project_config);
            }
        }

        if let Some(repo_root) = repo_root {
            for normalized_repo_root in normalized_project_lookup_keys(repo_root) {
                if let Some(project_config_for_root) =
                    project_config_for_lookup_key(projects, &normalized_repo_root)
                {
                    return Some(project_config_for_root);
                }
            }
        }

        None
    }
}

/// Resolve raw and canonical paths as keys in the projects trust map.
fn normalized_project_lookup_keys(path: &Path) -> Vec<String> {
    let normalized_path = path.to_string_lossy().to_string();
    let normalized_canonical_path = normalize_for_path_comparison(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string();
    if normalized_path == normalized_canonical_path {
        vec![normalized_canonical_path]
    } else {
        vec![normalized_canonical_path, normalized_path]
    }
}

fn project_config_for_lookup_key(
    projects: &HashMap<String, ProjectConfig>,
    lookup_key: &str,
) -> Option<ProjectConfig> {
    projects.get(lookup_key).cloned()
}

pub fn validate_reserved_model_provider_ids(
    model_providers: &HashMap<String, ModelProviderInfo>,
) -> Result<(), String> {
    let mut conflicts = model_providers
        .keys()
        .filter(|key| RESERVED_MODEL_PROVIDER_IDS.contains(&key.as_str()))
        .map(|key| format!("`{key}`"))
        .collect::<Vec<_>>();
    conflicts.sort_unstable();
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "model_providers contains reserved built-in provider IDs: {}. \
Built-in providers cannot be overridden. Rename your custom provider (for example, `openai-custom`).",
            conflicts.join(", ")
        ))
    }
}

pub fn validate_model_providers(
    model_providers: &HashMap<String, ModelProviderInfo>,
) -> Result<(), String> {
    validate_reserved_model_provider_ids(model_providers)?;
    for (key, provider) in model_providers {
        if provider.name.trim().is_empty() {
            return Err(format!(
                "model_providers.{key}: provider name must not be empty"
            ));
        }
        provider
            .validate()
            .map_err(|message| format!("model_providers.{key}: {message}"))?;
    }
    Ok(())
}

fn deserialize_model_providers<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, ModelProviderInfo>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let model_providers = HashMap::<String, ModelProviderInfo>::deserialize(deserializer)?;
    validate_model_providers(&model_providers).map_err(serde::de::Error::custom)?;
    Ok(model_providers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_unload_delay_requires_nonnegative_seconds() {
        for value in ["-1", "1.5", "\"60\""] {
            let error =
                toml::from_str::<ConfigToml>(&format!("thread_unload_delay_secs = {value}"))
                    .expect_err("idle timeout must be a nonnegative integer");
            assert!(error.to_string().contains("thread_unload_delay_secs"));
        }
    }

    #[test]
    fn shortcuts_allow_list_reads_and_defaults_empty() {
        let config = toml::from_str::<ConfigToml>(
            r#"
[shortcuts]
allowed = [{ name = "Log water", identifier = "6F0D2C1A-1111-4E8B-9C3D-000000000001" }]
"#,
        )
        .expect("an allow-list reads");
        assert_eq!(
            config.shortcuts.map(|shortcuts| shortcuts.allowed),
            Some(vec![AllowedShortcut {
                name: "Log water".to_string(),
                identifier: "6F0D2C1A-1111-4E8B-9C3D-000000000001".to_string(),
            }])
        );

        // Nothing is allowed until the user allows it: no section, or a section with no list.
        let unset = toml::from_str::<ConfigToml>("").expect("an empty config reads");
        assert_eq!(unset.shortcuts, None);
        let empty = toml::from_str::<ConfigToml>("[shortcuts]\n").expect("an empty section reads");
        assert_eq!(empty.shortcuts, Some(ShortcutsToml::default()));
        assert_eq!(ShortcutsToml::default().allowed, Vec::new());

        // An entry needs both its name and its identifier.
        toml::from_str::<ConfigToml>("[shortcuts]\nallowed = [{ name = \"Log water\" }]\n")
            .expect_err("an entry without its identifier is refused");
    }

    #[test]
    fn screen_context_is_off_by_default() {
        let parse = |text: &str| {
            toml::from_str::<ConfigToml>(text)
                .expect("realtime settings")
                .realtime
                .and_then(|realtime| realtime.screen_context)
        };
        assert_eq!(
            [
                parse(""),
                parse("[realtime]\nvoice = \"marin\""),
                parse("[realtime]\nscreen_context = true"),
                parse("[realtime]\nscreen_context = false"),
            ],
            [None, None, Some(true), Some(false)]
        );
        assert!(toml::from_str::<ConfigToml>("[realtime]\nscreen_context = \"on\"").is_err());
    }
}
