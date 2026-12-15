use crate::LoadedPlugin;
use crate::PluginLoadOutcome;
use crate::loaded_cache_metrics::RequestOutcome;
use crate::loaded_cache_metrics::{self};
use crate::loader::load_plugins_from_layer_stack;
use crate::loader::log_plugin_load_errors;
use crate::marketplace_policy::configured_plugins_from_stack;
use crate::skill_snapshots::new_plugin_skill_snapshots;
use crate::store::PluginStore;
use codex_config::ConfigLayerStack;
use codex_config::SkillConfigRules;
use codex_config::skill_config_rules_from_stack;
use codex_config::types::PluginConfig;
use codex_plugin::PluginId;
use codex_protocol::protocol::Product;
use codex_skills::SkillRootLoader;
use codex_skills::SkillRootSnapshots;
use codex_utils_plugins::PluginSkillRoot;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;
use tokio::sync::Semaphore;
use tracing::instrument;
use tracing::warn;

const LOADED_PLUGINS_CACHE_CAPACITY: usize = 8;

#[derive(Debug, Clone)]
pub struct PluginsConfigInput {
    pub config_layer_stack: ConfigLayerStack,
    pub plugins_enabled: bool,
}

impl PluginsConfigInput {
    pub fn new(config_layer_stack: ConfigLayerStack, plugins_enabled: bool) -> Self {
        Self {
            config_layer_stack,
            plugins_enabled,
        }
    }
}

pub struct PluginsManager {
    codex_home: PathBuf,
    store: PluginStore,
    loaded_plugins_cache: Mutex<LoadedPluginsCache>,
    loaded_plugins_load_semaphore: Semaphore,
    skill_root_loader: Arc<dyn SkillRootLoader<PluginSkillRoot>>,
    restriction_product: Option<Product>,
}

#[derive(Clone)]
struct LoadedPluginsCacheEntry {
    key: PluginLoadCacheKey,
    plugins: Vec<LoadedPlugin>,
    plugin_skill_snapshots: SkillRootSnapshots<PluginSkillRoot>,
}

#[derive(Default)]
struct LoadedPluginsCache {
    generation: u64,
    // Most recently used first.
    entries: VecDeque<LoadedPluginsCacheEntry>,
}

impl LoadedPluginsCache {
    fn get(
        &mut self,
        key: &PluginLoadCacheKey,
        store: &PluginStore,
    ) -> Option<&LoadedPluginsCacheEntry> {
        let index = self.entries.iter().position(|entry| &entry.key == key)?;
        let entry = self.entries.remove(index)?;
        // Another process can replace installed versions without invalidating this manager.
        // Keep the parsed skills paired with the installation whose paths they advertise.
        if entry.plugins.iter().any(|plugin| {
            let Ok(plugin_id) = PluginId::parse(&plugin.config_name) else {
                return false;
            };
            let installed_root = store
                .active_plugin_root(&plugin_id)
                .unwrap_or_else(|| store.plugin_base_root(&plugin_id));
            installed_root != plugin.root
        }) {
            return None;
        }
        self.entries.push_front(entry);
        self.entries.front()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct PluginLoadCacheKey {
    configured_plugins: HashMap<String, PluginConfig>,
    skill_config_rules: SkillConfigRules,
}

impl PluginLoadCacheKey {
    fn from_config(config: &PluginsConfigInput, codex_home: &Path) -> Self {
        Self {
            configured_plugins: configured_plugins_from_stack(
                &config.config_layer_stack,
                codex_home,
            ),
            skill_config_rules: skill_config_rules_from_stack(&config.config_layer_stack),
        }
    }
}

impl PluginsManager {
    pub fn new(
        codex_home: PathBuf,
        skill_root_loader: Arc<dyn SkillRootLoader<PluginSkillRoot>>,
    ) -> Self {
        Self::new_with_options(codex_home, Some(Product::Codex), skill_root_loader)
    }

    pub fn new_with_options(
        codex_home: PathBuf,
        restriction_product: Option<Product>,
        skill_root_loader: Arc<dyn SkillRootLoader<PluginSkillRoot>>,
    ) -> Self {
        Self {
            codex_home: codex_home.clone(),
            store: PluginStore::new(codex_home),
            loaded_plugins_cache: Mutex::new(LoadedPluginsCache::default()),
            loaded_plugins_load_semaphore: Semaphore::new(/*permits*/ 1),
            skill_root_loader,
            restriction_product,
        }
    }

    /// Returns skill snapshots parsed while loading the matching plugin cache entry.
    pub fn plugin_skill_snapshots_for_config(
        &self,
        config: &PluginsConfigInput,
    ) -> Option<SkillRootSnapshots<PluginSkillRoot>> {
        if !config.plugins_enabled {
            return None;
        }
        let key = PluginLoadCacheKey::from_config(config, &self.codex_home);
        self.loaded_plugins_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key, &self.store)
            .map(|cached| cached.plugin_skill_snapshots.clone())
    }

    #[instrument(name = "plugins_for_config", level = "info", skip_all, fields(plugins_enabled = config.plugins_enabled))]
    pub async fn plugins_for_config(&self, config: &PluginsConfigInput) -> PluginLoadOutcome {
        if !config.plugins_enabled {
            return PluginLoadOutcome::default();
        }
        let key = PluginLoadCacheKey::from_config(config, &self.codex_home);
        if let Some(plugins) = self.cached_loaded_plugins(&key) {
            RequestOutcome::Hit.record();
            return PluginLoadOutcome::from_plugins(plugins);
        }
        let wait_started = Instant::now();
        let load_permit = self.loaded_plugins_load_semaphore.acquire().await;
        loaded_cache_metrics::record_duration(
            loaded_cache_metrics::WAIT_DURATION,
            wait_started.elapsed(),
        );
        let Ok(_load_permit) = load_permit else {
            warn!("plugin load semaphore closed");
            return PluginLoadOutcome::default();
        };
        if let Some(plugins) = self.cached_loaded_plugins(&key) {
            RequestOutcome::HitAfterWait.record();
            return PluginLoadOutcome::from_plugins(plugins);
        }
        let generation = self.loaded_plugins_cache_generation();
        let snapshots = new_plugin_skill_snapshots();
        let started = Instant::now();
        let plugins = load_plugins_from_layer_stack(
            &config.config_layer_stack,
            &self.store,
            Some(&snapshots),
            self.restriction_product,
            self.skill_root_loader.as_ref(),
        )
        .await;
        loaded_cache_metrics::record_duration(
            loaded_cache_metrics::LOAD_DURATION,
            started.elapsed(),
        );
        log_plugin_load_errors(&plugins);
        self.cache_loaded_plugins_if_current(generation, key, plugins.clone(), snapshots);
        RequestOutcome::Load.record();
        PluginLoadOutcome::from_plugins(plugins)
    }

    pub fn clear_cache(&self) {
        let mut cache = self
            .loaded_plugins_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.generation = cache.generation.wrapping_add(1);
        cache.entries.clear();
        drop(cache);
        loaded_cache_metrics::record_event("clear");
    }
    fn cached_loaded_plugins(&self, key: &PluginLoadCacheKey) -> Option<Vec<LoadedPlugin>> {
        self.loaded_plugins_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key, &self.store)
            .map(|cached| cached.plugins.clone())
    }
    fn loaded_plugins_cache_generation(&self) -> u64 {
        match self.loaded_plugins_cache.lock() {
            Ok(cache) => cache.generation,
            Err(err) => err.into_inner().generation,
        }
    }
    fn cache_loaded_plugins_if_current(
        &self,
        generation: u64,
        key: PluginLoadCacheKey,
        plugins: Vec<LoadedPlugin>,
        plugin_skill_snapshots: SkillRootSnapshots<PluginSkillRoot>,
    ) {
        let mut cache = match self.loaded_plugins_cache.lock() {
            Ok(cache) => cache,
            Err(err) => err.into_inner(),
        };
        if cache.generation != generation {
            return;
        }
        cache.entries.retain(|entry| entry.key != key);
        cache.entries.push_front(LoadedPluginsCacheEntry {
            key,
            plugins,
            plugin_skill_snapshots,
        });
        let evicted = cache.entries.len() > LOADED_PLUGINS_CACHE_CAPACITY;
        cache.entries.truncate(LOADED_PLUGINS_CACHE_CAPACITY);
        drop(cache);
        if evicted {
            loaded_cache_metrics::record_event("capacity_eviction");
        }
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
