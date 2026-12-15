//! One maintenance worker per connection. Audio and tool execution never await it.
use super::context;
use crate::compact::realtime;
use crate::session::session::Session;
use codex_history::entry::ConversationEntry;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::protocol::RealtimeEvent;
use codex_protocol::protocol::RealtimeTranscriptDone;
use codex_protocol::realtime::RealtimeTranscriptRole;
use codex_voice::ContextEdit;
use codex_voice::ContextEditing;
use codex_voice::ItemId;
use codex_voice::VoiceSession;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Compaction {
    /// The voice items of the summary in place, which the next one replaces.
    summaries: Mutex<HashSet<String>>,
    usage: Arc<AtomicU64>,
    /// The transport voice moved to, which the worker edits from its next round.
    replacement: Mutex<Option<Arc<dyn VoiceSession>>>,
    /// Context rotation and expiry share summary attempts and terminal state: one attempt runs
    /// at a time, and a stop either records holds for both.
    summary_attempt: SummaryAttempt,
    summary_failures: Mutex<realtime::SummaryFailures>,
}

/// The turn to run a summary: one at a time, shared by the context and expiry workers.
struct SummaryAttempt(tokio::sync::Semaphore);

impl Default for SummaryAttempt {
    fn default() -> Self {
        Self(tokio::sync::Semaphore::new(1))
    }
}

/// How long before the provider ends a session JT replaces it.
const REPLACEMENT_MARGIN: Duration = Duration::from_secs(5 * 60);

/// Items to remove from the voice model's copy once they can be.
type Deletions = HashSet<String>;

/// A summary sent to the voice model and not yet installed: its creation may still be
/// unanswered, and the same summary is kept until it is.
struct PendingSummary {
    summary: realtime::Summary,
    entry: codex_history::entry::ConversationEntry,
    ids: HashSet<String>,
    covered: HashSet<String>,
    observed_usage: u64,
}

impl Compaction {
    /// Serialize summary requests so the expiry and context workers cannot bypass a stop.
    /// `None` leaves the unsummarized history and current transport intact.
    async fn summarize_for_rotation(
        &self,
        session: &Arc<Session>,
        prefix: Vec<ConversationEntry>,
    ) -> CodexResult<Option<()>> {
        // The attempt's turn is held across the summary; the failure count is only read and
        // written under its lock, before and after.
        let Ok(_attempt) = self.summary_attempt.0.acquire().await else {
            return Ok(None);
        };
        if self.failures().stopped() {
            return Ok(None);
        }
        let result = tokio::time::timeout(Duration::from_secs(45), async {
            let summary =
                realtime::summarize(session, prefix, realtime::SummaryRetry::ProviderRetries)
                    .await?;
            session.install_realtime_summary(&summary).await
        })
        .await
        .unwrap_or_else(|_| Err(CodexErr::RequestTimeout));
        let stopped = {
            let mut failures = self.failures();
            match &result {
                Ok(_) => {
                    failures.succeeded();
                    false
                }
                Err(err) => failures.failed(err),
            }
        };
        if stopped {
            if let Err(err) = &result {
                tracing::warn!(%err, "voice summaries stopped for this connection");
            }
            return Ok(None);
        }
        result.map(|_| Some(()))
    }

    fn failures(&self) -> std::sync::MutexGuard<'_, realtime::SummaryFailures> {
        self.summary_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn observe(&self, event: &RealtimeEvent) {
        if let RealtimeEvent::ResponseDone(done) = event
            && let Some(total) = done.total_tokens
        {
            self.usage.fetch_max(total, Ordering::Relaxed);
        }
    }

    pub(super) async fn startup(session: &Arc<Session>) {
        session.sync_realtime_context().await;
        let view = session.clone_voice_view().await;
        let prefix = realtime::prefix(&view, /*server_tokens*/ 0);
        if prefix.is_empty() {
            return;
        }
        let attempt = async {
            let summary =
                realtime::summarize(session, prefix, realtime::SummaryRetry::SingleAttempt).await?;
            session.install_realtime_summary(&summary).await
        };
        match tokio::time::timeout(Duration::from_secs(2), attempt).await {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                tracing::warn!(%err, "voice startup uses bounded recent context; summary will retry in background")
            }
            Err(_) => tracing::warn!("voice startup summary deferred to background"),
        }
    }

    pub(super) fn start(
        self: &Arc<Self>,
        session: Weak<Session>,
        voice: Arc<dyn VoiceSession>,
        target: context::VoiceTarget,
        events: async_channel::Sender<RealtimeEvent>,
        stop: CancellationToken,
    ) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            // Dropping the worker's future also drops its waits.
            tokio::select! {
                biased;
                _ = stop.cancelled() => {}
                _ = async {
                    tokio::join!(
                        this.run(session.clone(), voice, target.clone(), events),
                        this.replace_before_expiry(session, target),
                    )
                } => {}
            }
        });
    }

    pub(super) fn transport_replaced(&self, voice: Arc<dyn VoiceSession>) {
        *self
            .replacement
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(voice);
    }

    /// Replaces the transport before the provider ends it, at a quiet moment: rotation waits for
    /// one and tries again until it switches.
    async fn replace_before_expiry(&self, session: Weak<Session>, target: context::VoiceTarget) {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let Some(session) = session.upgrade() else {
                return;
            };
            let Some(expires_at) = session.conversation.session_expires_at() else {
                continue;
            };
            if std::time::SystemTime::now() + REPLACEMENT_MARGIN < expires_at {
                continue;
            }
            // The replay leaves out nothing the current session's context would still need: what
            // it would leave out is summarised first, as `rotate_when_full` does. A provider
            // whose usage never falls (Qwen) would otherwise never be replaced.
            let server_tokens = self.usage.load(Ordering::Relaxed);
            session.sync_realtime_context().await;
            let view = session.clone_voice_view().await;
            let prefix = realtime::prefix(&view, server_tokens);
            if !prefix.is_empty() {
                match self.summarize_for_rotation(&session, prefix).await {
                    Ok(Some(())) => {}
                    Ok(None) => return,
                    Err(err) => {
                        tracing::warn!(
                            %err,
                            "voice summary failed; replacement before the session limit deferred"
                        );
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                }
                // A large prefix may need more than one summary; re-read the view.
                continue;
            }
            if let Err(err) = crate::realtime_conversation::rotate(
                &session,
                &target,
                Arc::clone(&self.usage),
                server_tokens,
            )
            .await
            {
                tracing::warn!(%err, "voice replacement before the session limit deferred");
            }
        }
    }

    /// Puts `pending` first in the voice model's copy, then makes it the checkpoint. An
    /// unanswered creation keeps the same summary for the next attempt; a refused one is
    /// dropped, so the next attempt writes a new one.
    async fn install(
        &self,
        session: &Session,
        voice: &dyn VoiceSession,
        pending: PendingSummary,
        installation: &mut Option<PendingSummary>,
        deletes: &mut Deletions,
    ) -> anyhow::Result<()> {
        let outcome = match voice
            .edit_context(ContextEdit {
                prepend: vec![pending.entry.clone()],
                ..ContextEdit::default()
            })
            .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                *installation = Some(pending);
                return Err(err.into());
            }
        };
        if outcome
            .rejected
            .iter()
            .any(|id| pending.ids.contains(&id.0))
        {
            anyhow::bail!("the voice model refused the summary");
        }
        let PendingSummary {
            summary,
            ids,
            covered,
            observed_usage,
            ..
        } = pending;
        // Only an acknowledged summary may become a checkpoint. Revalidate the
        // frozen prefix after the wait, retaining any concurrently recorded suffix.
        match session.install_realtime_summary(&summary).await {
            Ok(true) => {
                deletes.extend(covered);
                if let Ok(mut previous) = self.summaries.lock() {
                    deletes.extend(previous.drain());
                    previous.extend(ids.iter().cloned());
                }
                let _ = self.usage.compare_exchange(
                    observed_usage,
                    0,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
                Ok(())
            }
            Ok(false) => {
                deletes.extend(ids);
                Ok(())
            }
            Err(err) => {
                deletes.extend(ids);
                Err(err.into())
            }
        }
    }

    /// Append-only providers need a new transport once their context approaches its limit.
    /// Never discard an unsummarized prefix to make the bounded replay fit.
    async fn rotate_when_full(
        &self,
        session: Weak<Session>,
        voice: Arc<dyn VoiceSession>,
        target: context::VoiceTarget,
    ) {
        let Some(limit) = voice.input_token_limit() else {
            return;
        };
        drop(voice);
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let observed = self.usage.load(Ordering::Relaxed);
            if observed.saturating_mul(10) < limit.saturating_mul(9) {
                continue;
            }
            let Some(session) = session.upgrade() else {
                return;
            };
            session.sync_realtime_context().await;
            let view = session.clone_voice_view().await;
            let prefix = realtime::prefix(&view, observed);
            if !prefix.is_empty() {
                match self.summarize_for_rotation(&session, prefix).await {
                    Ok(Some(())) => {}
                    Ok(None) => return,
                    Err(err) => {
                        tracing::warn!(%err, "voice summary failed; rotation deferred");
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                }
                // A large prefix may require more than one bounded summary. Re-read the
                // current view, including any turns recorded during the summary request.
                continue;
            }
            if let Err(err) = crate::realtime_conversation::rotate(
                &session,
                &target,
                Arc::clone(&self.usage),
                /*server_tokens*/ 20_000,
            )
            .await
            {
                tracing::warn!(%err, "voice rotation deferred; current transport retained");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
    }

    async fn run(
        &self,
        session: Weak<Session>,
        mut voice: Arc<dyn VoiceSession>,
        target: context::VoiceTarget,
        events: async_channel::Sender<RealtimeEvent>,
    ) {
        // Summaries go in front of what the voice model holds and replace what they cover; a
        // provider that cannot remove items starts over instead.
        if voice.capabilities().context_editing < ContextEditing::Edit {
            return self.rotate_when_full(session, voice, target).await;
        }
        let mut failures = 0u32;
        let mut deletes = Deletions::new();
        let mut installation: Option<PendingSummary> = None;
        let mut retrieved = HashSet::new();
        loop {
            let delay = if failures == 0 {
                2
            } else {
                2u64.saturating_pow(failures.min(4))
            };
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let Some(session) = session.upgrade() else {
                return;
            };
            // A replacement holds only the replay: what was pending for the old transport no
            // longer applies to it.
            if let Some(replacement) = self
                .replacement
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                voice = replacement;
                failures = 0;
                deletes.clear();
                installation = None;
                retrieved.clear();
            }
            let work = async {
                let mut deletion_result = Ok(());
                if !deletes.is_empty() {
                    match voice
                        .edit_context(ContextEdit {
                            remove: deletes.iter().cloned().map(ItemId).collect(),
                            ..ContextEdit::default()
                        })
                        .await
                    {
                        Ok(outcome) => {
                            // A refused removal is tried again.
                            let refused = outcome
                                .rejected
                                .into_iter()
                                .map(|id| id.0)
                                .collect::<HashSet<_>>();
                            deletes.retain(|id| refused.contains(id));
                            if !deletes.is_empty() {
                                deletion_result =
                                    Err(anyhow::anyhow!("voice deletion was refused"));
                            }
                        }
                        Err(err) => deletion_result = Err(anyhow::Error::from(err)),
                    }
                }
                if let Some(pending) = installation.take() {
                    self.install(
                        &session,
                        voice.as_ref(),
                        pending,
                        &mut installation,
                        &mut deletes,
                    )
                    .await?;
                    return deletion_result;
                }
                session.sync_realtime_context().await;
                let view = session.clone_voice_view().await;
                let observed_usage = self.usage.load(Ordering::Relaxed);
                let prefix = realtime::prefix(&view, observed_usage);
                if prefix.is_empty() && self.usage.load(Ordering::Relaxed) < 20_000 {
                    return deletion_result;
                }
                let crate::realtime_history::CompactionItems { completed, pending } =
                    session.realtime_compaction_items().await;
                // Replayed assistant text is already canonical context. Some providers
                // acknowledge its creation without a separate item.done; do not retrieve
                // it as missing speech and append a second transcript of the same text.
                let replayed_assistants = view
                    .iter()
                    .filter(|entry| {
                        matches!(
                            &entry.body,
                            codex_history::entry::EntryBody::Message(message)
                                if message.role == codex_history::entry::MessageRole::Assistant
                        )
                    })
                    .filter_map(|entry| context::voice_entry(entry, &target))
                    .flat_map(|entry| voice.item_ids(&entry))
                    .map(|id| id.0)
                    .collect::<HashSet<_>>();
                let mut settled_replay = false;
                for (id, role) in &pending {
                    if *role == RealtimeTranscriptRole::Assistant
                        && replayed_assistants.contains(id)
                    {
                        events
                            .send(RealtimeEvent::ConversationItemDone {
                                item_id: id.clone(),
                            })
                            .await?;
                        settled_replay = true;
                    }
                }
                if settled_replay {
                    return deletion_result;
                }
                if !pending.is_empty() {
                    // Retrieve only once per successful item; unavailable transcripts retry
                    // after backoff and remain ineligible for compaction.
                    for (id, role) in pending {
                        if retrieved.contains(&id) {
                            continue;
                        }
                        let transcript = voice
                            .item_transcript(ItemId(id.clone()))
                            .await?
                            .ok_or_else(|| {
                                anyhow::anyhow!("voice transcript is not ready for compaction")
                            })?;
                        if role == RealtimeTranscriptRole::Assistant && !transcript.completed {
                            anyhow::bail!("assistant is still speaking");
                        }
                        let done = RealtimeTranscriptDone {
                            item_id: Some(id.clone()),
                            text: transcript.text,
                        };
                        let event = match role {
                            RealtimeTranscriptRole::User => {
                                RealtimeEvent::InputTranscriptDone(done)
                            }
                            RealtimeTranscriptRole::Assistant => {
                                RealtimeEvent::OutputTranscriptDone(done)
                            }
                        };
                        events.send(event).await?;
                        retrieved.insert(id);
                    }
                    return Ok(());
                }
                if prefix.is_empty() {
                    return deletion_result;
                }
                let summary = tokio::time::timeout(
                    Duration::from_secs(45),
                    realtime::summarize(&session, prefix, realtime::SummaryRetry::ProviderRetries),
                )
                .await??;
                let local_ids = summary
                    .prefix
                    .iter()
                    .filter_map(|entry| entry.id.clone())
                    .collect::<HashSet<_>>();
                let mut covered = summary
                    .prefix
                    .iter()
                    .filter_map(|entry| context::voice_entry(entry, &target))
                    .flat_map(|entry| voice.item_ids(&entry))
                    .map(|id| id.0)
                    .collect::<HashSet<_>>();
                covered.extend(local_ids.iter().cloned());
                covered.extend(
                    completed
                        .into_iter()
                        .filter(|(_, segments)| segments.iter().all(|id| local_ids.contains(id)))
                        .map(|(id, _)| id),
                );
                let mut entry = context::voice_entry(&summary.entry, &target)
                    .ok_or_else(|| anyhow::anyhow!("summary has nothing voice can take"))?;
                entry.id = Some(format!(
                    "jtsummary_{}",
                    &uuid::Uuid::now_v7().simple().to_string()[..22]
                ));
                let ids = voice
                    .item_ids(&entry)
                    .into_iter()
                    .map(|id| id.0)
                    .collect::<HashSet<_>>();
                let pending = PendingSummary {
                    summary,
                    entry,
                    ids,
                    covered,
                    observed_usage,
                };
                self.install(
                    &session,
                    voice.as_ref(),
                    pending,
                    &mut installation,
                    &mut deletes,
                )
                .await?;
                deletion_result
            };
            match work.await {
                Ok(()) => failures = 0,
                Err(err) => {
                    failures = failures.saturating_add(1);
                    tracing::warn!(%err, "voice context maintenance deferred; automatic server truncation remains enabled");
                }
            }
        }
    }
}
