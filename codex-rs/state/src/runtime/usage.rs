use super::*;
use anyhow::anyhow;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

/// How long [`UsageStore::flush`] waits for the writer before readers go ahead without it.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
/// How long closing waits for the writer to write what is still queued.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest period a usage report covers; older rows are pruned at start-up.
const USAGE_RETENTION_DAYS: i64 = 365;
/// Start-up pruning runs at most once in this many hours.
const PRUNE_INTERVAL_HOURS: i64 = 24;
/// The `usage_meta` key holding when start-up pruning last ran, in Unix milliseconds.
const LAST_PRUNE_KEY: &str = "last_prune_at_ms";

/// The kind of work a model call or tool call served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// Slow thinking in a conversation, with its compaction and summaries.
    Conversation,
    /// Voice replies, transcription and voice's own tool calls.
    Voice,
    /// A background agent's steps, including scheduled runs.
    Task,
}

impl UsageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::Voice => "voice",
            Self::Task => "task",
        }
    }
}

impl TryFrom<&str> for UsageKind {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> anyhow::Result<Self> {
        match value {
            "conversation" => Ok(Self::Conversation),
            "voice" => Ok(Self::Voice),
            "task" => Ok(Self::Task),
            other => Err(anyhow!("unknown usage kind `{other}`")),
        }
    }
}

/// The tokens one completed model call used, who it served and what it is estimated to cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageCall {
    /// When the call completed; reports take a period by this time.
    pub occurred_at: DateTime<Utc>,
    pub thread_id: ThreadId,
    pub kind: UsageKind,
    /// The conversation a task served; `None` on a conversation's own rows, whose thread is
    /// the conversation.
    pub conversation_id: Option<ThreadId>,
    /// The background agent that made the call, for a task.
    pub agent: Option<String>,
    /// The delegation the task runs under.
    pub delegation_id: Option<String>,
    /// The schedule that started the run, for a scheduled run.
    pub schedule_id: Option<String>,
    /// The auxiliary job the call did, such as compaction, instead of a reply.
    pub auxiliary_task: Option<String>,
    pub provider: String,
    pub api: String,
    pub model: String,
    pub billing_base_url: Option<String>,
    pub billing_mode: Option<String>,
    /// Input tokens neither read from nor written to the prompt cache.
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    /// The audio part of the input tokens.
    pub input_audio_tokens: i64,
    /// The audio part of the output tokens.
    pub output_audio_tokens: i64,
    /// Estimated cost in billionths of a US dollar; `None` when it is unknown.
    pub estimated_cost_nanos: Option<i64>,
    pub cost_status: String,
    pub cost_source: String,
    pub pricing_version: Option<String>,
}

/// One tool call, counted by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageToolCall {
    pub occurred_at: DateTime<Utc>,
    pub thread_id: ThreadId,
    pub kind: UsageKind,
    /// The conversation a task served, as on [`UsageCall`].
    pub conversation_id: Option<ThreadId>,
    pub agent: Option<String>,
    pub schedule_id: Option<String>,
    pub name: String,
}

enum UsageCommand {
    Call(Box<UsageCall>),
    ToolCall(Box<UsageToolCall>),
    Flush(oneshot::Sender<()>),
    Stop(oneshot::Sender<()>),
}

/// Per-call model usage and tool counts, written by one queued writer off the caller's path.
#[derive(Clone)]
pub struct UsageStore {
    pub(super) pool: Arc<SqlitePool>,
    sender: mpsc::UnboundedSender<UsageCommand>,
}

impl UsageStore {
    pub(crate) fn new(pool: Arc<SqlitePool>) -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        tokio::spawn(run_usage_writer(Arc::clone(&pool), receiver));
        Self { pool, sender }
    }

    /// Queue one model call's usage. Never blocks and never fails the caller; a row the
    /// writer cannot write is logged.
    pub fn record_call(&self, call: UsageCall) {
        if self
            .sender
            .send(UsageCommand::Call(Box::new(call)))
            .is_err()
        {
            warn!("usage store is closed; a model call's usage was not recorded");
        }
    }

    /// Queue one tool call for the tool counts.
    pub fn record_tool_call(&self, call: UsageToolCall) {
        if self
            .sender
            .send(UsageCommand::ToolCall(Box::new(call)))
            .is_err()
        {
            warn!("usage store is closed; a tool call was not counted");
        }
    }

    /// Wait until every row queued before this call is written. Returns false when the
    /// writer did not get there in time; reads then miss the rows still queued.
    pub async fn flush(&self) -> bool {
        let (reply, done) = oneshot::channel();
        if self.sender.send(UsageCommand::Flush(reply)).is_err() {
            // The writer has stopped after writing everything queued before it.
            return true;
        }
        matches!(tokio::time::timeout(FLUSH_TIMEOUT, done).await, Ok(Ok(())))
    }

    /// Model calls that completed at or after `since`, oldest first.
    pub async fn calls_since(&self, since: DateTime<Utc>) -> anyhow::Result<Vec<UsageCall>> {
        sqlx::query(
            r#"
SELECT
    occurred_at_ms,
    thread_id,
    kind,
    conversation_id,
    agent,
    delegation_id,
    schedule_id,
    auxiliary_task,
    provider,
    api,
    model,
    billing_base_url,
    billing_mode,
    input_tokens,
    cache_read_tokens,
    cache_write_tokens,
    output_tokens,
    reasoning_tokens,
    input_audio_tokens,
    output_audio_tokens,
    estimated_cost_nanos,
    cost_status,
    cost_source,
    pricing_version
FROM usage_calls
WHERE occurred_at_ms >= ?
ORDER BY occurred_at_ms, id
            "#,
        )
        .bind(since.timestamp_millis())
        .fetch_all(self.pool.as_ref())
        .await?
        .iter()
        .map(usage_call_from_row)
        .collect()
    }

    /// Tool calls made at or after `since`, oldest first.
    pub async fn tool_calls_since(
        &self,
        since: DateTime<Utc>,
    ) -> anyhow::Result<Vec<UsageToolCall>> {
        sqlx::query(
            r#"
SELECT occurred_at_ms, thread_id, kind, conversation_id, agent, schedule_id, name
FROM usage_tool_calls
WHERE occurred_at_ms >= ?
ORDER BY occurred_at_ms, id
            "#,
        )
        .bind(since.timestamp_millis())
        .fetch_all(self.pool.as_ref())
        .await?
        .iter()
        .map(usage_tool_call_from_row)
        .collect()
    }

    /// Delete a conversation's usage, including rows still queued for it, with the usage of the
    /// tasks it delegated. Scheduled runs' usage stays.
    pub(crate) async fn delete_thread_usage(&self, thread_id: ThreadId) -> anyhow::Result<()> {
        if !self.flush().await {
            // Keep the thread and its retry graph until queued usage can be deleted too.
            return Err(anyhow!(
                "usage writer did not flush before deleting thread usage"
            ));
        }
        let thread_id = thread_id.to_string();
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "DELETE FROM usage_calls \
             WHERE thread_id = ?1 OR (conversation_id = ?1 AND schedule_id IS NULL)",
        )
        .bind(&thread_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM usage_tool_calls \
             WHERE thread_id = ?1 OR (conversation_id = ?1 AND schedule_id IS NULL)",
        )
        .bind(&thread_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Write what is still queued, then close the database. Rows recorded afterwards are
    /// logged as not recorded.
    pub async fn close(&self) {
        let (reply, stopped) = oneshot::channel();
        if self.sender.send(UsageCommand::Stop(reply)).is_ok()
            && tokio::time::timeout(STOP_TIMEOUT, stopped).await.is_err()
        {
            warn!(
                "usage writer did not stop within {}s; queued usage was not written",
                STOP_TIMEOUT.as_secs()
            );
        }
        self.pool.close().await;
    }
}

/// Writes queued rows in order. A failed write is logged and the writer goes on; a stop
/// request is answered once everything queued before or with it is written.
async fn run_usage_writer(
    pool: Arc<SqlitePool>,
    mut receiver: mpsc::UnboundedReceiver<UsageCommand>,
) {
    let mut stop_replies = Vec::new();
    while let Some(command) = receiver.recv().await {
        match command {
            UsageCommand::Call(call) => {
                if let Err(err) = insert_usage_call(pool.as_ref(), &call).await {
                    warn!(
                        "failed to record model usage for thread {}: {err}",
                        call.thread_id
                    );
                }
            }
            UsageCommand::ToolCall(call) => {
                if let Err(err) = insert_usage_tool_call(pool.as_ref(), &call).await {
                    warn!(
                        "failed to count tool call `{}` for thread {}: {err}",
                        call.name, call.thread_id
                    );
                }
            }
            UsageCommand::Flush(reply) => {
                let _ = reply.send(());
            }
            UsageCommand::Stop(reply) => {
                // Refuse new rows, then drain what is already queued.
                receiver.close();
                stop_replies.push(reply);
            }
        }
    }
    for reply in stop_replies {
        let _ = reply.send(());
    }
}

async fn insert_usage_call(pool: &SqlitePool, call: &UsageCall) -> anyhow::Result<()> {
    sqlx::query(
        r#"
INSERT INTO usage_calls (
    occurred_at_ms,
    thread_id,
    kind,
    conversation_id,
    agent,
    delegation_id,
    schedule_id,
    auxiliary_task,
    provider,
    api,
    model,
    billing_base_url,
    billing_mode,
    input_tokens,
    cache_read_tokens,
    cache_write_tokens,
    output_tokens,
    reasoning_tokens,
    input_audio_tokens,
    output_audio_tokens,
    estimated_cost_nanos,
    cost_status,
    cost_source,
    pricing_version
) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(call.occurred_at.timestamp_millis())
    .bind(call.thread_id.to_string())
    .bind(call.kind.as_str())
    .bind(call.conversation_id.map(|id| id.to_string()))
    .bind(call.agent.as_deref())
    .bind(call.delegation_id.as_deref())
    .bind(call.schedule_id.as_deref())
    .bind(call.auxiliary_task.as_deref())
    .bind(call.provider.as_str())
    .bind(call.api.as_str())
    .bind(call.model.as_str())
    .bind(call.billing_base_url.as_deref())
    .bind(call.billing_mode.as_deref())
    .bind(call.input_tokens)
    .bind(call.cache_read_tokens)
    .bind(call.cache_write_tokens)
    .bind(call.output_tokens)
    .bind(call.reasoning_tokens)
    .bind(call.input_audio_tokens)
    .bind(call.output_audio_tokens)
    .bind(call.estimated_cost_nanos)
    .bind(call.cost_status.as_str())
    .bind(call.cost_source.as_str())
    .bind(call.pricing_version.as_deref())
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_usage_tool_call(pool: &SqlitePool, call: &UsageToolCall) -> anyhow::Result<()> {
    sqlx::query(
        r#"
INSERT INTO usage_tool_calls (
    occurred_at_ms,
    thread_id,
    kind,
    conversation_id,
    agent,
    schedule_id,
    name
) VALUES (?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(call.occurred_at.timestamp_millis())
    .bind(call.thread_id.to_string())
    .bind(call.kind.as_str())
    .bind(call.conversation_id.map(|id| id.to_string()))
    .bind(call.agent.as_deref())
    .bind(call.schedule_id.as_deref())
    .bind(call.name.as_str())
    .execute(pool)
    .await?;
    Ok(())
}

/// At start-up, deletes usage older than any report can cover, at most once a day. A failure is
/// logged and never stops start-up; the next start-up tries again.
pub(super) async fn prune_expired_usage(pool: &SqlitePool, now: DateTime<Utc>) {
    if let Err(err) = prune_expired_usage_if_due(pool, now).await {
        warn!("failed to prune old usage: {err}");
    }
}

async fn prune_expired_usage_if_due(pool: &SqlitePool, now: DateTime<Utc>) -> anyhow::Result<()> {
    let now_ms = now.timestamp_millis();
    // The immediate transaction keeps two processes from pruning at once.
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let last_prune_ms: Option<i64> =
        sqlx::query_scalar("SELECT value FROM usage_meta WHERE key = ?")
            .bind(LAST_PRUNE_KEY)
            .fetch_optional(&mut *tx)
            .await?;
    if last_prune_ms
        .is_some_and(|last| now_ms.saturating_sub(last) < PRUNE_INTERVAL_HOURS * 60 * 60 * 1000)
    {
        return Ok(());
    }
    let cutoff_ms = now_ms.saturating_sub(USAGE_RETENTION_DAYS * 24 * 60 * 60 * 1000);
    let calls = sqlx::query("DELETE FROM usage_calls WHERE occurred_at_ms < ?")
        .bind(cutoff_ms)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let tool_calls = sqlx::query("DELETE FROM usage_tool_calls WHERE occurred_at_ms < ?")
        .bind(cutoff_ms)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    // Recorded even when nothing was pruned, so the interval holds.
    sqlx::query(
        "INSERT INTO usage_meta (key, value) VALUES (?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(LAST_PRUNE_KEY)
    .bind(now_ms)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if calls > 0 || tool_calls > 0 {
        tracing::info!(
            "pruned {calls} model calls and {tool_calls} tool calls older than {USAGE_RETENTION_DAYS} days from usage"
        );
    }
    Ok(())
}

fn occurred_at_from_millis(millis: i64) -> anyhow::Result<DateTime<Utc>> {
    DateTime::<Utc>::from_timestamp_millis(millis)
        .ok_or_else(|| anyhow!("usage time out of range: {millis}"))
}

fn conversation_id_from_row(row: &sqlx::sqlite::SqliteRow) -> anyhow::Result<Option<ThreadId>> {
    let conversation_id: Option<String> = row.try_get("conversation_id")?;
    Ok(conversation_id
        .as_deref()
        .map(ThreadId::from_string)
        .transpose()?)
}

fn usage_call_from_row(row: &sqlx::sqlite::SqliteRow) -> anyhow::Result<UsageCall> {
    let thread_id: String = row.try_get("thread_id")?;
    let kind: String = row.try_get("kind")?;
    Ok(UsageCall {
        occurred_at: occurred_at_from_millis(row.try_get("occurred_at_ms")?)?,
        thread_id: ThreadId::from_string(&thread_id)?,
        kind: UsageKind::try_from(kind.as_str())?,
        conversation_id: conversation_id_from_row(row)?,
        agent: row.try_get("agent")?,
        delegation_id: row.try_get("delegation_id")?,
        schedule_id: row.try_get("schedule_id")?,
        auxiliary_task: row.try_get("auxiliary_task")?,
        provider: row.try_get("provider")?,
        api: row.try_get("api")?,
        model: row.try_get("model")?,
        billing_base_url: row.try_get("billing_base_url")?,
        billing_mode: row.try_get("billing_mode")?,
        input_tokens: row.try_get("input_tokens")?,
        cache_read_tokens: row.try_get("cache_read_tokens")?,
        cache_write_tokens: row.try_get("cache_write_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        reasoning_tokens: row.try_get("reasoning_tokens")?,
        input_audio_tokens: row.try_get("input_audio_tokens")?,
        output_audio_tokens: row.try_get("output_audio_tokens")?,
        estimated_cost_nanos: row.try_get("estimated_cost_nanos")?,
        cost_status: row.try_get("cost_status")?,
        cost_source: row.try_get("cost_source")?,
        pricing_version: row.try_get("pricing_version")?,
    })
}

fn usage_tool_call_from_row(row: &sqlx::sqlite::SqliteRow) -> anyhow::Result<UsageToolCall> {
    let thread_id: String = row.try_get("thread_id")?;
    let kind: String = row.try_get("kind")?;
    Ok(UsageToolCall {
        occurred_at: occurred_at_from_millis(row.try_get("occurred_at_ms")?)?,
        thread_id: ThreadId::from_string(&thread_id)?,
        kind: UsageKind::try_from(kind.as_str())?,
        conversation_id: conversation_id_from_row(row)?,
        agent: row.try_get("agent")?,
        schedule_id: row.try_get("schedule_id")?,
        name: row.try_get("name")?,
    })
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
