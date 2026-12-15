//! The data folder's inbox for clients: listed on request, marked read, dismissed or snoozed, and
//! each change and removal sent as it happens. One per process, open whether or not a conversation is.

use std::collections::HashSet;
use std::sync::Arc;

use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::LocalServerNotification as ServerNotification;
use codex_app_server_protocol::Notice;
use codex_app_server_protocol::NoticeDelivery;
use codex_app_server_protocol::NoticeDismissParams;
use codex_app_server_protocol::NoticeDismissResponse;
use codex_app_server_protocol::NoticeKind;
use codex_app_server_protocol::NoticeListParams;
use codex_app_server_protocol::NoticeListResponse;
use codex_app_server_protocol::NoticeReadParams;
use codex_app_server_protocol::NoticeReadResponse;
use codex_app_server_protocol::NoticeRemovedNotification;
use codex_app_server_protocol::NoticeSnoozeParams;
use codex_app_server_protocol::NoticeSnoozeResponse;
use codex_app_server_protocol::NoticeUpdatedNotification;
use codex_core::config::Config;
use codex_inbox::Delivery;
use codex_inbox::Inbox;
use codex_inbox::InboxEvent;
use codex_inbox::InboxItem;
use codex_inbox::ItemKind;
use codex_inbox::Snooze;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::task::AbortOnDropHandle;

use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::outgoing_message::OutgoingMessageSender;

/// A page when the client names no size.
const DEFAULT_PAGE: usize = 50;

pub(crate) struct Notices {
    inbox: Inbox,
    _forwarder: AbortOnDropHandle<()>,
}

impl Notices {
    /// The data folder's inbox, shared with every other part of JT in the process, whose
    /// changes go to every client. The summaries an earlier JT stored are removed.
    pub(crate) fn new(config: &Config, outgoing: Arc<OutgoingMessageSender>) -> Self {
        let inbox = Inbox::open(config.codex_home.as_path().join("inbox"));
        if let Err(error) = inbox.remove_digests() {
            tracing::warn!("could not remove the inbox's old summaries: {error}");
        }
        let events = inbox.subscribe();
        let forwarder =
            AbortOnDropHandle::new(tokio::spawn(forward(inbox.clone(), events, outgoing)));
        Self {
            inbox,
            _forwarder: forwarder,
        }
    }

    pub(crate) fn inbox(&self) -> &Inbox {
        &self.inbox
    }

    pub(crate) fn list(
        &self,
        params: NoticeListParams,
    ) -> Result<NoticeListResponse, JSONRPCErrorError> {
        list(&self.inbox, params)
    }

    pub(crate) fn read(
        &self,
        params: NoticeReadParams,
    ) -> Result<NoticeReadResponse, JSONRPCErrorError> {
        let item = self
            .inbox
            .mark_read(&params.id)
            .map_err(|error| internal_error(format!("failed to mark the notice read: {error}")))?
            .filter(|item| item.snoozed_until.is_none())
            .ok_or_else(|| invalid_request(format!("no notice {}", params.id)))?;
        Ok(NoticeReadResponse {
            notice: notice(&item),
        })
    }

    pub(crate) fn dismiss(
        &self,
        params: NoticeDismissParams,
    ) -> Result<NoticeDismissResponse, JSONRPCErrorError> {
        dismiss(&self.inbox, params)
    }

    /// Puts a notice the user may dismiss off until a time, when it comes back as a new one
    /// arrives; every client hears it leave as `notice/removed` and return as `notice/updated`.
    pub(crate) fn snooze(
        &self,
        params: NoticeSnoozeParams,
    ) -> Result<NoticeSnoozeResponse, JSONRPCErrorError> {
        let NoticeSnoozeParams { id, until } = params;
        let snoozed = self
            .inbox
            .snooze(&id, until.saturating_mul(1000))
            .map_err(|error| internal_error(format!("failed to snooze the notice: {error}")))?;
        match snoozed {
            Snooze::Snoozed => Ok(NoticeSnoozeResponse { id, until }),
            Snooze::Unknown => Err(invalid_request(format!("no notice {id}"))),
            Snooze::Waits => Err(invalid_request(format!(
                "notice {id} waits for the user's answer and cannot be snoozed"
            ))),
            Snooze::Past => Err(invalid_request(
                "a notice can only be snoozed until a time still to come",
            )),
            Snooze::TooFar => Err(invalid_request(format!(
                "a notice can be snoozed for at most {} days",
                codex_inbox::MAX_SNOOZE_MS / (24 * 60 * 60_000)
            ))),
        }
    }
}

/// Removes the notices the user may dismiss: any but waiting work not yet answered or withdrawn.
/// At most `MAX_ITEMS` distinct ids a call; every client hears of the removal as `notice/removed`.
fn dismiss(
    inbox: &Inbox,
    params: NoticeDismissParams,
) -> Result<NoticeDismissResponse, JSONRPCErrorError> {
    let NoticeDismissParams { ids } = params;
    if ids.len() > codex_inbox::MAX_ITEMS {
        return Err(invalid_request(format!(
            "at most {} notices can be dismissed at once",
            codex_inbox::MAX_ITEMS
        )));
    }
    if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(invalid_request("each notice can be named once"));
    }
    let dismissed = inbox
        .dismiss(&ids)
        .map_err(|error| internal_error(format!("failed to dismiss the notices: {error}")))?;
    Ok(NoticeDismissResponse { dismissed })
}

fn kind(kind: ItemKind) -> NoticeKind {
    match kind {
        ItemKind::Finished => NoticeKind::Finished,
        ItemKind::Failed => NoticeKind::Failed,
        ItemKind::Waiting => NoticeKind::Waiting,
        ItemKind::Reminder => NoticeKind::Reminder,
        ItemKind::Watch => NoticeKind::Watch,
        ItemKind::Attention => NoticeKind::Attention,
        ItemKind::Digest => NoticeKind::Digest,
    }
}

fn delivery(delivery: Delivery) -> NoticeDelivery {
    match delivery {
        Delivery::Pending => NoticeDelivery::Pending,
        Delivery::Speaking => NoticeDelivery::Speaking,
        Delivery::Heard => NoticeDelivery::Heard,
        Delivery::Unheard => NoticeDelivery::Unheard,
        Delivery::Silent => NoticeDelivery::Silent,
    }
}

fn notice(item: &InboxItem) -> Notice {
    Notice {
        id: item.id.clone(),
        kind: kind(item.kind),
        title: item.title.clone(),
        body: item.body.clone(),
        thread_id: item.conversation_id.clone(),
        delegation_id: item.delegation_id.clone(),
        schedule_id: item.schedule_id.clone(),
        request_id: item.request_id.clone(),
        read: item.read,
        delivery: delivery(item.delivery),
        resolved: item.resolved,
        occurrences: item.occurrences,
        created_at: item.created_at / 1000,
        updated_at: item.updated_at / 1000,
    }
}

fn list(inbox: &Inbox, params: NoticeListParams) -> Result<NoticeListResponse, JSONRPCErrorError> {
    let NoticeListParams {
        cursor,
        limit,
        unread,
    } = params;
    let items = inbox
        .list()
        .map_err(|error| internal_error(format!("failed to read the inbox: {error}")))?;
    let anchor = cursor
        .as_deref()
        .map(|cursor| {
            let (updated_at, id) = cursor
                .split_once('|')
                .filter(|(_, id)| !id.is_empty())
                .ok_or_else(|| invalid_request(format!("invalid cursor: {cursor}")))?;
            let updated_at = updated_at
                .parse::<i64>()
                .map_err(|_| invalid_request(format!("invalid cursor: {cursor}")))?;
            Ok((updated_at, id))
        })
        .transpose()?;
    // The inbox lists the most recently changed first, ties by id; a page continues after the
    // last row's values. An item that changes between pages moves ahead of them, and clients
    // hear of it as `notice/updated`.
    let items: Vec<InboxItem> = items
        .into_iter()
        .filter(|item| !(unread && item.read))
        .filter(|item| {
            anchor.is_none_or(|(updated_at, id)| {
                item.updated_at < updated_at
                    || (item.updated_at == updated_at && item.id.as_str() > id)
            })
        })
        .collect();
    let page = limit.map_or(DEFAULT_PAGE, |limit| limit.max(1) as usize);
    let end = page.min(items.len());
    Ok(NoticeListResponse {
        data: items[..end].iter().map(notice).collect(),
        next_cursor: (end < items.len()).then(|| {
            let last = &items[end - 1];
            format!("{}|{}", last.updated_at, last.id)
        }),
    })
}

async fn send(outgoing: &OutgoingMessageSender, item: &InboxItem) {
    outgoing
        .send_server_notification(ServerNotification::NoticeUpdated(
            NoticeUpdatedNotification {
                notice: notice(item),
            },
        ))
        .await;
}

/// Sends each change and removal of the inbox; when changes were missed, the items changed since
/// are sent again.
async fn forward(
    inbox: Inbox,
    mut events: broadcast::Receiver<InboxEvent>,
    outgoing: Arc<OutgoingMessageSender>,
) {
    let mut sent_up_to = codex_inbox::now_millis();
    loop {
        match events.recv().await {
            Ok(InboxEvent::Changed(item)) => {
                sent_up_to = sent_up_to.max(item.updated_at);
                send(&outgoing, &item).await;
            }
            Ok(InboxEvent::Removed(ids)) => {
                outgoing
                    .send_server_notification(ServerNotification::NoticeRemoved(
                        NoticeRemovedNotification { ids },
                    ))
                    .await;
            }
            Err(RecvError::Lagged(_)) => {
                let since = sent_up_to;
                sent_up_to = codex_inbox::now_millis();
                match inbox.list() {
                    Ok(items) => {
                        for item in items.iter().filter(|item| item.updated_at >= since) {
                            send(&outgoing, item).await;
                        }
                    }
                    Err(error) => tracing::warn!("could not read the inbox: {error}"),
                }
            }
            Err(RecvError::Closed) => break,
        }
    }
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;
