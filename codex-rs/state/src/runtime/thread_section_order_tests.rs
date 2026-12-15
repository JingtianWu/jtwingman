use super::StateRuntime;
use crate::runtime::test_support::test_thread_metadata;
use crate::runtime::test_support::unique_temp_dir;
use anyhow::Result;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use std::collections::HashMap;

#[tokio::test]
async fn thread_section_ordering_batches_persisted_positions_and_entry_times() -> Result<()> {
    let codex_home = unique_temp_dir();
    let runtime = StateRuntime::init(
        crate::SqliteConfig::new_for_testing(codex_home.as_path().abs()),
        "test-provider".to_string(),
    )
    .await?;
    let first = ThreadId::new();
    let second = ThreadId::new();
    let unsectioned = ThreadId::new();
    let missing = ThreadId::new();

    for thread_id in [first, second, unsectioned] {
        runtime
            .upsert_thread(&test_thread_metadata(
                &codex_home,
                thread_id,
                codex_home.clone(),
            ))
            .await?;
    }

    for (thread_id, position) in [(first, 1_000_000_i64), (second, 2_000_000)] {
        sqlx::query("UPDATE threads SET thread_section_id = ?, section_position = ?, section_entered_at_ms = 1789660000123 WHERE id = ?")
            .bind(crate::PINNED_THREAD_SECTION_ID).bind(position).bind(thread_id.to_string())
            .execute(runtime.pool.as_ref()).await?;
    }
    let first_entered_at = runtime
        .get_thread(first)
        .await?
        .expect("first pinned thread should exist")
        .section_entered_at;
    let second_entered_at = runtime
        .get_thread(second)
        .await?
        .expect("second pinned thread should exist")
        .section_entered_at;

    assert_eq!(
        runtime
            .get_thread_section_ordering(&[first, second, unsectioned, missing, first])
            .await?,
        HashMap::from([
            (first, (Some(1_000_000), first_entered_at)),
            (second, (Some(2_000_000), second_entered_at)),
            (unsectioned, (None, None)),
        ])
    );
    assert_eq!(
        runtime.get_thread_section_ordering(&[]).await?,
        HashMap::new()
    );

    Ok(())
}
