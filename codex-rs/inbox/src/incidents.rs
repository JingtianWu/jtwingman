//! Repeated failures of one source: one incident per cause, so the same failure alerts once.
//! A changed cause alerts again unless the last alert was within the cooldown; then its news is
//! kept silent. A success of the source clears the incident.

use serde::Deserialize;
use serde::Serialize;
use sha2::Digest as _;
use sha2::Sha256;

/// How long after an alert a changed cause stays silent.
pub(crate) const FAILURE_COOLDOWN_MS: i64 = 60 * 60_000;

/// The open incident of one source, kept beside the items so a restart does not alert again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Incident {
    pub(crate) source: String,
    /// The cause last alerted, hashed: the text is not kept.
    pub(crate) signature: String,
    /// The item that alerted it.
    pub(crate) alerted_item: String,
    /// Unix milliseconds.
    pub(crate) alerted_at: i64,
    /// A changed cause kept silent within the cooldown, and its item.
    #[serde(default)]
    pub(crate) silent: Option<SilentCause>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SilentCause {
    pub(crate) signature: String,
    pub(crate) item: String,
}

/// What a failure with a cause does to the source's incident.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The same cause again: the item is counted once more.
    Repeat { item: String },
    /// A new incident, or a changed cause after the cooldown: a new item that is delivered.
    Alert,
    /// A changed cause within the cooldown: a new item kept silent.
    Silent,
}

pub(crate) fn incident_id(source: &str) -> String {
    format!("inc_{}", digest(source))
}

pub(crate) fn signature(cause: &str) -> String {
    digest(cause.trim())
}

fn digest(text: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(text.as_bytes()));
    digest[..32].to_string()
}

impl Incident {
    pub(crate) fn decide(&self, signature: &str, now: i64) -> Decision {
        if self.signature == signature {
            return Decision::Repeat {
                item: self.alerted_item.clone(),
            };
        }
        if let Some(silent) = &self.silent
            && silent.signature == signature
            && self.in_cooldown(now)
        {
            return Decision::Repeat {
                item: silent.item.clone(),
            };
        }
        if self.in_cooldown(now) {
            Decision::Silent
        } else {
            Decision::Alert
        }
    }

    /// A time ahead of now cannot prove a recent alert.
    fn in_cooldown(&self, now: i64) -> bool {
        self.alerted_at <= now && now - self.alerted_at < FAILURE_COOLDOWN_MS
    }
}
