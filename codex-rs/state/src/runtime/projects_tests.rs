use std::collections::BTreeMap;

use codex_protocol::ThreadId;
use codex_protocol::protocol::SessionSource;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;

use super::*;
use crate::ThreadMetadataBuilder;
use crate::runtime::test_support::unique_temp_dir;

#[tokio::test]
async fn recorded_project_preserves_metadata_and_conversation_assignments() -> anyhow::Result<()> {
    let home = unique_temp_dir();
    let runtime = StateRuntime::init(
        crate::SqliteConfig::new_for_testing(home.as_path().abs()),
        "test-provider".to_string(),
    )
    .await?;
    let thread_id = ThreadId::default();
    let metadata = ThreadMetadataBuilder::new(
        thread_id,
        home.join("thread.jsonl"),
        chrono::Utc::now(),
        SessionSource::Cli,
    )
    .build("test-provider");
    runtime.upsert_thread(&metadata).await?;

    let roots = vec![
        ProjectRoot {
            path: "/tmp/one".to_string(),
        },
        ProjectRoot {
            path: "/tmp/two".to_string(),
        },
    ];
    let project_id = "recorded-project";
    sqlx::query("INSERT INTO projects (id, name, position, metadata, created_at_ms, updated_at_ms) VALUES (?, 'Work', 0, ?, 1, 1)")
        .bind(project_id)
        .bind(serde_json::to_string(&BTreeMap::from([("color", "blue")]))?)
        .execute(runtime.pool.as_ref()).await?;
    for (position, root) in roots.iter().enumerate() {
        sqlx::query("INSERT INTO project_roots (project_id, position, path) VALUES (?, ?, ?)")
            .bind(project_id)
            .bind(i64::try_from(position)?)
            .bind(&root.path)
            .execute(runtime.pool.as_ref())
            .await?;
    }
    runtime
        .set_thread_project(&thread_id.to_string(), Some(project_id))
        .await?;
    let project = runtime
        .get_project(project_id)
        .await?
        .expect("recorded project");
    assert_eq!(project.position, 0);
    assert_eq!(project.roots, roots);
    assert_eq!(
        runtime.get_thread(thread_id).await?.unwrap().project_id,
        Some(project.id.clone())
    );

    runtime
        .touch_thread_updated_at(thread_id, chrono::Utc::now())
        .await?;
    assert_eq!(
        runtime.get_project(&project.id).await?,
        Some(project.clone())
    );

    runtime
        .mark_archived(
            thread_id,
            home.join("archived.jsonl").as_path(),
            chrono::Utc::now(),
        )
        .await?;
    assert_eq!(
        runtime.get_project(&project.id).await?,
        Some(Project {
            recency_at_ms: None,
            ..project.clone()
        })
    );
    runtime
        .mark_unarchived(thread_id, &metadata.rollout_path)
        .await?;
    assert_eq!(
        runtime.get_project(&project.id).await?,
        Some(project.clone())
    );
    runtime
        .mark_archived(thread_id, &metadata.rollout_path, chrono::Utc::now())
        .await?;
    let active_thread_id = ThreadId::default();
    let active_metadata = ThreadMetadataBuilder::new(
        active_thread_id,
        home.join("active.jsonl"),
        chrono::Utc::now(),
        SessionSource::Cli,
    )
    .build("test-provider");
    runtime.upsert_thread(&active_metadata).await?;
    runtime
        .set_thread_project(&active_thread_id.to_string(), Some(&project.id))
        .await?
        .expect("active thread exists");
    let active_recency = runtime
        .get_thread(active_thread_id)
        .await?
        .unwrap()
        .recency_at
        .timestamp_millis();
    runtime
        .mark_unarchived(thread_id, &metadata.rollout_path)
        .await?;
    let active_project = Project {
        recency_at_ms: Some(active_recency),
        ..project.clone()
    };
    assert_eq!(
        runtime.get_project(&project.id).await?,
        Some(active_project)
    );
    runtime
        .set_thread_project(&active_thread_id.to_string(), /*project_id*/ None)
        .await?;
    assert_eq!(
        runtime.get_project(&project.id).await?,
        Some(project.clone())
    );
    runtime
        .set_thread_project(&active_thread_id.to_string(), Some(&project.id))
        .await?;
    runtime.delete_thread(active_thread_id).await?;
    assert_eq!(
        runtime.get_project(&project.id).await?,
        Some(project.clone())
    );
    Ok(())
}
