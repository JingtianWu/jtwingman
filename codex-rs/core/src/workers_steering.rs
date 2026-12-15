//! Where a background agent's task puts the corrections it is steered with, by what its run is
//! doing: a correction is only ever reported as reaching the task when a turn of its run will
//! read it.

use codex_protocol::user_input::UserInput;

#[derive(Debug, PartialEq)]
pub(crate) enum Steering {
    /// Before a turn of the run, or between two: corrections wait for the next turn.
    Between(Vec<UserInput>),
    /// A turn of the run is under way, with this id: corrections steer it.
    InTurn(String),
    /// The run is ending or over: no turn of it will read a correction.
    Closed,
}

impl Default for Steering {
    fn default() -> Self {
        Self::Between(Vec::new())
    }
}

/// Where a correction goes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Steer {
    /// It waits for the run's next turn.
    Queued,
    /// It is to steer the turn under way, with this id; if that turn has ended, it is queued.
    IntoTurn(String),
    /// No run takes it: the task's run has ended, or is ending.
    NotRunning,
}

impl Steering {
    /// A correction arrives.
    pub(crate) fn steer(&mut self, input: UserInput) -> Steer {
        match self {
            Self::Between(queued) => {
                queued.push(input);
                Steer::Queued
            }
            Self::InTurn(turn) => Steer::IntoTurn(turn.clone()),
            Self::Closed => Steer::NotRunning,
        }
    }

    /// A correction for the run's next turn, such as one whose turn ended before it arrived;
    /// whether a turn will read it.
    pub(crate) fn queue(&mut self, input: UserInput) -> bool {
        match self {
            Self::Between(queued) => queued.push(input),
            Self::InTurn(_) => *self = Self::Between(vec![input]),
            Self::Closed => return false,
        }
        true
    }

    /// The corrections a turn starting now takes.
    pub(crate) fn take_queued(&mut self) -> Vec<UserInput> {
        match self {
            Self::Between(queued) => std::mem::take(queued),
            Self::InTurn(_) | Self::Closed => Vec::new(),
        }
    }

    /// The turn `turn` has started.
    pub(crate) fn in_turn(&mut self, turn: String) {
        *self = Self::InTurn(turn);
    }

    /// The turn under way has ended: corrections wait for the next one, if there is one.
    pub(crate) fn turn_ended(&mut self) {
        if matches!(self, Self::InTurn(_)) {
            *self = Self::Between(Vec::new());
        }
    }

    /// The run means to end: it closes, unless corrections wait, which a further turn reads.
    /// Returns whether it closed.
    pub(crate) fn close(&mut self) -> bool {
        match self {
            Self::Between(queued) if !queued.is_empty() => false,
            Self::Between(_) | Self::InTurn(_) | Self::Closed => {
                *self = Self::Closed;
                true
            }
        }
    }

    /// The run ends now, whatever waits: it was stopped, or its time is up.
    pub(crate) fn close_now(&mut self) {
        *self = Self::Closed;
    }

    /// A new run starts.
    pub(crate) fn reopen(&mut self) {
        if *self == Self::Closed {
            *self = Self::default();
        }
    }

    /// The run was stopped: what waited goes with it.
    pub(crate) fn clear(&mut self) {
        if let Self::Between(queued) = self {
            queued.clear();
        }
    }
}

#[cfg(test)]
#[path = "workers_steering_tests.rs"]
mod tests;
