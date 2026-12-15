//! Prepare a replacement while the current transport runs; switch only at an unchanged,
//! quiet boundary after the provider has acknowledged the replay.
use super::*;
use crate::realtime_tools::context;
use codex_voice::ContextEdit;
use std::collections::HashSet;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

#[derive(Clone)]
pub(super) struct Reconnect {
    pub(super) adapter: Arc<dyn VoiceAdapter>,
    pub(super) connection: VoiceConnection,
    pub(super) config: VoiceSessionConfig,
}

pub(super) struct Checkpoint {
    pub(super) revision: u64,
    pub(super) input_mode: RealtimeInputMode,
}

pub(super) struct Replacement {
    pub(super) revision: u64,
    pub(super) voice: Arc<dyn VoiceSession>,
    pub(super) replayed: HashSet<String>,
    pub(super) ready: VoiceEvent,
    pub(super) usage: Arc<AtomicU64>,
}

/// Replaces the transport at a quiet boundary, unless the replay would leave out part of the
/// conversation not yet summarized at `server_tokens`.
pub(crate) async fn rotate(
    sess: &Arc<Session>,
    target: &context::VoiceTarget,
    usage: Arc<AtomicU64>,
    server_tokens: u64,
) -> anyhow::Result<()> {
    let (control, reconnect, capabilities) = {
        let state = sess.conversation.state.lock().await;
        let Some(state) = state.as_ref().filter(|state| {
            state.realtime_active.load(Ordering::Relaxed) && !state.stop_token.is_cancelled()
        }) else {
            return Ok(());
        };
        (
            state.control_tx.clone(),
            state.reconnect.clone(),
            state.capabilities.clone(),
        )
    };
    let Some(capabilities) = capabilities else {
        return Ok(());
    };
    let (answer, quiet) = oneshot::channel();
    if control.send(RealtimeControl::Quiet(answer)).await.is_err() {
        return Ok(());
    }
    let Ok(Some(checkpoint)) = quiet.await else {
        return Ok(());
    };
    sess.sync_realtime_context().await;
    let view = sess.clone_voice_view().await;
    if !crate::compact::realtime::prefix(&view, server_tokens).is_empty() {
        tracing::info!("voice replacement skipped: part of the conversation is not summarised yet");
        return Ok(());
    }
    let prepare = async {
        let mut config = reconnect.config;
        let jt_replies = sess.conversation.recovery.lock().steps.is_some();
        config.turn_detection = turn_detection(checkpoint.input_mode, jt_replies);
        config.instructions = capabilities.instructions().await?;
        config.tools = capabilities.definitions().await;
        let history = context::history(sess, &HashSet::new(), target).await;
        let replayed = history
            .iter()
            .filter_map(|entry| entry.id.clone())
            .collect();
        let voice = reconnect
            .adapter
            .connect(reconnect.connection, config, Vec::new())
            .await?;
        let ready = match voice.next_event().await? {
            Some(event @ VoiceEvent::SessionUpdated { .. }) => event,
            _ => anyhow::bail!("replacement voice did not acknowledge its session"),
        };
        let outcome = voice
            .edit_context(ContextEdit {
                prepend: history,
                ..ContextEdit::default()
            })
            .await?;
        if !outcome.rejected.is_empty() {
            anyhow::bail!("replacement voice refused context");
        }
        anyhow::Ok(Replacement {
            revision: checkpoint.revision,
            voice,
            replayed,
            ready,
            usage,
        })
    };
    let replacement = tokio::time::timeout(Duration::from_secs(10), prepare)
        .await
        .context("voice rotation timed out")??;
    let voice = Arc::clone(&replacement.voice);
    let (answer, applied) = oneshot::channel();
    if control
        .send(RealtimeControl::Rotate(replacement, answer))
        .await
        .is_err()
    {
        return Ok(());
    }
    if applied.await.unwrap_or(false) {
        capabilities.transport_replaced(voice);
    }
    Ok(())
}
