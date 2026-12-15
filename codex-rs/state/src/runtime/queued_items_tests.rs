use super::*;
use crate::runtime::test_support::test_thread_metadata;
use crate::runtime::test_support::unique_temp_dir;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;

async fn runtime_with_thread() -> (Arc<StateRuntime>, ThreadId) {
    let home = unique_temp_dir();
    let runtime = StateRuntime::init(
        crate::SqliteConfig::new_for_testing(home.as_path().abs()),
        "test-provider".to_string(),
    )
    .await
    .expect("state runtime");
    let thread_id = ThreadId::new();
    let metadata = test_thread_metadata(home.as_path(), thread_id, home.clone());
    runtime.upsert_thread(&metadata).await.unwrap();
    (runtime, thread_id)
}

#[tokio::test]
async fn deleting_a_thread_removes_its_queue() {
    let (runtime, thread_id) = runtime_with_thread().await;
    sqlx::query("INSERT INTO queued_items (id, thread_id, payload_json, queue_order, created_at_ms, updated_at_ms) VALUES ('fixture-item', ?, ?, 0, 1, 1)")
        .bind(thread_id.to_string())
        .bind(r#"{"n":1}"#)
        .execute(runtime.thread_queue.pool.as_ref())
        .await
        .expect("legacy queue fixture should insert");
    assert_eq!(1, runtime.delete_thread(thread_id).await.unwrap());
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM queued_items WHERE thread_id = ?")
            .bind(thread_id.to_string())
            .fetch_one(runtime.thread_queue.pool.as_ref())
            .await
            .expect("legacy queue count");
    assert_eq!(remaining, 0);
}
