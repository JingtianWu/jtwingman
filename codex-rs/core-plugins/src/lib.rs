mod loaded_cache_metrics;
pub mod loader;
mod manager;
pub mod manifest;
mod marketplace_policy;
mod provider;
mod skill_snapshots;
pub mod store;
#[cfg(test)]
mod test_support;

pub const OPENAI_CURATED_MARKETPLACE_NAME: &str = "openai-curated";
pub const OPENAI_API_CURATED_MARKETPLACE_NAME: &str = "openai-api-curated";
pub const OPENAI_BUNDLED_MARKETPLACE_NAME: &str = "openai-bundled";
pub(crate) const OPENAI_BUNDLED_ALPHA_MARKETPLACE_NAME: &str = "openai-bundled-alpha";
pub(crate) const OPENAI_PRIMARY_RUNTIME_MARKETPLACE_NAME: &str = "openai-primary-runtime";

pub fn is_openai_curated_marketplace_name(name: &str) -> bool {
    name == OPENAI_CURATED_MARKETPLACE_NAME || name == OPENAI_API_CURATED_MARKETPLACE_NAME
}

pub type LoadedPlugin = codex_plugin::LoadedPlugin<codex_config::McpServerConfig>;
pub type PluginLoadOutcome = codex_plugin::PluginLoadOutcome<codex_config::McpServerConfig>;

pub use manager::PluginsConfigInput;
pub use manager::PluginsManager;
pub use provider::ExecutorPluginProvider;
pub use provider::ExecutorPluginProviderError;
pub use provider::ResolvedExecutorPlugin;
