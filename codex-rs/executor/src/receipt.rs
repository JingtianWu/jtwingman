//! The receipt JT's own background agents end their result with, read in one place.

use crate::DelegationRecord;
use crate::registry;

/// What comes before a receipt in a worker's result.
const RECEIPT_MARK: &str = "\n\nReceipt: ";

/// A result of one of JT's own background agents, split at its receipt:
/// "<message>\n\nReceipt: <state>; <steps> of <cap> steps, <time> of work, <tokens> tokens;
/// actions …". Another executor's words never carry one, whatever they look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Receipt<'a> {
    /// What the agent said before the receipt.
    pub message: &'a str,
    /// The receipt itself, from its state on.
    pub text: &'a str,
}

impl<'a> Receipt<'a> {
    /// The receipt `record`'s last message ends with, when JT runs its executor itself.
    pub fn of(record: &'a DelegationRecord) -> Option<Self> {
        if !registry::executor(&record.executor).is_some_and(|definition| definition.in_process) {
            return None;
        }
        let (message, text) = record.last_message.as_deref()?.rsplit_once(RECEIPT_MARK)?;
        Some(Self { message, text })
    }

    /// How the task ended: `completed`, `needs input` or `failed`.
    pub fn state(&self) -> Option<&'a str> {
        self.text.split_once(';').map(|(state, _)| state)
    }

    pub fn failed(&self) -> bool {
        self.state() == Some("failed")
    }

    pub fn needs_input(&self) -> bool {
        self.state() == Some("needs input")
    }

    /// The steps taken and the tokens spent.
    pub fn spent(&self) -> Option<(u64, u64)> {
        let mut parts = self.text.split("; ").nth(1)?.split(", ");
        let steps = parts.next()?.split(' ').next()?.parse::<u64>().ok()?;
        let tokens = parts
            .find_map(|part| part.strip_suffix(" tokens"))?
            .parse::<u64>()
            .ok()?;
        Some((steps, tokens))
    }
}

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod tests;
