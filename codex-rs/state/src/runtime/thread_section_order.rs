use super::StateRuntime;
use chrono::DateTime;
use chrono::Utc;
use codex_protocol::ThreadId;
use sqlx::QueryBuilder;
use sqlx::Sqlite;
use std::collections::HashMap;

impl StateRuntime {
    /// Read persisted section ordering for multiple threads in one SQLite query.
    pub async fn get_thread_section_ordering(
        &self,
        thread_ids: &[ThreadId],
    ) -> anyhow::Result<HashMap<ThreadId, (Option<i64>, Option<DateTime<Utc>>)>> {
        if thread_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let mut builder = QueryBuilder::<Sqlite>::new(
            "SELECT id, section_position, section_entered_at_ms FROM threads WHERE id IN (",
        );
        let mut separated = builder.separated(", ");
        for thread_id in thread_ids {
            separated.push_bind(thread_id.to_string());
        }
        separated.push_unseparated(")");

        let rows = builder
            .build_query_as::<(String, Option<i64>, Option<i64>)>()
            .fetch_all(self.pool.as_ref())
            .await?;
        rows.into_iter()
            .map(|(thread_id, section_position, section_entered_at_ms)| {
                let thread_id = ThreadId::try_from(thread_id)?;
                let section_entered_at = section_entered_at_ms
                    .map(|millis| {
                        DateTime::<Utc>::from_timestamp_millis(millis).ok_or_else(|| {
                            anyhow::anyhow!("invalid unix timestamp millis: {millis}")
                        })
                    })
                    .transpose()?;
                Ok((thread_id, (section_position, section_entered_at)))
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "thread_section_order_tests.rs"]
mod tests;
