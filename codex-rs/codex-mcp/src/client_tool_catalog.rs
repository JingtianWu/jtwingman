//! Tool catalog state and synchronization owned by one live MCP client.
//!
//! Reusing the client preserves this state; a replacement client starts a new
//! catalog. Snapshot reads and revision-checked calls keep the locks private;
//! calls retain raw tools and eligibility from the same published runtime.

use std::future::Future;
use std::sync::Arc;

use tokio::sync::RwLock;

use crate::tools::ToolInfo;

pub(crate) struct ClientToolCatalog {
    current: RwLock<ToolCatalogSnapshot>,
}

pub(crate) struct ToolCatalogSnapshot {
    /// Revision of the catalog captured at client startup.
    pub(crate) revision: u64,
    pub(crate) tools: Vec<ToolInfo>,
}

impl ClientToolCatalog {
    pub(crate) fn new(tools: Vec<ToolInfo>) -> Self {
        Self {
            current: RwLock::new(ToolCatalogSnapshot { revision: 0, tools }),
        }
    }

    pub(crate) async fn read<R>(&self, read: impl FnOnce(&ToolCatalogSnapshot) -> R) -> R {
        let current = self.current.read().await;
        read(&current)
    }

    /// Reject stale calls before preparation and hold catalog authority until execution finishes.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "catalog publication must wait for call preparation and execution"
    )]
    pub(crate) async fn run_with_revision<R, F, Fut>(
        &self,
        expected_revision: u64,
        run: F,
    ) -> Option<R>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = R>,
    {
        let current = self.current.read().await;
        if current.revision != expected_revision {
            return None;
        }
        let result = run().await;
        drop(current);
        Some(result)
    }
}

/// A binding cache key includes client identity, since new clients start at zero.
#[derive(Clone)]
pub(crate) struct ClientToolCatalogRevision {
    pub(crate) catalog: Arc<ClientToolCatalog>,
    pub(crate) revision: u64,
}

impl PartialEq for ClientToolCatalogRevision {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.catalog, &other.catalog) && self.revision == other.revision
    }
}

impl Eq for ClientToolCatalogRevision {}
