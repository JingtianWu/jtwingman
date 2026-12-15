//! Reads recorded projects and preserves conversation project assignments.

use sqlx::QueryBuilder;
use sqlx::Row;
use sqlx::Sqlite;

use super::StateRuntime;
use crate::Project;
use crate::ProjectRoot;

const PROJECT_SELECT: &str = "SELECT projects.*,
    (SELECT MAX(recency_at_ms) FROM threads
     WHERE project_id = projects.id AND archived = 0) AS recency_at_ms
    FROM projects";

impl StateRuntime {
    pub async fn set_thread_project(
        &self,
        thread_id: &str,
        project_id: Option<&str>,
    ) -> anyhow::Result<Option<Option<String>>> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        if let Some(project_id) = project_id {
            let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM projects WHERE id = ?")
                .bind(project_id)
                .fetch_one(&mut *tx)
                .await?;
            if exists == 0 {
                tx.rollback().await?;
                anyhow::bail!("project not found: {project_id}");
            }
        }
        let previous =
            sqlx::query_scalar::<_, Option<String>>("SELECT project_id FROM threads WHERE id = ?")
                .bind(thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(previous) = previous else {
            tx.rollback().await?;
            return Ok(None);
        };
        if previous.as_deref() != project_id {
            sqlx::query("UPDATE threads SET project_id = ? WHERE id = ?")
                .bind(project_id)
                .bind(thread_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(Some(previous))
    }

    pub async fn get_project(&self, id: &str) -> anyhow::Result<Option<Project>> {
        let mut tx = self.pool.begin().await?;
        let row = QueryBuilder::<Sqlite>::new(PROJECT_SELECT)
            .push(" WHERE id = ")
            .push_bind(id)
            .build()
            .fetch_optional(&mut *tx)
            .await?;
        let project = match row {
            Some(row) => Some(project_from_row_in_tx(&mut tx, &row).await?),
            None => None,
        };
        tx.commit().await?;
        Ok(project)
    }
}

async fn project_from_row_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    row: &sqlx::sqlite::SqliteRow,
) -> anyhow::Result<Project> {
    let id: String = row.try_get("id")?;
    let roots =
        sqlx::query("SELECT path FROM project_roots WHERE project_id = ? ORDER BY position ASC")
            .bind(&id)
            .fetch_all(&mut **tx)
            .await?
            .into_iter()
            .map(|row| {
                Ok(ProjectRoot {
                    path: row.try_get("path")?,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
    project_from_row(row, roots)
}

fn project_from_row(
    row: &sqlx::sqlite::SqliteRow,
    roots: Vec<ProjectRoot>,
) -> anyhow::Result<Project> {
    Ok(Project {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        roots,
        metadata: serde_json::from_str(&row.try_get::<String, _>("metadata")?)?,
        position: row.try_get("position")?,
        created_at_ms: row.try_get("created_at_ms")?,
        updated_at_ms: row.try_get("updated_at_ms")?,
        recency_at_ms: row.try_get("recency_at_ms")?,
    })
}

#[cfg(test)]
#[path = "projects_tests.rs"]
mod tests;
