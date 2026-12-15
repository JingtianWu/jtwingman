//! A reminder's run: the user's words go to the inbox as they are, with no model call.

use codex_inbox::Inbox;
use codex_inbox::ItemKind;

use crate::job::Job;
use crate::job::Occurrence;
use crate::zone::local_label;
use crate::zone::user_zone;

/// Records a reminder's run on `job`, the job as stored when it ends: raises one item whose
/// title is the user's words, `text`. A late run's item says when it was due, in the user's
/// local time. The run's error, if its item could not be kept.
pub(crate) fn record(
    job: &Job,
    text: &str,
    occurrence: Occurrence,
    inbox: &Inbox,
) -> Option<String> {
    let body = if occurrence.late {
        match local_label(occurrence.due_at_ms, &user_zone()) {
            Some(due) => format!("Late: it was due at {due}."),
            None => "Late.".to_string(),
        }
    } else {
        String::new()
    };
    crate::raise_item(
        inbox,
        job,
        crate::occurrence_key(job, occurrence.due_at_ms),
        ItemKind::Reminder,
        text.to_string(),
        body,
    )
    .err()
    .map(|error| format!("could not keep the reminder: {error}"))
}
