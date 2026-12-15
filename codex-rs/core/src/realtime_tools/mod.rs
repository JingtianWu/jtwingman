//! Direct Realtime capability execution using the shared Core execution machinery.
mod compaction;
pub(crate) mod context;
mod image_description;
mod voice_view;
mod wire;

use crate::session::session::Session;
use crate::session::step_context::StepContext;
use crate::session::turn_context::TurnContext;
use crate::state::ActiveTurn;
use crate::state::VoiceTurn;
use crate::tools::parallel::ToolCallRuntime;
use crate::turn_diff_tracker::TurnDiffTracker;
use codex_history::RolloutItem;
use codex_history::entry::ConversationEntry;
use codex_history::entry::EntryBody;
use codex_history::entry::NewEntry;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::items::TurnItem;
use codex_protocol::items::UserMessageItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::HasLegacyEvent;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::RealtimeFunctionCall;
use codex_protocol::protocol::TurnAbortReason;
use codex_protocol::protocol::TurnAbortedEvent;
use codex_protocol::protocol::TurnCompleteEvent;
use codex_protocol::protocol::TurnStartedEvent;
use codex_protocol::user_input::UserInput;
use codex_tools::FunctionTool;
use codex_voice::ToolReply;
use codex_voice::VoiceSession;
use codex_voice::VoiceSessionConfig;
use std::collections::BTreeMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// How long a hand-over waits for the user's words before it to be transcribed.
const USER_SPEECH_TRANSCRIPT_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// What voice's hand-over call returns.
const DELEGATION_ACKNOWLEDGEMENT: &str = "Handed to slow thinking, whose answer will follow and be spoken to the user word for word. No work has started yet: do not say it has, and do not answer the request yourself.";

/// What a hand-over returns when the user has said nothing new since the last one.
const ALREADY_HANDED_OVER: &str = "This request was already handed to slow thinking, so it was not handed over again. Do not answer it yourself.";

/// Marks a voice turn; what it records belongs to the voice session's origin.
pub(crate) struct RealtimeRuntime {
    pub(crate) origin: codex_history::entry::EntryOrigin,
}

#[derive(Clone)]
pub(crate) struct ExecutionOwner {
    pub(crate) turn: Arc<TurnContext>,
    pub(crate) cancellation: CancellationToken,
}

impl ExecutionOwner {
    pub(crate) fn cancel(&self) {
        self.cancellation.cancel();
        self.turn.turn_metadata_state.cancel_git_enrichment_task();
    }
}

struct Execution {
    owner: ExecutionOwner,
    step: Arc<StepContext>,
    runtime: ToolCallRuntime,
    tools: BTreeMap<String, wire::RealtimeTool>,
}

/// The tools a search found, as voice offers them: a search result's tools, or those of a
/// search the provider ran, which keeps its whole record.
fn searched_tools(entry: &codex_history::entry::ConversationEntry) -> Vec<FunctionTool> {
    match &entry.body {
        codex_history::entry::EntryBody::ToolResult(codex_history::entry::ToolResultEntry {
            kind: codex_history::entry::ToolKind::Search,
            output: codex_history::entry::ToolOutput::Text(tools),
            ..
        }) => serde_json::from_str::<Vec<codex_tools::LoadableToolSpec>>(tools)
            .map(|tools| wire::search_tools(&tools))
            .unwrap_or_default(),
        codex_history::entry::EntryBody::HostedTool(hosted)
            if hosted.kind == codex_history::entry::HostedToolKind::ToolSearch =>
        {
            crate::responses_records::searched_tools(&hosted.record)
                .map(|tools| wire::search_tools(&tools))
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

impl Execution {
    async fn prepare(session: &Arc<Session>, target: &context::VoiceTarget) -> CodexResult<Self> {
        let turn = session
            .new_realtime_turn(target, uuid::Uuid::now_v7().to_string())
            .await?;
        session.register_realtime_turn(&turn.sub_id).await;
        let cancellation = CancellationToken::new();
        let step = session
            .capture_step_context(Arc::clone(&turn), &cancellation)
            .await?;
        let tracker = Arc::new(Mutex::new(TurnDiffTracker::new()));
        let runtime =
            ToolCallRuntime::new(Arc::clone(session), Arc::clone(&step), Arc::clone(&tracker));
        let tools = wire::definitions(step.tool_router.realtime_entries());
        Ok(Self {
            owner: ExecutionOwner { turn, cancellation },
            step,
            runtime,
            tools,
        })
    }
}

/// What started a voice tool call's turn, as its turn metadata names it.
const REALTIME_TURN_TRIGGER: &str = "realtime";

/// The turn running now: the task's, else the one voice started.
fn running_turn_id(active_turn: &ActiveTurn) -> Option<String> {
    active_turn
        .task
        .as_ref()
        .map(|task| task.turn_context.sub_id.clone())
        .or_else(|| {
            active_turn
                .voice_turn
                .as_ref()
                .map(|voice| voice.turn.sub_id.clone())
        })
}

/// A voice tool call's place in a proper turn. A call joins the turn running when it starts, or
/// starts one; the voice session's captured settings and tools run it, under a cancellation of its
/// own within the voice session's.
struct CallTurn {
    owner: ExecutionOwner,
    step: Arc<StepContext>,
    runtime: ToolCallRuntime,
    /// This call started its turn, which ends with the turn's last voice call unless a task
    /// took it over.
    starts: bool,
    /// The call runs in the voice session's own turn, which never ends while voice goes on.
    shared: bool,
}

impl CallTurn {
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "the call's owner and the turn's step context must be published atomically"
    )]
    async fn prepare(
        session: &Arc<Session>,
        execution: &Execution,
        target: &context::VoiceTarget,
    ) -> CodexResult<Self> {
        // A task may start while the turn is prepared; then the call joins it instead.
        loop {
            let running = session
                .active_turn
                .lock()
                .await
                .as_ref()
                .and_then(running_turn_id);
            let turn_id = running
                .clone()
                .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
            let turn = session.new_realtime_turn(target, turn_id).await?;
            let step = Arc::new(execution.step.for_turn(Arc::clone(&turn)));
            let tracker = Arc::new(Mutex::new(TurnDiffTracker::new()));
            let runtime = execution.runtime.with_step(Arc::clone(&step), tracker);
            let owner = ExecutionOwner {
                turn,
                cancellation: execution.owner.cancellation.child_token(),
            };
            let mut active = session.active_turn.lock().await;
            let active_turn = active.get_or_insert_with(ActiveTurn::default);
            if running_turn_id(active_turn) != running {
                continue;
            }
            let starts = running.is_none();
            if starts {
                owner
                    .turn
                    .turn_metadata_state
                    .set_turn_trigger(REALTIME_TURN_TRIGGER.to_string());
                active_turn.voice_turn = Some(VoiceTurn {
                    turn: Arc::clone(&owner.turn),
                    adopted: false,
                });
            }
            active_turn.realtime.push(owner.clone());
            if active_turn.task.is_none() {
                active_turn.turn_state.lock().await.last_known_step_context =
                    Some(Arc::clone(&step));
            }
            drop(active);
            if starts {
                session.register_realtime_turn(&owner.turn.sub_id).await;
            }
            return Ok(Self {
                owner,
                step,
                runtime,
                starts,
                shared: false,
            });
        }
    }

    /// The voice session's own turn, for a call that could not join a proper one.
    async fn shared(session: &Session, execution: &Execution) -> Self {
        let owner = execution.owner.clone();
        session
            .active_turn
            .lock()
            .await
            .get_or_insert_with(ActiveTurn::default)
            .realtime
            .push(owner.clone());
        Self {
            owner,
            step: Arc::clone(&execution.step),
            runtime: execution.runtime.clone(),
            starts: false,
            shared: true,
        }
    }

    async fn start(&self, session: &Session) {
        if !self.starts {
            return;
        }
        let turn = self.owner.turn.as_ref();
        let started_at = turn
            .turn_timing_state
            .mark_turn_started(std::time::Instant::now())
            .await;
        turn.turn_metadata_state
            .set_turn_started_at_unix_ms(started_at);
        let event = EventMsg::TurnStarted(TurnStartedEvent {
            turn_id: turn.sub_id.clone(),
            trace_id: turn.trace_id.clone(),
            started_at: turn.turn_timing_state.started_at_unix_secs().await,
            model_context_window: turn.model_context_window(),
            collaboration_mode_kind: turn.mode(),
        });
        session.send_event(turn, event).await;
    }

    /// Leaves the active turn. The turn voice started ends with its last call: aborted when
    /// that call was cancelled, completed otherwise. The voice session's own turn never ends,
    /// so the images its call kept only for its turn end with the call.
    async fn end(self, session: &Session) {
        if self.shared {
            session
                .release_turn_scoped_images(&self.owner.turn.sub_id)
                .await;
        }
        let ended = {
            let mut active = session.active_turn.lock().await;
            let Some(active_turn) = active.as_mut() else {
                return;
            };
            active_turn
                .realtime
                .retain(|owner| !Arc::ptr_eq(&owner.turn, &self.owner.turn));
            let turn_id = &self.owner.turn.sub_id;
            let ends = active_turn
                .voice_turn
                .as_ref()
                .is_some_and(|voice| voice.turn.sub_id == *turn_id && !voice.adopted)
                && !active_turn
                    .realtime
                    .iter()
                    .any(|owner| owner.turn.sub_id == *turn_id);
            let ended = if ends {
                active_turn.voice_turn.take()
            } else {
                None
            };
            if active_turn.task.is_none()
                && active_turn.realtime.is_empty()
                && active_turn.voice_turn.is_none()
            {
                *active = None;
            }
            ended
        };
        if let Some(voice) = ended {
            let reason = self
                .owner
                .cancellation
                .is_cancelled()
                .then_some(TurnAbortReason::Interrupted);
            end_voice_turn(session, &voice.turn, reason).await;
        }
    }
}

impl Session {
    /// Takes over the turn voice started for its tool calls, when one runs and no task does:
    /// a task that starts now runs in it and ends it, so one turn runs at a time. Returns the
    /// turn's id.
    pub(crate) async fn adopt_voice_turn(&self) -> Option<String> {
        let mut active = self.active_turn.lock().await;
        active
            .as_mut()
            .filter(|active_turn| active_turn.task.is_none())
            .and_then(|active_turn| active_turn.voice_turn.as_mut())
            .filter(|voice| !voice.adopted)
            .map(|voice| {
                voice.adopted = true;
                voice.turn.sub_id.clone()
            })
    }

    /// Gives an adopted voice turn back to its calls when its task could not start; with no
    /// call left, it ends.
    pub(crate) async fn release_voice_turn(&self, turn_id: &str) {
        let ended = {
            let mut active = self.active_turn.lock().await;
            let Some(active_turn) = active.as_mut() else {
                return;
            };
            let Some(voice) = active_turn
                .voice_turn
                .as_mut()
                .filter(|voice| voice.adopted && voice.turn.sub_id == turn_id)
            else {
                return;
            };
            voice.adopted = false;
            let calls_left = active_turn
                .realtime
                .iter()
                .any(|owner| owner.turn.sub_id == turn_id);
            let ended = if calls_left {
                None
            } else {
                active_turn.voice_turn.take()
            };
            if active_turn.task.is_none()
                && active_turn.realtime.is_empty()
                && active_turn.voice_turn.is_none()
            {
                *active = None;
            }
            ended
        };
        if let Some(voice) = ended {
            end_voice_turn(self, &voice.turn, Some(TurnAbortReason::Interrupted)).await;
        }
    }
}

/// Ends a turn voice started: aborted for `reason`, or completed.
pub(crate) async fn end_voice_turn(
    session: &Session,
    turn: &TurnContext,
    reason: Option<TurnAbortReason>,
) {
    let started_at = turn.turn_timing_state.started_at_unix_secs().await;
    let (completed_at, duration_ms, _profile) = turn
        .turn_timing_state
        .complete_profile_and_duration_ms()
        .await;
    let event = match reason {
        Some(reason) => EventMsg::TurnAborted(TurnAbortedEvent {
            turn_id: Some(turn.sub_id.clone()),
            reason,
            started_at,
            completed_at,
            duration_ms,
        }),
        None => EventMsg::TurnComplete(TurnCompleteEvent {
            turn_id: turn.sub_id.clone(),
            last_agent_message: None,
            error: None,
            started_at,
            completed_at,
            duration_ms,
            time_to_first_token_ms: None,
        }),
    };
    session.send_event(turn, event).await;
}

pub(crate) struct RealtimeTools {
    session: Weak<Session>,
    base_config: VoiceSessionConfig,
    /// The voice model the session's entries are given to.
    target: context::VoiceTarget,
    extension_context: String,
    compaction: Arc<compaction::Compaction>,
    /// The transport voice speaks on, which describes images where its model takes none.
    voice: std::sync::Mutex<Option<Arc<dyn VoiceSession>>>,
    execution: Mutex<Execution>,
    loaded: Mutex<HashSet<String>>,
    calls: Mutex<HashSet<String>>,
}

impl RealtimeTools {
    pub(crate) async fn prepare(
        session: &Arc<Session>,
        config: &VoiceSessionConfig,
        target: context::VoiceTarget,
    ) -> CodexResult<Arc<Self>> {
        let execution = Execution::prepare(session, &target).await?;
        let history = session.clone_history().await;
        // A search's result holds the tools it found as JSON.
        let loaded = history
            .entries()
            .iter()
            .flat_map(searched_tools)
            .map(|tool| tool.name)
            .collect();
        let mut extension_context = Vec::new();
        for contributor in session.services.extensions.context_contributors() {
            for fragment in contributor
                .contribute_realtime_context(
                    &session.services.session_extension_data,
                    &session.services.thread_extension_data,
                )
                .await
            {
                use crate::context::ContextualUserFragment;
                extension_context
                    .push(crate::context::RealtimeExtensionContext::from(fragment).render());
            }
        }
        Ok(Arc::new(Self {
            session: Arc::downgrade(session),
            base_config: config.clone(),
            target,
            extension_context: extension_context.join("\n\n"),
            compaction: Arc::default(),
            voice: std::sync::Mutex::default(),
            execution: Mutex::new(execution),
            loaded: Mutex::new(loaded),
            calls: Mutex::default(),
        }))
    }

    /// The conversation voice works for.
    pub(crate) fn session(&self) -> Weak<Session> {
        Weak::clone(&self.session)
    }

    pub(crate) fn observe_context_event(&self, event: &codex_protocol::protocol::RealtimeEvent) {
        self.compaction.observe(event);
    }

    /// Voice moved to a replacement transport: compaction edits that one from now on, and
    /// images are described on it.
    pub(crate) fn transport_replaced(&self, voice: Arc<dyn VoiceSession>) {
        self.set_voice(&voice);
        self.compaction.transport_replaced(voice);
    }

    fn set_voice(&self, voice: &Arc<dyn VoiceSession>) {
        *self
            .voice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(voice));
    }

    /// Starts compaction on `voice`, the transport images are described on too.
    pub(crate) fn start_compaction(
        &self,
        voice: Arc<dyn VoiceSession>,
        events: async_channel::Sender<codex_protocol::protocol::RealtimeEvent>,
        stop: CancellationToken,
    ) {
        self.set_voice(&voice);
        self.compaction.start(
            self.session.clone(),
            voice,
            self.target.clone(),
            events,
            stop,
        );
    }

    /// JT's silence and hand-over tools, then the capabilities voice may call now. The tool that
    /// resolves what waits for the user is not among them: only the confirmation step offers it.
    pub(crate) async fn definitions(&self) -> Vec<FunctionTool> {
        let loaded = self.loaded.lock().await.clone();
        let execution = self.execution.lock().await;
        let fast_thinking = self
            .session
            .upgrade()
            .is_some_and(|session| session.conversation.voice_steps_active());
        [
            codex_voice::remain_silent_tool(),
            codex_voice::think_deeper_tool(),
            codex_voice::delegate_tool(),
            codex_voice::explain_with_drawing_tool(),
        ]
        .into_iter()
        .chain(fast_thinking.then(codex_voice::wait_for_user_tool))
        .chain(
            execution
                .tools
                .iter()
                .filter(|(name, tool)| {
                    (tool.exposure.is_direct() || loaded.contains(*name))
                        && name.as_str() != crate::tools::handlers::RESOLVE_REQUEST_TOOL_NAME
                })
                .map(|(name, tool)| {
                    if fast_thinking && codex_voice::hands_over(name) {
                        codex_voice::with_hand_over_form(tool.definition.clone())
                    } else if fast_thinking && codex_voice::acts_at_once(name) {
                        codex_voice::for_whole_request(tool.definition.clone())
                    } else {
                        tool.definition.clone()
                    }
                }),
        )
        .collect()
    }

    pub(crate) async fn instructions(&self) -> CodexResult<String> {
        let Some(session) = self.session.upgrade() else {
            return Ok(String::new());
        };
        let step = Arc::clone(&self.execution.lock().await.step);
        let shared = context::instructions(&session, &step).await?;
        let mut instructions = format!("{}\n\n{shared}", self.base_config.instructions);
        if !self.extension_context.is_empty() {
            instructions.push_str("\n\n");
            instructions.push_str(&self.extension_context);
        }
        Ok(instructions)
    }

    /// The context replayed to a new connection, without the `excluded` lines.
    pub(crate) async fn history(&self, excluded: &HashSet<String>) -> Vec<ConversationEntry> {
        let Some(session) = self.session.upgrade() else {
            return Vec::new();
        };
        compaction::Compaction::startup(&session).await;
        context::history(&session, excluded, &self.target).await
    }

    /// Records typed text and returns the items the live session receives: those a replay
    /// of the recorded item sends.
    pub(crate) async fn record_text(
        &self,
        params: &codex_protocol::protocol::ConversationTextParams,
    ) -> Option<Vec<ConversationEntry>> {
        let session = self.session.upgrade()?;
        let turn = Arc::clone(&self.execution.lock().await.owner.turn);
        let id = if matches!(
            params.role,
            codex_protocol::protocol::ConversationTextRole::User
        ) {
            // Typed input is a user message like any other: the canonical record
            // gives the thread its preview, title, listing and search text. What the
            // user attached follows the text, its text marked as attachment content.
            let input = (!params.text.is_empty() || params.attachments.is_empty())
                .then(|| UserInput::Text {
                    text: params.text.clone(),
                    text_elements: Vec::new(),
                })
                .into_iter()
                .chain(params.attachments.iter().cloned())
                .collect::<Vec<_>>();
            let mut entry = crate::history_entries::user_message_entry(input.clone())?;
            voice_view::mark_attachment_texts(&mut entry, &params.attachments);
            session
                .record_user_item_and_emit_turn_item(
                    &turn,
                    turn.model_info(),
                    entry,
                    &input,
                    params.client_id.clone(),
                    /*acceptance_order*/ None,
                    codex_thread_store::PersistContext::Standard,
                )
                .await
        } else {
            let mut entry = context::text_record(params);
            entry.assign_missing_id();
            let id = entry.id.clone();
            session
                .record_conversation_items(&turn, turn.model_info(), vec![entry])
                .await;
            id
        }?;
        Some(
            context::recorded_entry(&session, &id, &self.target)
                .await
                .into_iter()
                .collect(),
        )
    }

    /// Keeps background news as results of the call that started the work, in canonical
    /// history and its voice view.
    pub(crate) async fn record_work_report(
        &self,
        call: &crate::executor_notices::WorkCall,
        text: String,
    ) -> Option<Vec<ConversationEntry>> {
        let session = self.session.upgrade()?;
        let turn = Arc::clone(&self.execution.lock().await.owner.turn);
        let entries = crate::executor_notices::work_entries(call, text);
        let ids = entries
            .iter()
            .filter_map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        session
            .record_conversation_items(&turn, turn.model_info(), entries)
            .await;
        let mut projected = Vec::new();
        for id in ids {
            projected.extend(context::recorded_entry(&session, &id, &self.target).await);
        }
        Some(projected)
    }

    /// Writes the canonical user-message record for a finished spoken utterance.
    ///
    /// The transcript segment stays the client-visible record. Emitting a user
    /// message item here would make the history reducer treat the utterance as a
    /// typed interruption and split the assistant transcript in progress, so the
    /// record goes straight to the rollout.
    pub(crate) async fn record_voice_input(&self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let Some(session) = self.session.upgrade() else {
            return;
        };
        let turn_id = self.execution.lock().await.owner.turn.sub_id.clone();
        let completed = EventMsg::ItemCompleted(ItemCompletedEvent {
            thread_id: session.thread_id,
            turn_id,
            item: TurnItem::UserMessage(UserMessageItem::new(&[UserInput::Text {
                text: text.to_string(),
                text_elements: Vec::new(),
            }])),
            started_at_ms: None,
            completed_at_ms: crate::turn_timing::now_unix_timestamp_ms(),
        });
        // The store keeps the form that matches the thread's history mode.
        let items = std::iter::once(completed.clone())
            .chain(completed.as_legacy_events(/*show_raw_agent_reasoning*/ false))
            .map(RolloutItem::EventMsg)
            .collect::<Vec<_>>();
        session.persist_rollout_items(&items).await;
    }

    pub(crate) async fn deliver_pending_context(&self, active: &Arc<AtomicBool>) {
        if let Some(session) = self.session.upgrade() {
            let turn = Arc::clone(&self.execution.lock().await.owner.turn);
            let items = context::pending_context(&session, &turn, &self.target).await;
            if !items.is_empty() {
                session.conversation.context_items(items, active).await;
            }
        }
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "capability preparation and execution admission must be serialized; owner and turn state publication must remain atomic"
    )]
    /// Runs a voice call. In fast thinking `admission` says whether its step allows it: a
    /// refused call is recorded with a result saying why and never runs.
    pub(crate) async fn dispatch(
        self: &Arc<Self>,
        item: RealtimeFunctionCall,
        epoch: u64,
        admission: Option<crate::realtime_conversation::voice_steps::Admission>,
    ) {
        let Some(session) = self.session.upgrade() else {
            return;
        };
        let call_id = item.call_id.clone();
        if !self.calls.lock().await.insert(call_id.clone()) {
            return;
        }
        let (call_turn, invocation, preparation_error) = {
            let mut execution = self.execution.lock().await;
            let mut preparation_error = None;
            if execution.owner.cancellation.is_cancelled() {
                match Execution::prepare(&session, &self.target).await {
                    Ok(next) => *execution = next,
                    Err(err) => preparation_error = Some(err),
                }
            }
            let call_turn = match CallTurn::prepare(&session, &execution, &self.target).await {
                Ok(call_turn) => call_turn,
                Err(err) => {
                    preparation_error.get_or_insert(err);
                    CallTurn::shared(&session, &execution).await
                }
            };
            (
                call_turn,
                execution.tools.get(&item.name).cloned(),
                preparation_error,
            )
        };
        call_turn.start(&session).await;
        let CallTurn {
            owner,
            step,
            runtime,
            ..
        } = &call_turn;
        let stepped = admission.is_some();
        // Without steps there is no confirmation step, so nothing offers the resolve tool.
        let admission = admission.or_else(|| {
            (item.name == crate::tools::handlers::RESOLVE_REQUEST_TOOL_NAME).then(|| {
                crate::realtime_conversation::voice_steps::Admission::Refuse(
                    crate::realtime_conversation::voice_steps::RESOLVE_OUTSIDE_CONFIRMATION
                        .to_string(),
                )
            })
        });
        if let Some(crate::realtime_conversation::voice_steps::Admission::Refuse(reason)) =
            admission
        {
            tracing::warn!(
                "refused a voice call its step does not allow: {}",
                item.name
            );
            let record = voice_call_record(&item);
            record.start(&session, &owner.turn).await;
            record.fail(&session, &owner.turn, reason.clone()).await;
            let refusal = NewEntry::new(EntryBody::ToolResult(
                codex_protocol::tool_call::ToolResultEntry {
                    kind: codex_protocol::tool_call::ToolKind::Function,
                    call_id: Some(call_id.clone()),
                    name: None,
                    namespace: None,
                    output: codex_protocol::tool_call::ToolOutput::Text(reason),
                    success: Some(false),
                },
            ));
            session
                .record_conversation_items(
                    &owner.turn,
                    &step.settings.model_info,
                    vec![context::function_call_record(&item), refusal.clone()],
                )
                .await;
            self.deliver_result(&session, owner, &call_id, refusal, epoch, ToolReply::Later)
                .await;
            call_turn.end(&session).await;
            return;
        }
        if item.name == codex_voice::THINK_DEEPER_TOOL_NAME {
            self.delegate(&session, owner, step, &item, epoch, stepped)
                .await;
            call_turn.end(&session).await;
            return;
        }
        // Both silence tools end the turn without a reply, after the same admission checks.
        if stepped
            && matches!(
                item.name.as_str(),
                codex_voice::WAIT_FOR_USER_TOOL_NAME | codex_voice::REMAIN_SILENT_TOOL_NAME
            )
        {
            let record = voice_call_record(&item);
            record.start(&session, &owner.turn).await;
            let output = codex_protocol::tool_call::ToolOutput::Text(
                if item.name == codex_voice::REMAIN_SILENT_TOOL_NAME {
                    ""
                } else {
                    "{}"
                }
                .to_string(),
            );
            record
                .finish(&session, &owner.turn, Some(output.clone()), Some(true))
                .await;
            let result = NewEntry::new(EntryBody::ToolResult(
                codex_protocol::tool_call::ToolResultEntry {
                    kind: codex_protocol::tool_call::ToolKind::Function,
                    call_id: Some(call_id.clone()),
                    name: None,
                    namespace: None,
                    output,
                    success: Some(true),
                },
            ));
            session
                .record_conversation_items(
                    &owner.turn,
                    &step.settings.model_info,
                    vec![context::function_call_record(&item), result.clone()],
                )
                .await;
            session
                .conversation
                .voice_step_finished(&call_id, crate::session::thinking_steps::ToolEnd::Succeeded);
            self.deliver_result(&session, owner, &call_id, result, epoch, ToolReply::None)
                .await;
            call_turn.end(&session).await;
            return;
        }
        let call = invocation
            .as_ref()
            .ok_or_else(|| {
                crate::function_tool::FunctionCallError::RespondToModel(
                    "Unknown Realtime capability".to_string(),
                )
            })
            .and_then(|tool| wire::tool_call(&item, tool));
        let result = if let Some(err) = preparation_error {
            session
                .record_conversation_items(
                    &owner.turn,
                    &step.settings.model_info,
                    vec![context::function_call_record(&item)],
                )
                .await;
            let record = voice_call_record(&item);
            record.start(&session, &owner.turn).await;
            record.fail(&session, &owner.turn, err.to_string()).await;
            Err(err)
        } else {
            match call {
                Ok(call) => {
                    session
                        .record_conversation_items(
                            &owner.turn,
                            &step.settings.model_info,
                            vec![context::call_record(&item, &call)],
                        )
                        .await;
                    runtime
                        .clone()
                        .handle_tool_call(call, owner.cancellation.child_token())
                        .await
                }
                Err(err) => {
                    session
                        .record_conversation_items(
                            &owner.turn,
                            &step.settings.model_info,
                            vec![context::function_call_record(&item)],
                        )
                        .await;
                    let record = voice_call_record(&item);
                    record.start(&session, &owner.turn).await;
                    record.fail(&session, &owner.turn, err.to_string()).await;
                    Err(codex_protocol::error::CodexErr::Fatal(err.to_string()))
                }
            }
        };
        let mut result = result.unwrap_or_else(|err| {
            NewEntry::new(EntryBody::ToolResult(
                codex_protocol::tool_call::ToolResultEntry {
                    kind: codex_protocol::tool_call::ToolKind::Function,
                    call_id: Some(call_id.clone()),
                    name: None,
                    namespace: None,
                    output: codex_protocol::tool_call::ToolOutput::Text(err.to_string()),
                    success: None,
                },
            ))
        });
        // Images voice's model cannot take are described first, so the record holds what
        // voice hears.
        let voice = self
            .voice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        image_description::describe_for_voice(
            &session,
            voice,
            &self.target,
            &item,
            &mut result,
            &owner.cancellation,
        )
        .await;
        session
            .record_conversation_items(&owner.turn, &step.settings.model_info, vec![result.clone()])
            .await;
        if stepped && let EntryBody::ToolResult(entry) = &result.body {
            let end = crate::session::thinking_steps::tool_end(entry);
            // An accepted resolution whose call asks to handle more of the user's words routes
            // the rest of them.
            let end = if item.name == crate::tools::handlers::RESOLVE_REQUEST_TOOL_NAME
                && end == crate::session::thinking_steps::ToolEnd::Succeeded
                && serde_json::from_str::<serde_json::Value>(&item.arguments).is_ok_and(
                    |arguments| arguments["post_confirmation_request"] == serde_json::json!(true),
                ) {
                crate::session::thinking_steps::ToolEnd::SucceededWithFurtherRequest
            } else {
                end
            };
            session.conversation.voice_step_finished(&call_id, end);
        }
        self.deliver_result(&session, owner, &call_id, result, epoch, ToolReply::Later)
            .await;
        call_turn.end(&session).await;
    }

    /// Voice hands the user's request to reasoning. The call and its acknowledgement are
    /// recorded once the user's words before the call are in the conversation, then reasoning
    /// starts or takes the request too.
    async fn delegate(
        &self,
        session: &Arc<Session>,
        owner: &ExecutionOwner,
        step: &StepContext,
        item: &RealtimeFunctionCall,
        epoch: u64,
        stepped: bool,
    ) {
        let record = voice_call_record(item);
        record.start(session, &owner.turn).await;
        let ready = session
            .wait_for_user_speech_transcripts(USER_SPEECH_TRANSCRIPT_WAIT)
            .await;
        let mut repeated = None;
        if ready {
            let history = session.clone_history().await;
            let message = history
                .entries()
                .iter()
                .rev()
                .find_map(|entry| match &entry.body {
                    EntryBody::Message(message)
                        if message.role == codex_history::entry::MessageRole::User
                            // Context JT gives slow thinking as user messages is not the
                            // user's words.
                            && !message
                                .content
                                .iter()
                                .all(crate::context::is_contextual_user_block) =>
                    {
                        Some((entry, message))
                    }
                    _ => None,
                });
            let text = message
                .into_iter()
                .flat_map(|(_, message)| &message.content)
                .filter_map(|part| match part {
                    codex_history::entry::EntryContent::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            repeated = message
                .and_then(|(entry, _)| entry.id.as_deref())
                .and_then(|id| session.reasoning_delegation.claim(id, &item.call_id));
            if repeated.is_none() {
                session
                    .record_reasoning_request_event(
                        codex_history::RetainedContextEvent::ReasoningRequest(
                            codex_history::PendingReasoningRequest {
                                call_id: item.call_id.clone(),
                                turn_id: owner.turn.sub_id.clone(),
                                message_id: message.and_then(|(entry, _)| entry.id.clone()),
                                text,
                            },
                        ),
                    )
                    .await;
            }
        }
        let message = if repeated.is_some() {
            ALREADY_HANDED_OVER
        } else if ready {
            DELEGATION_ACKNOWLEDGEMENT
        } else {
            "The user's speech is still being transcribed. Retry think_deeper once the transcript is ready; do not hand over an older request."
        };
        let output = codex_protocol::tool_call::ToolOutput::Text(message.to_string());
        let acknowledgement = NewEntry::new(EntryBody::ToolResult(
            codex_protocol::tool_call::ToolResultEntry {
                kind: codex_protocol::tool_call::ToolKind::Function,
                call_id: Some(item.call_id.clone()),
                name: None,
                namespace: None,
                output: output.clone(),
                success: Some(ready),
            },
        ));
        session
            .record_conversation_items(
                &owner.turn,
                &step.settings.model_info,
                vec![context::function_call_record(item), acknowledgement.clone()],
            )
            .await;
        // A request joining reasoning already at work gets a short reply. A first hand-over needs
        // none. Step by step, an accepted hand-over ends fast thinking's turn silently either way.
        let reply = if ready {
            if stepped {
                // Publish the input's hand-over before reasoning can finish its first step.
                session.conversation.voice_step_finished(
                    &item.call_id,
                    crate::session::thinking_steps::ToolEnd::Succeeded,
                );
            }
            let handover = match repeated {
                Some(handover) => {
                    if handover == crate::reasoning_delegation::Handover::Answered {
                        session
                            .conversation
                            .thinking_ended_quietly(std::slice::from_ref(&item.call_id));
                    }
                    handover
                }
                None => {
                    session
                        .reasoning_delegation
                        .delegate(session, item.call_id.clone())
                        .await
                }
            };
            if stepped {
                ToolReply::None
            } else {
                match handover {
                    crate::reasoning_delegation::Handover::Started
                    | crate::reasoning_delegation::Handover::Answered => ToolReply::None,
                    crate::reasoning_delegation::Handover::Joined => ToolReply::Later,
                }
            }
        } else {
            if stepped {
                // Not handed over: the one correction step retries it.
                session.conversation.voice_step_finished(
                    &item.call_id,
                    crate::session::thinking_steps::ToolEnd::InvalidArguments,
                );
            }
            ToolReply::Later
        };
        record
            .finish(session, &owner.turn, Some(output), Some(ready))
            .await;
        self.deliver_result(session, owner, &item.call_id, acknowledgement, epoch, reply)
            .await;
    }

    /// Sends a call's recorded result to voice, with what changed since the call, and whether
    /// the voice model replies to it.
    async fn deliver_result(
        &self,
        session: &Arc<Session>,
        owner: &ExecutionOwner,
        call_id: &str,
        result: NewEntry,
        epoch: u64,
        reply: ToolReply,
    ) {
        // Send the same prepared and bounded output that the shared context retains; when it is
        // gone (a compaction replaced it), the tool's own output.
        let history = session.clone_history().await;
        let result = history
            .entries()
            .iter()
            .rev()
            .find(|entry| {
                matches!(
                    &entry.body,
                    codex_history::entry::EntryBody::ToolResult(
                        codex_history::entry::ToolResultEntry {
                            call_id: Some(id),
                            ..
                        }
                    ) if id == call_id
                )
            })
            .cloned()
            .or_else(|| Some(result.recorded(self.target.origin.clone())));
        let mut items = Vec::new();
        let tool = history
            .entries()
            .iter()
            .rev()
            .find_map(|entry| match &entry.body {
                codex_history::entry::EntryBody::ToolCall(call)
                    if call.call_id.as_deref() == Some(call_id) =>
                {
                    Some(call.name.clone())
                }
                _ => None,
            })
            .unwrap_or_default();
        let notes = result
            .as_ref()
            .and_then(|result| context::outcome_note(result, &tool, &self.target))
            .into_iter()
            .collect::<Vec<_>>();
        if let Some(result) = &result {
            self.loaded
                .lock()
                .await
                .extend(searched_tools(result).into_iter().map(|tool| tool.name));
            items.extend(context::voice_entry(result, &self.target));
        }
        items.extend(context::pending_context(session, &owner.turn, &self.target).await);
        // Re-capture dynamic discovery and environment readiness for the next
        // continuation. Calls already admitted retain their advertised step.
        if !owner.cancellation.is_cancelled() {
            match session
                .capture_step_context(Arc::clone(&owner.turn), &owner.cancellation)
                .await
            {
                Ok(step) => {
                    let mut execution = self.execution.lock().await;
                    // Each call has its own turn context. Its cancellation is a child of
                    // this execution's; replacing the execution cancels every old call.
                    if !owner.cancellation.is_cancelled() {
                        execution.tools = wire::definitions(step.tool_router.realtime_entries());
                        execution.step = step;
                    }
                }
                Err(err) => tracing::warn!(%err, "failed to refresh Realtime capabilities"),
            }
        }
        if let Err(err) = session.flush_rollout().await {
            tracing::warn!(%err, "failed to flush Realtime result");
        }
        let tools = self.definitions().await;
        let instructions = match self.instructions().await {
            Ok(instructions) => instructions,
            Err(err) => {
                tracing::warn!(%err, "failed to refresh Realtime instructions");
                self.base_config.instructions.clone()
            }
        };
        session
            .conversation
            .capability_output(items, notes, tools, instructions, epoch, reply)
            .await;
    }

    /// Release completed conversation work without recovering execution on restart.
    pub(crate) async fn finish(self: Arc<Self>) {
        let Some(session) = self.session.upgrade() else {
            return;
        };
        // Nothing to release when voice called no tool. Each call has left the active turn.
        if self.calls.lock().await.is_empty() {
            return;
        }
        let owner = self.execution.lock().await.owner.clone();
        context::pending_context(&session, &owner.turn, &self.target).await;
        if let Err(err) = session.flush_rollout().await {
            tracing::warn!(%err, "failed to flush completed Realtime work");
        }
        owner.cancel();
    }
}

/// The chat's item for a call voice handles itself, never reaching the tool registry.
fn voice_call_record(item: &RealtimeFunctionCall) -> crate::tools::call_items::ToolCallRecord {
    crate::tools::call_items::ToolCallRecord::new(
        &item.call_id,
        &codex_tools::ToolName::plain(&item.name),
        &codex_tools::ToolPayload::Function {
            arguments: item.arguments.clone(),
        },
        std::time::Instant::now(),
    )
}

#[cfg(test)]
#[path = "call_turn_tests.rs"]
mod call_turn_tests;
