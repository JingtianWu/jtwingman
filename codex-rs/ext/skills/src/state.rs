use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;

use codex_exec_server::Environment;
use codex_exec_server::FileSystemSandboxContext;
use codex_extension_api::ExtensionMetrics;
use codex_protocol::capabilities::SelectedCapabilityRoot;

use crate::SkillsExtensionConfig;
use crate::catalog::SkillAuthority;
use crate::catalog::SkillCatalog;
use crate::catalog::SkillCatalogEntry;
use crate::catalog::SkillPackageId;
use crate::catalog::SkillReadResult;
use crate::provider::SkillListQuery;
use crate::sources::SkillProviders;

pub(crate) struct SkillsSessionState {
    pub(crate) extension_metrics: Option<Arc<dyn ExtensionMetrics>>,
}

pub(crate) struct SkillsThreadState {
    config: Mutex<SkillsExtensionConfig>,
    executor_cache: Mutex<Vec<CachedExecutorCatalog>>,
    executor_discovery_cache: Mutex<Option<CachedExecutorDiscoveryCatalog>>,
    pub(crate) executor_read_snapshot: Mutex<Option<ExecutorReadSnapshot>>,
}

impl SkillsThreadState {
    pub(crate) fn new(config: SkillsExtensionConfig) -> Self {
        Self {
            config: Mutex::new(config),
            executor_cache: Mutex::new(Vec::new()),
            executor_discovery_cache: Mutex::new(None),
            executor_read_snapshot: Mutex::new(None),
        }
    }

    pub(crate) fn config(&self) -> SkillsExtensionConfig {
        self.config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn set_config(&self, config: SkillsExtensionConfig) {
        *self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
    }

    /// Returns catalogs for stable selected roots.
    ///
    /// Successful catalogs, including empty or warning-bearing catalogs, remain cached until
    /// this thread state is dropped. Catalogs backed by failed discovery are not cached, so
    /// later steps can recover. There is no filesystem watcher because selected roots are stable.
    #[tracing::instrument(
        name = "skills.executor.catalog_snapshot",
        level = "info",
        skip_all,
        fields(root_count = query.executor_roots.len())
    )]
    pub(crate) async fn executor_catalog_snapshot(
        &self,
        providers: &SkillProviders,
        mut query: SkillListQuery,
    ) -> SkillCatalog {
        if query.executor_capability_discovery.is_some() {
            return self
                .executor_discovery_catalog_snapshot(providers, query)
                .await;
        }
        let roots = std::mem::take(&mut query.executor_roots);
        let mut catalog = SkillCatalog::default();
        for root in roots {
            query.executor_roots = vec![root.clone()];
            catalog.extend(
                self.executor_root_catalog(providers, root, query.clone())
                    .await,
            );
        }
        catalog
    }

    async fn executor_discovery_catalog_snapshot(
        &self,
        providers: &SkillProviders,
        query: SkillListQuery,
    ) -> SkillCatalog {
        let discovery_failed = query
            .executor_capability_discovery
            .as_ref()
            .is_some_and(|discovery| discovery.roots().iter().any(|root| root.result.is_err()));
        let sandbox_contexts = query
            .executor_capability_discovery
            .as_ref()
            .map(|discovery| discovery.sandbox_contexts().clone())
            .unwrap_or_default();
        if let Some(cached) = self
            .executor_discovery_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|cached| {
                cached.roots == query.executor_roots && cached.sandbox_contexts == sandbox_contexts
            })
        {
            return cached.catalog.clone();
        }
        let roots = query.executor_roots.clone();
        let discovered = providers.list_executor_for_turn(query).await;
        if discovery_failed {
            return discovered;
        }
        let mut cache = self
            .executor_discovery_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = cache
            .as_ref()
            .filter(|cached| cached.roots == roots && cached.sandbox_contexts == sandbox_contexts)
        {
            return cached.catalog.clone();
        }
        *cache = Some(CachedExecutorDiscoveryCatalog {
            roots,
            sandbox_contexts,
            catalog: discovered.clone(),
        });
        discovered
    }

    #[tracing::instrument(name = "skills.executor.catalog_root", level = "info", skip_all)]
    async fn executor_root_catalog(
        &self,
        providers: &SkillProviders,
        root: SelectedCapabilityRoot,
        query: SkillListQuery,
    ) -> SkillCatalog {
        if let Some(cached) = self
            .executor_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|cached| cached.root == root)
        {
            return cached.catalog.clone();
        }

        let discovered = providers.list_executor_for_turn(query).await;
        let mut cache = self
            .executor_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = cache.iter().find(|cached| cached.root == root) {
            return cached.catalog.clone();
        }
        cache.push(CachedExecutorCatalog {
            root,
            catalog: discovered.clone(),
        });
        discovered
    }
}

/// One bounded executor resource, retained for continuations until replacement or thread drop.
/// Interleaved resources may evict it; misses reread and validate the content-bound cursor.
pub(crate) struct ExecutorReadSnapshot {
    pub(crate) authority: SkillAuthority,
    pub(crate) package: SkillPackageId,
    // Named environments can be replaced; do not reuse their old resource or keep them alive.
    pub(crate) environment: Weak<Environment>,
    pub(crate) sandbox: Option<FileSystemSandboxContext>,
    pub(crate) result: Arc<SkillReadResult>,
}

struct CachedExecutorCatalog {
    root: SelectedCapabilityRoot,
    catalog: SkillCatalog,
}

struct CachedExecutorDiscoveryCatalog {
    roots: Vec<SelectedCapabilityRoot>,
    sandbox_contexts: HashMap<String, FileSystemSandboxContext>,
    catalog: SkillCatalog,
}

#[derive(Default)]
pub(crate) struct EmittedCatalogBudgetWarnings(Mutex<HashSet<String>>);

impl EmittedCatalogBudgetWarnings {
    pub(crate) fn insert(&self, warning: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(warning.to_string())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SkillsTurnState {
    pub(crate) catalog: SkillCatalog,
    pub(crate) selected_entries: Vec<SkillCatalogEntry>,
    pub(crate) warnings: Vec<String>,
    pub(crate) main_prompts_injected: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostSkillsCatalogInWorldState;

#[derive(Clone, Debug, Default)]
pub(crate) struct ExecutorSkillsStepState(pub(crate) SkillCatalog);

#[derive(Clone, Debug, Default)]
pub(crate) struct HostSkillsStepState;
