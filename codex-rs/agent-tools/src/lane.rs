//! The desktop lane: one gatekeeper per process in front of the user's apps, so two tasks
//! never drive them at once, whoever started them. Tasks queue first come, first served; a
//! waiter is told its position and who holds the desktop; a waiter that gives up leaves the
//! queue; a hold is released when it is dropped, so a holder that dies frees the desktop. A
//! task that waits for the user releases the desktop and rejoins at the back afterwards.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;

use tokio::sync::watch;

use crate::calls::TaskId;

/// A task that holds or waits for the desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneTask {
    pub task: TaskId,
    /// Who started it, as the user knows them: slow thinking or a coding agent.
    pub caller: String,
    pub objective: String,
}

impl fmt::Display for LaneTask {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "computer_use task {} for {} (\"{}\")",
            self.task, self.caller, self.objective
        )
    }
}

/// Where a waiting task stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaneStatus {
    /// `position` 1 is next; `holder` has the desktop now, if anyone does.
    Queued {
        position: usize,
        holder: Option<LaneTask>,
    },
    /// The task has the desktop.
    Holding,
}

struct Waiter {
    id: u64,
    task: LaneTask,
    status: watch::Sender<LaneStatus>,
}

#[derive(Default)]
struct State {
    holder: Option<(u64, LaneTask)>,
    queue: VecDeque<Waiter>,
    next_id: u64,
}

impl State {
    /// Gives a free desktop to the first waiter and tells every waiter where it stands.
    fn advance(&mut self) {
        if self.holder.is_none()
            && let Some(next) = self.queue.pop_front()
        {
            next.status.send_replace(LaneStatus::Holding);
            self.holder = Some((next.id, next.task));
        }
        let holder = self.holder.as_ref().map(|(_, task)| task.clone());
        for (index, waiter) in self.queue.iter().enumerate() {
            let status = LaneStatus::Queued {
                position: index + 1,
                holder: holder.clone(),
            };
            waiter.status.send_if_modified(|current| {
                let changed = *current != status;
                *current = status.clone();
                changed
            });
        }
    }

    fn leave(&mut self, id: u64) {
        if self
            .holder
            .as_ref()
            .is_some_and(|(holder, _)| *holder == id)
        {
            self.holder = None;
        }
        self.queue.retain(|waiter| waiter.id != id);
        self.advance();
    }
}

static PROCESS_LANE: LazyLock<DesktopLane> = LazyLock::new(DesktopLane::default);

/// A desktop lane. Clones share it; [`DesktopLane::process`] is the one every task uses.
#[derive(Clone, Default)]
pub struct DesktopLane {
    state: Arc<Mutex<State>>,
}

impl DesktopLane {
    /// The process's lane, in front of the one desktop.
    pub fn process() -> Self {
        PROCESS_LANE.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Joins the back of the queue.
    pub fn join(&self, task: LaneTask) -> LaneTicket {
        let mut state = self.lock();
        state.next_id += 1;
        let id = state.next_id;
        let (status, receiver) = watch::channel(LaneStatus::Queued {
            position: state.queue.len() + 1,
            holder: state.holder.as_ref().map(|(_, task)| task.clone()),
        });
        state.queue.push_back(Waiter {
            id,
            task: task.clone(),
            status,
        });
        state.advance();
        LaneTicket {
            lane: self.clone(),
            id,
            task,
            status: receiver,
            claimed: false,
        }
    }

    fn held_by(&self, id: u64) -> bool {
        self.lock()
            .holder
            .as_ref()
            .is_some_and(|(holder, _)| *holder == id)
    }

    /// The task that has the desktop now, if any.
    pub fn holder(&self) -> Option<LaneTask> {
        self.lock().holder.as_ref().map(|(_, task)| task.clone())
    }

    /// Where `task` waits for the desktop, if it does: its position (1 is next) and the task that
    /// has the desktop now.
    pub fn queued(&self, task: &TaskId) -> Option<(usize, Option<LaneTask>)> {
        let state = self.lock();
        let index = state
            .queue
            .iter()
            .position(|waiter| waiter.task.task == *task)?;
        Some((
            index + 1,
            state.holder.as_ref().map(|(_, task)| task.clone()),
        ))
    }
}

/// A place in the queue. Dropping it before the desktop is claimed leaves the queue, or gives
/// the desktop on if it had just been granted.
pub struct LaneTicket {
    lane: DesktopLane,
    id: u64,
    task: LaneTask,
    status: watch::Receiver<LaneStatus>,
    claimed: bool,
}

impl LaneTicket {
    pub fn status(&self) -> LaneStatus {
        self.status.borrow().clone()
    }

    /// Waits until the ticket's status changes while it is queued, and returns it. Once the
    /// status is [`LaneStatus::Holding`] it answers at once: claim the desktop with
    /// [`LaneTicket::acquire`].
    pub async fn changed(&mut self) -> LaneStatus {
        // The lane drops the sender when it grants the desktop, after sending `Holding`.
        let _ = self.status.changed().await;
        self.status.borrow_and_update().clone()
    }

    /// Waits for the desktop. Cancelling the wait leaves the queue.
    pub async fn acquire(mut self) -> LaneHold {
        while !self.lane.held_by(self.id) {
            // Only this ticket removes its waiter, so the lane keeps the sender until the
            // desktop is granted.
            if self.status.changed().await.is_err() && !self.lane.held_by(self.id) {
                std::future::pending::<()>().await;
            }
        }
        self.claimed = true;
        LaneHold {
            lane: self.lane.clone(),
            id: self.id,
            task: self.task.clone(),
        }
    }
}

impl Drop for LaneTicket {
    fn drop(&mut self) {
        if !self.claimed {
            self.lane.lock().leave(self.id);
        }
    }
}

/// The desktop, held. Dropping the hold releases it, however the holder ends.
pub struct LaneHold {
    lane: DesktopLane,
    id: u64,
    task: LaneTask,
}

impl LaneHold {
    /// Releases the desktop while the task waits for the user; [`Released::rejoin`] queues it
    /// again at the back.
    pub fn release(self) -> Released {
        let released = Released {
            lane: self.lane.clone(),
            task: self.task.clone(),
        };
        drop(self);
        released
    }
}

impl Drop for LaneHold {
    fn drop(&mut self) {
        self.lane.lock().leave(self.id);
    }
}

/// A task that gave the desktop up for a while.
pub struct Released {
    lane: DesktopLane,
    task: LaneTask,
}

impl Released {
    /// Joins the back of the queue again.
    pub fn rejoin(self) -> LaneTicket {
        self.lane.join(self.task)
    }
}

#[cfg(test)]
#[path = "lane_tests.rs"]
mod tests;
