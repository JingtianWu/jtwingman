use super::LocalThreadStore;
use crate::StoredProject;
use crate::StoredProjectRoot;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;

pub(super) async fn read_project(
    store: &LocalThreadStore,
    project_id: String,
) -> ThreadStoreResult<Option<StoredProject>> {
    state(store)?
        .get_project(&project_id)
        .await
        .map(|project| project.map(stored_project))
        .map_err(internal)
}

fn state(store: &LocalThreadStore) -> ThreadStoreResult<&codex_rollout::StateDbHandle> {
    store
        .state_db
        .as_ref()
        .ok_or(ThreadStoreError::Unsupported {
            operation: "projects",
        })
}

fn internal(error: impl std::fmt::Display) -> ThreadStoreError {
    ThreadStoreError::Internal {
        message: error.to_string(),
    }
}

fn stored_project(project: codex_state::Project) -> StoredProject {
    StoredProject {
        id: project.id,
        name: project.name,
        roots: project
            .roots
            .into_iter()
            .map(|root| StoredProjectRoot { path: root.path })
            .collect(),
        metadata: project.metadata,
        position: project.position,
        created_at_ms: project.created_at_ms,
        updated_at_ms: project.updated_at_ms,
        recency_at_ms: project.recency_at_ms,
    }
}
