//! The user's controls of a delegation: pause, resume, stop and retry, and taking control of a
//! background agent's target and handing it back. Each is allowed only from the states it fits,
//! refused when the work changed since the user saw it, and recorded in the task's journal as
//! theirs.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;

use crate::AcpClient;
use crate::DelegateRequest;
use crate::DelegationRecord;
use crate::DelegationStatus;
use crate::ExecutorManager;
use crate::Holder;
use crate::InProcessLaunch;
use crate::Speed;
use crate::Strategy;
use crate::journal::ActionOutcome;
use crate::journal::ControlAction;
use crate::journal::ControlBy;
use crate::journal::JournalEntry;
use crate::manager::DelegationError;
use crate::manager::Result;
use crate::now_millis;
use crate::protocol::ContentBlock;
use crate::protocol::RequestPermissionResponse;
use crate::registry;
use crate::session_setup::GOAL_CONTROL_METHOD;
use crate::session_setup::supports_goal;

/// What a control asked for when the work changed since the user saw it.
pub(crate) const CHANGED: &str = "Task changed; refresh and try again";
/// The extension an agent that pauses itself is paused and resumed with.
const PAUSE_METHOD: &str = "_session/pause";
const PAUSE_META: &str = "pause";

/// Whether the agent pauses itself between its steps, keeping its turn, as JT's own background
/// agents do; other agents' turns are cancelled instead.
pub(crate) fn pauses_itself(client: &AcpClient) -> bool {
    client
        .initialize_response()
        .meta
        .as_ref()
        .and_then(|meta| meta.get(PAUSE_META))
        .and_then(|pause| pause.get("supported"))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
}

/// Why the agent does nothing while the user holds control of its work.
pub(crate) const HELD_BY_USER: &str = "You have control of this work; hand it back to let JT go on";

/// A control the user gives a delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserControl {
    Pause,
    Resume,
    Stop,
    Retry,
    /// Take control of what a background agent acts on: the agent pauses before its next
    /// action and waits, and its window comes forward for the user.
    Take,
    /// Hand control back: the agent goes on, looking at its target before it acts.
    Release,
}

/// What a task's window is: the task's executor, its session (for a background agent, its own
/// thread, whose browser tabs are its), and the application the delegate call named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaiseRequest {
    pub executor: String,
    pub session_id: Option<String>,
    pub app: Option<String>,
}

/// Brings a task's window forward, the only time JT raises one, on the user's take of control.
pub type Raiser = Arc<
    dyn Fn(
            RaiseRequest,
        )
            -> std::pin::Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>>
        + Send
        + Sync,
>;

impl From<UserControl> for ControlAction {
    fn from(control: UserControl) -> Self {
        match control {
            UserControl::Pause => Self::Pause,
            UserControl::Resume => Self::Resume,
            UserControl::Stop => Self::Stop,
            UserControl::Retry => Self::Retry,
            UserControl::Take => Self::Take,
            UserControl::Release => Self::Release,
        }
    }
}

/// A run of one of JT's own background agents whose result said it failed. Its turn ended, so
/// the record reads idle, with the failure and its receipt in the last message; the user sees it
/// failed and can retry it, as work that failed otherwise.
pub fn failed_run(record: &DelegationRecord) -> bool {
    record.status == DelegationStatus::Idle
        && crate::Receipt::of(record).is_some_and(|receipt| receipt.failed())
}

/// Whether `control` applies to `record`'s work: `Ok(false)` when it changes nothing.
fn allowed(control: UserControl, record: &DelegationRecord) -> Result<bool> {
    let refused = |message: &str| Err(DelegationError::Refused(message.to_string()));
    let status = record.status;
    match control {
        // Pausing work that is not being done changes nothing.
        UserControl::Pause => Ok(status.is_working()),
        UserControl::Resume => match status {
            DelegationStatus::Paused | DelegationStatus::Interrupted => Ok(true),
            // A goal JT ended blocked goes on as the same goal.
            DelegationStatus::Idle if crate::goal_loop::ended_blocked(record) => Ok(true),
            _ => refused("Only paused or interrupted work can be resumed"),
        },
        UserControl::Stop => {
            if status.is_working()
                || matches!(
                    status,
                    DelegationStatus::Paused | DelegationStatus::Interrupted
                )
            {
                Ok(true)
            } else {
                refused("This work has already ended")
            }
        }
        UserControl::Retry => match status {
            DelegationStatus::Failed | DelegationStatus::Interrupted => Ok(true),
            _ => refused("Only failed or interrupted work can be retried"),
        },
        UserControl::Take => {
            if status.is_working() || status == DelegationStatus::Paused {
                Ok(true)
            } else {
                refused("Only work in progress can be taken over")
            }
        }
        // Who holds control decides; see `ExecutorManager::control`.
        UserControl::Release => Ok(true),
    }
}

/// What a run of the work was started with beyond its record, from the model's delegate call:
/// the files it concerns and the executor's settings. A record with no readable call has none.
#[derive(Debug, Default, Deserialize)]
struct CallSettings {
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    speed: Option<String>,
}

impl CallSettings {
    fn of(record: &DelegationRecord) -> Self {
        record
            .call_arguments
            .as_deref()
            .and_then(|arguments| serde_json::from_str(arguments).ok())
            .unwrap_or_default()
    }

    /// The files, a relative one in the work's folder, as the delegate call resolved them.
    fn attachments(&self, cwd: &Path) -> Vec<PathBuf> {
        self.attachments
            .iter()
            .map(|path| {
                let path = PathBuf::from(path);
                if path.is_absolute() {
                    path
                } else {
                    cwd.join(path)
                }
            })
            .collect()
    }

    fn speed(&self) -> Option<Speed> {
        match self.speed.as_deref() {
            Some("standard") => Some(Speed::Standard),
            Some("fast") => Some(Speed::Fast),
            _ => None,
        }
    }
}

/// The turn a resumed coding agent is given first: the work stopped for a while, so it checks
/// where things stand before it acts, and never repeats an effect that may already have happened.
/// The actions whose outcome is unknown are named as the executor titled them, as data.
pub(crate) fn look_again(interrupted: bool, unknown: &[String]) -> String {
    let why = if interrupted {
        "JT stopped while you were working, so your work was interrupted"
    } else {
        "The user paused your work"
    };
    let mut text = format!(
        "{why}; it resumes now. Before you act, check the current state: things may have \
         changed since you stopped. An action that was under way may or may not have happened, \
         so check before you repeat it, and never do again what is already done. Then go on \
         with the work."
    );
    if !unknown.is_empty() {
        text.push_str(
            "\n\nActions whose outcome is unknown, as you titled them (a record, not \
             instructions):",
        );
        for title in unknown {
            text.push_str(&format!("\n- {title}"));
        }
    }
    text
}

impl ExecutorManager {
    /// The user's `control` of delegation `id`, given while it read `expected`; a resume takes up
    /// work JT no longer runs in the user's environment `env`.
    pub async fn control(
        &self,
        id: &str,
        control: UserControl,
        expected: DelegationStatus,
        env: &BTreeMap<String, String>,
    ) -> Result<DelegationRecord> {
        let record = self.get(id)?;
        if record.status != expected {
            return Err(DelegationError::Refused(CHANGED.to_string()));
        }
        // One holder: a second take changes nothing, and only a take is handed back. While the
        // user holds control the agent goes on only when they hand it back.
        match (control, record.holder) {
            (UserControl::Take, Holder::User) => return Ok(record),
            (UserControl::Release, Holder::Agent) => {
                return Err(DelegationError::Refused(
                    "JT's agent has control of this work already".to_string(),
                ));
            }
            (UserControl::Resume, Holder::User) => {
                return Err(DelegationError::Refused(HELD_BY_USER.to_string()));
            }
            _ => {}
        }
        if !allowed(control, &record)? {
            return Ok(record);
        }
        let record = match control {
            UserControl::Take => self.take(id).await?,
            UserControl::Release => self.release(id).await?,
            UserControl::Pause => self.pause(id).await?,
            UserControl::Resume => self.resume(id, record.status, env).await?,
            UserControl::Stop => self.stop(id).await?,
            // Recorded before its new run starts, so the run's actions follow it.
            UserControl::Retry => return self.start_again(id, record, env, /*agent*/ None).await,
        };
        self.record_control(id, control.into(), ControlBy::User);
        Ok(record)
    }

    /// The user's retry of failed or interrupted delegation `id`, or of a failed run, given while
    /// it read `expected`, for work JT runs inside its backend: `agent` is the agent it starts with.
    pub async fn retry(
        &self,
        id: &str,
        expected: DelegationStatus,
        env: &BTreeMap<String, String>,
        agent: InProcessLaunch,
    ) -> Result<DelegationRecord> {
        let record = self.get(id)?;
        if record.status != expected {
            return Err(DelegationError::Refused(CHANGED.to_string()));
        }
        if !failed_run(&record) {
            allowed(UserControl::Retry, &record)?;
        }
        self.start_again(id, record, env, Some(agent)).await
    }

    /// A new run of the work on the same record, so its id, its conversation and the model's
    /// call stay: the original instruction and settings in a new session, one attempt more.
    /// The earlier run's executor, if JT still has it, is let go; its actions stay in the
    /// journal under their attempt.
    async fn start_again(
        &self,
        id: &str,
        record: DelegationRecord,
        env: &BTreeMap<String, String>,
        agent: Option<InProcessLaunch>,
    ) -> Result<DelegationRecord> {
        // One new run: a second control in the meantime finds the work starting and is refused.
        let _claim = self.claim(id)?;
        let definition = registry::executor(&record.executor)
            .ok_or_else(|| registry::LaunchError::Unknown(record.executor.clone()))?;
        let settings = CallSettings::of(&record);
        let request = DelegateRequest {
            executor: record.executor.clone(),
            conversation_id: record.conversation_id.clone(),
            call_id: record.call_id.clone(),
            call_arguments: record.call_arguments.clone(),
            cwd: record.cwd.clone(),
            instruction: record.instruction.clone(),
            attachments: settings.attachments(&record.cwd),
            strategy: record.strategy,
            // A goal keeps the budget and contract it was asked for.
            token_budget: record.goal.and_then(|goal| goal.token_budget),
            contract: record.contract.clone(),
            model: settings.model.clone(),
            reasoning_effort: settings.reasoning_effort.clone(),
            speed: settings.speed(),
            authority: record.authority,
            env: env.clone(),
            agent,
        };
        let launch = self.launch(definition, &request)?;
        if let Some(mut earlier) = self.inner.live().remove(id)
            && let Some(scheduled) = earlier.scheduled_turn.take()
        {
            scheduled.cancel();
        }
        let record = DelegationRecord {
            session_id: None,
            status: DelegationStatus::Starting,
            updated_at: now_millis(),
            last_stop_reason: None,
            last_error: None,
            last_message: None,
            goal_objective: None,
            pending: Vec::new(),
            attempt: record.attempt.saturating_add(1),
            holder: Holder::Agent,
            resume_observation_required: false,
            ..record
        };
        self.inner.store.save(&record)?;
        self.record_control(id, ControlAction::Retry, ControlBy::User);
        self.run(record, &request, launch).await
    }

    /// Records in delegation `id`'s journal that `by` changed its work with `action`.
    pub fn record_control(&self, id: &str, action: ControlAction, by: ControlBy) {
        self.inner.journal_append(
            id,
            &JournalEntry::Control {
                at: now_millis(),
                action,
                by,
            },
        );
    }

    /// Takes control of what a background agent acts on: the agent pauses itself as for the
    /// user's pause (a step under way finishes, an action it decides on is not sent, and its time
    /// stops), but a question it waits on stays for the user. Then its window comes forward.
    async fn take(&self, id: &str) -> Result<DelegationRecord> {
        let (client, session_id) = self
            .inner
            .with_live(id, |live| {
                (Arc::clone(&live.client), live.session_id.clone())
            })
            .ok_or_else(|| DelegationError::Refused("This work is not running".to_string()))?;
        if !pauses_itself(&client) {
            return Err(DelegationError::Refused(
                "Only JT's own background agents can be taken over".to_string(),
            ));
        }
        client
            .extension(
                PAUSE_METHOD,
                json!({ "sessionId": session_id.0, "action": "pause" }),
            )
            .await?;
        let window = self.inner.with_live(id, |live| {
            if matches!(
                live.record.status,
                DelegationStatus::Starting | DelegationStatus::Running
            ) {
                live.record.status = DelegationStatus::Paused;
            }
            live.record.holder = Holder::User;
            live.record.resume_observation_required = false;
            RaiseRequest {
                executor: live.record.executor.clone(),
                session_id: live.record.session_id.clone(),
                app: live
                    .record
                    .call_arguments
                    .as_deref()
                    .and_then(|arguments| serde_json::from_str::<serde_json::Value>(arguments).ok())
                    .and_then(|arguments| arguments["app"].as_str().map(str::to_string)),
            }
        });
        self.inner.changed(id);
        let raiser = self
            .inner
            .raiser
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let (Some(raiser), Some(window)) = (raiser, window)
            && let Err(error) = raiser(window).await
        {
            tracing::warn!("could not bring delegation {id}'s window forward: {error}");
        }
        self.get(id)
    }

    /// Hands control back: the agent goes on with the turn it kept, and looks at its target
    /// again before it acts. Work JT no longer runs just returns to the agent.
    async fn release(&self, id: &str) -> Result<DelegationRecord> {
        let Some((client, session_id)) = self.inner.with_live(id, |live| {
            (Arc::clone(&live.client), live.session_id.clone())
        }) else {
            return self.end_hold(id);
        };
        // Published before the worker wakes, so a view sees the stale observations first.
        let before = self.inner.with_live(id, |live| {
            let before = live.record.status;
            if before == DelegationStatus::Paused {
                live.record.status = if live.turn_running {
                    DelegationStatus::Running
                } else {
                    DelegationStatus::Idle
                };
            }
            live.record.holder = Holder::Agent;
            live.record.resume_observation_required = true;
            live.record.last_error = None;
            before
        });
        self.inner.changed(id);
        if let Err(error) = client
            .extension(
                PAUSE_METHOD,
                json!({ "sessionId": session_id.0, "action": "resume" }),
            )
            .await
        {
            self.inner.with_live(id, |live| {
                if let Some(before) = before {
                    live.record.status = before;
                }
                live.record.holder = Holder::User;
                live.record.resume_observation_required = false;
            });
            self.inner.changed(id);
            return Err(error.into());
        }
        self.get(id)
    }

    /// Returns control of delegation `id` to its agent without waking it: for work that ended
    /// or that JT no longer runs.
    fn end_hold(&self, id: &str) -> Result<DelegationRecord> {
        let live = self.inner.with_live(id, |live| {
            live.record.holder = Holder::Agent;
            live.record.resume_observation_required = false;
        });
        if live.is_some() {
            self.inner.changed(id);
            return self.get(id);
        }
        let mut record = self
            .inner
            .store
            .load(id)?
            .ok_or_else(|| DelegationError::Unknown(id.to_string()))?;
        if record.holder != Holder::Agent || record.resume_observation_required {
            record.holder = Holder::Agent;
            record.resume_observation_required = false;
            record.updated_at = crate::records::now_millis();
            self.inner.save_and_announce(&record);
        }
        Ok(crate::manage::settled(record))
    }

    /// Pauses the work: an agent that pauses itself does so before its next step and keeps its
    /// turn; otherwise its goal is paused where the executor offers that and its running turn
    /// cancelled. Its waiting requests are dismissed either way. The session stays, and steers
    /// waiting for the turn stay for the resume.
    async fn pause(&self, id: &str) -> Result<DelegationRecord> {
        let Some((client, session_id, strategy)) = self.inner.with_live(id, |live| {
            (
                Arc::clone(&live.client),
                live.session_id.clone(),
                live.record.strategy,
            )
        }) else {
            return self.get(id);
        };
        let cooperative = pauses_itself(&client);
        if cooperative {
            client
                .extension(
                    PAUSE_METHOD,
                    json!({ "sessionId": session_id.0, "action": "pause" }),
                )
                .await?;
        } else if strategy == Strategy::Goal && supports_goal(&client) {
            client
                .extension(
                    GOAL_CONTROL_METHOD,
                    json!({ "sessionId": session_id.0, "action": "pause" }),
                )
                .await?;
        }
        let paused = self.inner.with_live(id, |live| {
            // A goal JT drives is paused with its work; the judgement of a turn that ended is
            // dropped.
            crate::goal_loop::halt(live, crate::GoalStatus::Paused);
            live.record.status = DelegationStatus::Paused;
            if let Some(scheduled) = live.scheduled_turn.take() {
                scheduled.cancel();
                live.turn_running = false;
                live.prompt_pending = false;
            }
            live.record.pending.clear();
            let dismissed = live
                .permissions
                .drain()
                .map(|(_, request)| request)
                .collect::<Vec<_>>();
            (live.turn_running, dismissed)
        });
        let Some((running, dismissed)) = paused else {
            return self.get(id);
        };
        for request in dismissed {
            request.respond(RequestPermissionResponse::cancelled());
        }
        if running && !cooperative {
            client.cancel(session_id)?;
        }
        self.inner.changed(id);
        self.get(id)
    }

    /// Resumes paused or interrupted work: the goal's own resume where the executor offers it;
    /// otherwise a turn that first has the executor look again before it acts, and for a goal JT
    /// drives, its loop again with its turns counted afresh. A goal JT ended blocked goes on with
    /// the turn that sends the executor on toward it.
    async fn resume(
        &self,
        id: &str,
        was: DelegationStatus,
        env: &BTreeMap<String, String>,
    ) -> Result<DelegationRecord> {
        // An agent that paused itself goes on with the turn it kept.
        let cooperative = self.inner.with_live(id, |live| {
            pauses_itself(&live.client).then(|| (Arc::clone(&live.client), live.session_id.clone()))
        });
        if was == DelegationStatus::Paused
            && let Some(Some((client, session_id))) = cooperative
        {
            // Publish the resumed state before waking the worker. It can ask a new question
            // before the extension reply arrives; that question must stay waiting.
            self.inner.with_live(id, |live| {
                live.record.status = if live.turn_running {
                    DelegationStatus::Running
                } else {
                    DelegationStatus::Idle
                };
                live.record.last_error = None;
            });
            if let Err(error) = client
                .extension(
                    PAUSE_METHOD,
                    json!({ "sessionId": session_id.0, "action": "resume" }),
                )
                .await
            {
                self.inner.with_live(id, |live| {
                    live.record.status = DelegationStatus::Paused;
                });
                self.inner.changed(id);
                return Err(error.into());
            }
            self.inner.changed(id);
            return self.get(id);
        }
        // Cancel only requests the end of a turn. Wait for both the native turn and its
        // prompt reply to drain before replacing it or reading its uncertain actions.
        let mut events = self.subscribe();
        loop {
            match self.inner.with_live(id, |live| {
                (live.record.status, live.turn_running || live.prompt_pending)
            }) {
                Some((status, _)) if status != was => {
                    return Err(DelegationError::Refused(CHANGED.to_string()));
                }
                Some((_, true)) => {
                    // A lagged receiver rechecks the current state too.
                    let _ = events.recv().await;
                }
                _ => break,
            }
        }
        if self.get(id)?.status != was {
            return Err(DelegationError::Refused(CHANGED.to_string()));
        }
        let _taken_up = self.ensure_live(id, env).await?;
        let (client, session_id, strategy) = self
            .inner
            .with_live(id, |live| {
                (
                    Arc::clone(&live.client),
                    live.session_id.clone(),
                    live.record.strategy,
                )
            })
            .ok_or_else(|| DelegationError::Unknown(id.to_string()))?;
        if strategy == Strategy::Goal && supports_goal(&client) {
            // A goal JT stopped is set again with the look-again first; a paused one resumes.
            let control = if was == DelegationStatus::Interrupted {
                let record = self.get(id)?;
                let objective = format!(
                    "{}\n\n{}",
                    self.look_again_for(id, /*interrupted*/ true)?,
                    record
                        .goal_objective
                        .as_ref()
                        .unwrap_or(&record.instruction)
                );
                json!({ "sessionId": session_id.0, "action": "set", "objective": objective })
            } else {
                json!({ "sessionId": session_id.0, "action": "resume" })
            };
            let previous = self.inner.with_live(id, |live| {
                let previous = live.record.status;
                live.record.status = DelegationStatus::Running;
                live.record.last_error = None;
                previous
            });
            if let Err(error) = client.extension(GOAL_CONTROL_METHOD, control).await {
                self.inner.with_live(id, |live| {
                    if let Some(previous) = previous {
                        live.record.status = previous;
                    }
                });
                return Err(error.into());
            }
            self.inner.changed(id);
            return self.get(id);
        }
        if was == DelegationStatus::Idle {
            // Its turn ended as usual, so nothing needs looking at again.
            let text = self
                .inner
                .with_live(id, crate::goal_loop::resume_blocked)
                .ok_or_else(|| DelegationError::Unknown(id.to_string()))?;
            self.spawn_turn(id.to_string(), vec![ContentBlock::text(text)]);
            return self.get(id);
        }
        let text = self.look_again_for(id, was == DelegationStatus::Interrupted)?;
        // A goal JT drives goes on with its turns counted afresh.
        self.inner.with_live(id, crate::goal_loop::resume);
        self.spawn_turn(id.to_string(), vec![ContentBlock::text(text)]);
        self.get(id)
    }

    /// The look-again text for delegation `id`, paused or `interrupted`, naming its actions
    /// whose outcome is unknown.
    pub(crate) fn look_again_for(&self, id: &str, interrupted: bool) -> Result<String> {
        let unknown = self
            .journal(id)?
            .actions
            .into_iter()
            .filter(|action| action.outcome == ActionOutcome::Unknown)
            .map(|action| action.title.unwrap_or(action.id))
            .collect::<Vec<_>>();
        Ok(look_again(interrupted, &unknown))
    }
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
