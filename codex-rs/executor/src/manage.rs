//! Managing delegations already made: steering their work, answering their waits, stopping
//! them, and taking up again one whose executor JT no longer runs.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use serde_json::json;
use tokio::sync::mpsc;

use crate::AcpClient;
use crate::AgentEvent;
use crate::DelegationRecord;
use crate::DelegationStatus;
use crate::ExecutorManager;
use crate::Strategy;
use crate::journal::JournalEntry;
use crate::manager::Answered;
use crate::manager::DelegationError;
use crate::manager::Inner;
use crate::manager::Live;
use crate::manager::Result;
use crate::now_millis;
use crate::protocol::ContentBlock;
use crate::protocol::RequestPermissionResponse;
use crate::protocol::SessionId;
use crate::registry;
use crate::review_expired;
use crate::session_setup::GOAL_CONTROL_METHOD;
use crate::session_setup::planning;
use crate::session_setup::supports_goal;

const STEERING_METHOD: &str = "_session/steering";
/// How long an answered request still tells a repeat of its answer from a conflicting one.
const ANSWER_REPEAT_GRACE: Duration = Duration::from_secs(15);
const STEERING_META: &str = "steering";
/// Why an answer that names another version of a draft is refused.
pub const DRAFT_CHANGED: &str = "This draft changed. Read its latest version before deciding.";
/// Why an approval that names no version of a draft is refused.
const DRAFT_NOT_NAMED: &str = "Approving a draft needs the draft_hash of the version the user \
     approved: read the draft with its hash, then answer with it.";
/// Why an answer after a draft's review expired is refused; the request is withdrawn.
const REVIEW_EXPIRED: &str =
    "This review expired; the agent will ask again with the current draft.";

/// What an answer to a waiting request did.
enum Answer {
    /// It answered the request, and the work goes on.
    Given,
    /// It repeated the answer just given, which changes nothing.
    Repeated,
    /// The draft's review had expired: the request was withdrawn, by this answer (`withdrew`) or
    /// at its expiry, so the agent asks again.
    Expired { withdrew: bool },
}

/// What a steer did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerOutcome {
    /// It joined the turn that was running.
    Injected,
    /// It waits for the running turn to end, then runs.
    Queued,
    /// It started a new turn.
    Started,
    /// The goal was set to it; the executor works toward it on its own.
    GoalSet,
}

/// Marks work JT was doing when it stopped as interrupted; its waits ended with its turn, and
/// with no agent left to hold back, a hold the user had on it ends too. Returns whether the
/// record changed.
pub(crate) fn interrupt(record: &mut DelegationRecord) -> bool {
    if !record.status.is_working() {
        return false;
    }
    mark_interrupted(record);
    true
}

/// The work can go on only as a new run: it reads interrupted, with no wait or hold left.
fn mark_interrupted(record: &mut DelegationRecord) {
    record.status = DelegationStatus::Interrupted;
    record.pending.clear();
    record.holder = crate::Holder::Agent;
    record.resume_observation_required = false;
}

/// How a record JT does not run looks: one left working was interrupted, and so was paused work
/// of an agent that ran inside JT, whose session ended with JT and can never be resumed.
pub(crate) fn settled(mut record: DelegationRecord) -> DelegationRecord {
    if !interrupt(&mut record)
        && record.status == DelegationStatus::Paused
        && registry::executor(&record.executor).is_some_and(|definition| definition.in_process)
    {
        mark_interrupted(&mut record);
    }
    record
}

fn supports_steering(client: &AcpClient) -> bool {
    client
        .initialize_response()
        .meta
        .as_ref()
        .and_then(|meta| meta.get(STEERING_META))
        .and_then(|steering| steering.get("supported"))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
}

/// Withdraws waiting request `interaction_id` of `live`, whose draft's review expired: the
/// agent's request is answered cancelled, so its ask returns and it looks again and asks again.
/// An answer to it later is told it expired.
fn withdraw_expired(live: &mut Live, interaction_id: &str, request: crate::PermissionRequest) {
    request.respond(RequestPermissionResponse::cancelled());
    answered(live, interaction_id);
    live.expired.insert(interaction_id.to_string());
}

/// Whether waiting request `interaction_id` of `live` has a draft whose review has expired.
fn draft_expired(live: &Live, interaction_id: &str) -> bool {
    live.record
        .pending
        .iter()
        .find(|interaction| interaction.id == interaction_id)
        .and_then(|interaction| interaction.draft.as_ref())
        .is_some_and(|draft| review_expired(draft.expires_at, now_millis()))
}

/// For an answer to request `interaction_id` of `live` after its draft's review expired, whether
/// the answer withdrew it (it still waited) or it was withdrawn before; `None` when its review
/// has not expired. Withdrawn, not answered: the agent asks again, so no repeat of an answer
/// holds.
fn answered_after_expiry(live: &mut Live, interaction_id: &str) -> Option<bool> {
    if live.expired.contains(interaction_id) {
        return Some(false);
    }
    if !draft_expired(live, interaction_id) {
        return None;
    }
    let request = live.permissions.remove(interaction_id)?;
    withdraw_expired(live, interaction_id, request);
    Some(true)
}

/// Request `interaction_id` of `live` was answered: it waits no more, and the work goes on.
fn answered(live: &mut Live, interaction_id: &str) {
    live.record
        .pending
        .retain(|interaction| interaction.id != interaction_id);
    if live.record.pending.is_empty() && live.turn_running {
        live.record.status = DelegationStatus::Running;
    }
}

impl Inner {
    /// At its review's expiry, withdraws delegation `id`'s request `interaction_id` if its draft
    /// still waits, as an answer after the expiry would, and announces it.
    pub(crate) fn withdraw_expired_draft(&self, id: &str, interaction_id: &str) {
        let withdrawn = self.with_live(id, |live| {
            let request = draft_expired(live, interaction_id)
                .then(|| live.permissions.remove(interaction_id))
                .flatten();
            request.is_some_and(|request| {
                withdraw_expired(live, interaction_id, request);
                true
            })
        });
        if withdrawn == Some(true) {
            self.changed(id);
        }
    }
}

impl ExecutorManager {
    /// Changes or continues a delegation's work with `instruction`, taking up its session
    /// again in the user's environment `env` when JT no longer runs its executor.
    pub async fn steer(
        &self,
        id: &str,
        instruction: String,
        strategy: Option<Strategy>,
        env: &BTreeMap<String, String>,
    ) -> Result<SteerOutcome> {
        // No turn starts while JT shuts down.
        if self
            .inner
            .shutting_down
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(DelegationError::Refused(
                "JT is shutting down; steer the work once it is back".to_string(),
            ));
        }
        let record = self.get(id)?;
        // While the user holds control the agent acts on nothing, whatever its status.
        if record.holder == crate::Holder::User {
            return Err(DelegationError::Refused(
                crate::control::HELD_BY_USER.to_string(),
            ));
        }
        // A goal JT paused for its judge's failures can be set again; the user's pause holds.
        if record.status == DelegationStatus::Paused && !crate::goal_loop::paused_by_jt(&record) {
            return Err(DelegationError::Refused(
                "the user paused this work; it goes on when they resume it".to_string(),
            ));
        }
        let interrupted = record.status == DelegationStatus::Interrupted;
        // Held until the steer is done, so the executor is not let go as idle meanwhile.
        let _taken_up = self.ensure_live(id, env).await?;
        // A goal set to the steer keeps its words alone: a later interruption looks again afresh.
        let objective = instruction.clone();
        // Work JT stopped hears it was interrupted, and what may or may not have happened, first.
        let instruction = if interrupted {
            format!(
                "{}\n\n{instruction}",
                self.look_again_for(id, /*interrupted*/ true)?
            )
        } else {
            instruction
        };
        let (client, session_id, current, authority) = self
            .inner
            .with_live(id, |live| {
                (
                    Arc::clone(&live.client),
                    live.session_id.clone(),
                    live.record.strategy,
                    live.record.authority,
                )
            })
            .ok_or_else(|| DelegationError::Unknown(id.to_string()))?;
        let strategy = strategy.unwrap_or(current);
        // An executor without goal control has its goal driven by JT.
        let native_goal = supports_goal(&client);
        if current == Strategy::Goal && strategy != current && native_goal {
            client
                .extension(
                    GOAL_CONTROL_METHOD,
                    json!({ "sessionId": session_id.0, "action": "pause" }),
                )
                .await?;
        }
        if (strategy == Strategy::Plan) != (current == Strategy::Plan) {
            let options = self
                .inner
                .with_live(id, |live| live.config_options.clone())
                .unwrap_or_default();
            let (option, value) = planning(&options, strategy == Strategy::Plan, authority)?;
            let response = client
                .set_config_option(session_id.clone(), option.to_string(), value)
                .await?;
            self.inner
                .with_live(id, |live| live.config_options = response.config_options);
        }
        // A correction is not an approval: once its strategy is accepted, dismiss the requests
        // waiting for the user and go on with the correction.
        let dismissed = self
            .inner
            .with_live(id, |live| {
                live.record.pending.clear();
                if live.turn_running && live.record.status == DelegationStatus::Waiting {
                    live.record.status = DelegationStatus::Running;
                }
                live.permissions
                    .drain()
                    .map(|(_, request)| request)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !dismissed.is_empty() {
            for request in dismissed {
                request.respond(RequestPermissionResponse::cancelled());
            }
            self.inner.changed(id);
        }
        if strategy != current {
            self.inner.with_live(id, |live| {
                // Only an accepted strategy change stops the goal JT drives.
                crate::goal_loop::halt(live, crate::GoalStatus::Paused);
                live.record.strategy = if strategy == Strategy::Goal {
                    Strategy::Execute
                } else {
                    strategy
                };
            });
        }
        let driven_goal = strategy == Strategy::Goal && !native_goal;
        if driven_goal {
            // The goal is set to the steer's words and JT's loop starts afresh: its turn is the
            // steer, judged as the goal's.
            self.inner.with_live(id, |live| {
                live.record.strategy = Strategy::Goal;
                live.record.goal_objective = Some(objective.clone());
                crate::goal_loop::set_again(live);
            });
        }
        if strategy == Strategy::Goal && native_goal {
            let previous = self.inner.with_live(id, |live| {
                let previous = live.record.status;
                if live.record.pending.is_empty() {
                    live.record.status = DelegationStatus::Running;
                }
                live.record.last_error = None;
                previous
            });
            if let Err(error) = client
                .extension(
                    GOAL_CONTROL_METHOD,
                    json!({ "sessionId": session_id.0, "action": "set", "objective": instruction }),
                )
                .await
            {
                self.inner.with_live(id, |live| {
                    if live.record.status == DelegationStatus::Running && !live.turn_running {
                        live.record.status = previous.unwrap_or(DelegationStatus::Idle);
                    }
                });
                return Err(error.into());
            }
            self.inner.with_live(id, |live| {
                live.record.strategy = Strategy::Goal;
                live.record.goal_objective = Some(objective);
            });
            self.inner.changed(id);
            return Ok(SteerOutcome::GoalSet);
        }
        let content = vec![ContentBlock::text(instruction)];
        // A goal JT drives was set, whichever way its turn reaches the executor.
        let delivered = |outcome: SteerOutcome| {
            if driven_goal {
                SteerOutcome::GoalSet
            } else {
                outcome
            }
        };
        if self.inner.with_live(id, |live| live.turn_running) == Some(false) {
            self.spawn_turn(id.to_string(), content);
            return Ok(delivered(SteerOutcome::Started));
        }
        if supports_steering(&client) {
            let previous = self.inner.with_live(id, |live| {
                let previous = live.record.status;
                if !previous.is_open() {
                    live.record.status = DelegationStatus::Running;
                }
                previous
            });
            let outcome = client
                .extension(
                    STEERING_METHOD,
                    json!({ "sessionId": session_id.0, "prompt": content }),
                )
                .await
                .map_err(DelegationError::from)
                .and_then(|response| {
                    match response.get("outcome").and_then(serde_json::Value::as_str) {
                        Some("injected") => Ok(SteerOutcome::Injected),
                        Some("startedNewTurn") => Ok(SteerOutcome::Started),
                        _ => Err(DelegationError::Refused(
                            "the executor could not apply the steer".to_string(),
                        )),
                    }
                });
            if outcome.is_err() {
                self.inner.with_live(id, |live| {
                    if let Some(previous) = previous
                        && !previous.is_open()
                        && live.record.status == DelegationStatus::Running
                    {
                        live.record.status = previous;
                    }
                });
            }
            self.inner.changed(id);
            return outcome.map(delivered);
        }
        let mut content = Some(content);
        self.inner.with_live(id, |live| {
            if live.turn_running {
                live.queued.extend(content.take());
            }
        });
        if let Some(content) = content {
            self.spawn_turn(id.to_string(), content);
            Ok(delivered(SteerOutcome::Started))
        } else {
            Ok(delivered(SteerOutcome::Queued))
        }
    }

    /// The handle JT shows and takes for the option at `position` of a waiting request: JT's
    /// own and short, whatever the executor calls the option. [`Self::respond`] maps it back to
    /// the executor's own id.
    pub fn option_handle(position: usize) -> String {
        (position + 1).to_string()
    }

    /// Refuses an answer to request `interaction_id` of delegation `id` when it asked the user to
    /// approve a draft whose review has expired, whether it still waits (it is withdrawn now) or
    /// was withdrawn at its expiry. Any answer to such a request is refused so, before anything
    /// else is asked of it.
    pub fn refuse_expired_answer(&self, id: &str, interaction_id: &str) -> Result<()> {
        match self
            .inner
            .with_live(id, |live| answered_after_expiry(live, interaction_id))
            .flatten()
        {
            Some(withdrew) => Err(self.expiry_refusal(id, withdrew)),
            None => Ok(()),
        }
    }

    /// The refusal of an answer that came after its draft's review expired, announcing the
    /// request's withdrawal when the answer `withdrew` it.
    fn expiry_refusal(&self, id: &str, withdrew: bool) -> DelegationError {
        if withdrew {
            self.inner.changed(id);
        }
        DelegationError::Refused(REVIEW_EXPIRED.to_string())
    }

    /// Answers a delegation's waiting request `interaction_id` with the option whose handle
    /// ([`Self::option_handle`]) is `option_id`. For a short while after a request is answered,
    /// the same answer again is accepted without effect, and a different one is refused. A request
    /// with a draft is approved only with the hash of the draft shown (`draft_hash`), and answered
    /// only before its review expires; an expired one is withdrawn, so the agent asks again, and
    /// any answer to it then is refused with its expiry. A rejection sends nothing, so it needs
    /// no hash.
    pub fn respond(
        &self,
        id: &str,
        interaction_id: &str,
        option_id: &str,
        draft_hash: Option<&str>,
    ) -> Result<DelegationRecord> {
        let outcome = self.inner.with_live(id, |live| {
            live.answered
                .retain(|_, answer| answer.at.elapsed() < ANSWER_REPEAT_GRACE);
            // An answer after a draft's review expired is told so, whether the request was
            // withdrawn at its expiry or waits still.
            if let Some(withdrew) = answered_after_expiry(live, interaction_id) {
                return Ok(Answer::Expired { withdrew });
            }
            let Some(request) = live.permissions.remove(interaction_id) else {
                return match live.answered.get(interaction_id) {
                    Some(answer) if answer.option_id == option_id => Ok(Answer::Repeated),
                    Some(_) => Err(DelegationError::Refused(format!(
                        "request `{interaction_id}` of delegation {id} was already answered \
                         with another choice"
                    ))),
                    None => Err(DelegationError::Refused(format!(
                        "delegation {id} has no waiting request `{interaction_id}`"
                    ))),
                };
            };
            let options = &request.request.options;
            let chosen = (0..options.len())
                .find(|position| Self::option_handle(*position) == option_id)
                .map(|position| &options[position]);
            let Some(chosen) = chosen else {
                let handles = (0..options.len())
                    .map(Self::option_handle)
                    .collect::<Vec<_>>()
                    .join(", ");
                let refused = if options.iter().any(|option| option.option_id == option_id) {
                    format!(
                        "answer with the choice's `option_id` as JT gives it ({handles}), not \
                         the executor's own id"
                    )
                } else {
                    format!("`{option_id}` is not one of this request's choices: {handles}")
                };
                live.permissions.insert(interaction_id.to_string(), request);
                return Err(DelegationError::Refused(refused));
            };
            let draft = live
                .record
                .pending
                .iter()
                .find(|interaction| interaction.id == interaction_id)
                .and_then(|interaction| interaction.draft.as_ref());
            // An approval of another version of the draft is not an approval of this one; a
            // rejection of any version sends nothing.
            let rejects = matches!(chosen.kind.as_str(), "reject_once" | "reject_always");
            if let Some(draft) = draft
                && !rejects
            {
                let refused = match draft_hash {
                    Some(hash) if hash == draft.hash => None,
                    Some(_) => Some(DRAFT_CHANGED),
                    None => Some(DRAFT_NOT_NAMED),
                };
                if let Some(refused) = refused {
                    live.permissions.insert(interaction_id.to_string(), request);
                    return Err(DelegationError::Refused(refused.to_string()));
                }
            }
            let chosen = chosen.option_id.clone();
            request.respond(RequestPermissionResponse::selected(chosen));
            live.answered.insert(
                interaction_id.to_string(),
                Answered {
                    option_id: option_id.to_string(),
                    at: Instant::now(),
                },
            );
            answered(live, interaction_id);
            Ok(Answer::Given)
        });
        match outcome {
            Some(Ok(Answer::Given)) => {
                self.inner.changed(id);
                self.get(id)
            }
            // A repeat of the answer already given changes nothing.
            Some(Ok(Answer::Repeated)) => self.get(id),
            Some(Ok(Answer::Expired { withdrew })) => Err(self.expiry_refusal(id, withdrew)),
            Some(Err(error)) => Err(error),
            None => Err(DelegationError::Refused(format!(
                "delegation {id} is not waiting for anything"
            ))),
        }
    }

    /// Stops a delegation's work: its running turn is cancelled and its goal paused, so it does
    /// not go on by itself. The session stays, so the work can be steered again. The tasks its
    /// coding agent started through JT's own tools that are still running stop with it.
    pub async fn stop(&self, id: &str) -> Result<DelegationRecord> {
        let stopped = self.stop_one(id).await?;
        self.stop_children(id).await;
        Ok(stopped)
    }

    async fn stop_children(&self, id: &str) {
        let children: Vec<_> = self
            .inner
            .live()
            .values()
            .filter(|child| child.record.parent_id.as_deref() == Some(id))
            .map(|child| (child.record.id.clone(), child.record.status))
            .collect();
        for (child, status) in children {
            if (status.is_working() || status == DelegationStatus::Paused)
                && let Err(error) = self.stop_one(&child).await
            {
                tracing::warn!("could not stop delegation {child}, a task of {id}: {error}");
            }
            // An ended task keeps its outcome, but its descendants may still be working.
            Box::pin(self.stop_children(&child)).await;
        }
    }

    async fn stop_one(&self, id: &str) -> Result<DelegationRecord> {
        let live = self.inner.with_live(id, |live| {
            (
                Arc::clone(&live.client),
                live.session_id.clone(),
                live.turn_running,
                live.record.strategy,
            )
        });
        let Some((client, session_id, running, strategy)) = live else {
            let record = settled(self.get(id)?);
            let stopped = DelegationRecord {
                status: if record.status == DelegationStatus::Failed {
                    DelegationStatus::Failed
                } else {
                    DelegationStatus::Stopped
                },
                updated_at: crate::now_millis(),
                holder: crate::Holder::Agent,
                resume_observation_required: false,
                ..record
            };
            self.inner.store.save(&stopped)?;
            // Its row, its chat card and its inbox item follow, as for work JT runs.
            self.inner.announce(&stopped);
            return Ok(stopped);
        };
        if strategy == Strategy::Goal && supports_goal(&client) {
            client
                .extension(
                    GOAL_CONTROL_METHOD,
                    json!({ "sessionId": session_id.0, "action": "pause" }),
                )
                .await?;
        }
        self.inner.with_live(id, |live| {
            // A goal JT drives stops going on, as an executor's own goal is paused.
            if crate::goal_loop::goes_on(&live.record) {
                crate::goal_loop::halt(live, crate::GoalStatus::Paused);
            }
            live.record.status = DelegationStatus::Stopped;
            live.record.holder = crate::Holder::Agent;
            live.record.resume_observation_required = false;
            if let Some(scheduled) = live.scheduled_turn.take() {
                scheduled.cancel();
                live.turn_running = false;
                live.prompt_pending = false;
            }
            live.queued.clear();
            live.permissions.clear();
            live.record.pending.clear();
        });
        // Cooperative workers keep their pause after a prompt ends. Stop must end that pause
        // even without a running turn, before a later prompt or a new pause can reach them.
        if running || crate::control::pauses_itself(&client) {
            client.cancel(session_id)?;
        }
        self.inner.changed(id);
        self.get(id)
    }

    /// Starts the delegation's executor again and loads its session, when JT does not run it.
    pub(crate) async fn ensure_live(
        &self,
        id: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<Arc<AcpClient>> {
        // The executor's client, taken under the same lock as the check: while the caller holds
        // it, the executor is not let go as idle.
        let live_client = || self.inner.with_live(id, |live| Arc::clone(&live.client));
        if let Some(client) = live_client() {
            return Ok(client);
        }
        // One take-up: a second one in the meantime finds the work starting and is refused.
        let _claim = self.claim(id)?;
        // Another take-up may have finished just before the claim.
        if let Some(client) = live_client() {
            return Ok(client);
        }
        let mut record = self
            .inner
            .store
            .load(id)?
            .map(settled)
            .ok_or_else(|| DelegationError::Unknown(id.to_string()))?;
        let Some(session_id) = record.session_id.clone() else {
            return Err(DelegationError::Refused(format!(
                "delegation {id} never started a session"
            )));
        };
        let definition = registry::executor(&record.executor)
            .ok_or_else(|| registry::LaunchError::Unknown(record.executor.clone()))?;
        if definition.in_process {
            return Err(DelegationError::Refused(format!(
                "{} ran inside JT, which has stopped since; start the task again",
                definition.name
            )));
        }
        // A fresh grant for every load: the earlier session's ended with JT or its executor.
        let jt = self.inner.agent_tools(&record);
        let mcp_servers = crate::homes::acp_servers(&record.executor, jt.as_ref());
        let env = self
            .inner
            .executor_env(definition, &record.cwd, env, jt.as_ref())?;
        let launch = registry::resolve_launch(definition, &env, self.inner.carried.as_deref())?;
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let client = AcpClient::start(launch, &self.inner.credentials, events_tx).await?;
        // Resume where the agent offers it, which replays nothing; else load; else the work can
        // only be started again.
        let session_id = SessionId::new(session_id);
        let taken_up = if client.supports_resume_session() {
            client
                .resume_session(session_id.clone(), record.cwd.clone(), mcp_servers)
                .await?
        } else if client.supports_load_session() {
            client
                .load_session(session_id.clone(), record.cwd.clone(), mcp_servers)
                .await?
        } else {
            // Paused work that cannot go on in its session can only be run again.
            if record.status == DelegationStatus::Paused {
                let mut interrupted = DelegationRecord {
                    updated_at: now_millis(),
                    ..record.clone()
                };
                mark_interrupted(&mut interrupted);
                self.inner.save_and_announce(&interrupted);
            }
            return Err(DelegationError::Refused(format!(
                "{} cannot take up an earlier session; retry the work to start it again",
                definition.name
            )));
        };
        // Older records have no saved goal objective. Pause publishes the executor's snapshot
        // before replying, so restoring one preserves any steer and its attachments too.
        if record.strategy == Strategy::Goal
            && record.status == DelegationStatus::Interrupted
            && record.goal_objective.is_none()
            && supports_goal(&client)
        {
            client
                .extension(
                    GOAL_CONTROL_METHOD,
                    json!({ "sessionId": session_id.0, "action": "pause" }),
                )
                .await?;
        }
        let mut config_options = crate::session_setup::apply_authority(
            &client,
            &session_id,
            taken_up.config_options.unwrap_or_default(),
            record.authority,
        )
        .await?;
        // Applying authority can replace planning when both use the same mode option.
        if record.strategy == Strategy::Plan {
            let (option, value) = planning(&config_options, /*on*/ true, record.authority)?;
            config_options = client
                .set_config_option(session_id.clone(), option.to_string(), value)
                .await?
                .config_options;
        }
        // A loaded session's history comes back as updates before the reply; it is the past.
        while let Ok(event) = events_rx.try_recv() {
            if let AgentEvent::Update(notification) = &event
                && record.goal_objective.is_none()
                && let crate::protocol::SessionUpdate::SessionInfo {
                    meta: Some(meta), ..
                } = &notification.update
                && let Some(objective) = meta
                    .get("goal")
                    .and_then(|goal| goal.get("objective"))
                    .and_then(serde_json::Value::as_str)
            {
                record.goal_objective = Some(objective.to_string());
            }
            if !matches!(event, AgentEvent::Update(_)) {
                tracing::warn!("delegation {id} sent {event:?} while its session loaded");
            }
        }
        // Whatever was under way when JT last ran it ended without JT seeing how.
        self.inner
            .journal_append(id, &JournalEntry::TurnEnded { at: now_millis() });
        let record = DelegationRecord {
            status: if matches!(
                record.status,
                DelegationStatus::Stopped | DelegationStatus::Paused
            ) {
                record.status
            } else {
                DelegationStatus::Idle
            },
            ..record
        };
        let client = Arc::new(client);
        self.inner.live().insert(
            id.to_string(),
            Live {
                client: Arc::clone(&client),
                session_id,
                record,
                config_options,
                permissions: HashMap::new(),
                answered: HashMap::new(),
                expired: HashSet::new(),
                turn_running: false,
                prompt_pending: false,
                scheduled_turn: None,
                thread_status_seen: false,
                queued: Vec::new(),
                open_message: None,
                goal_clock: None,
                goal_ticket: 0,
            },
        );
        self.spawn_event_pump(id.to_string(), events_rx);
        Ok(client)
    }
}

#[cfg(test)]
#[path = "manage_tests.rs"]
mod tests;
