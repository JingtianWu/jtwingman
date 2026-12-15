//! Pausing everything for clients: the switch read and set on request, and each change, however
//! it was made (from a client or by voice), sent to every client as it happens.

use std::path::PathBuf;
use std::sync::Arc;

use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::LocalServerNotification as ServerNotification;
use codex_app_server_protocol::Pause;
use codex_app_server_protocol::PauseChangedNotification;
use codex_app_server_protocol::PauseReadParams;
use codex_app_server_protocol::PauseReadResponse;
use codex_app_server_protocol::PauseSetParams;
use codex_app_server_protocol::PauseSetResponse;
use codex_core::Click;
use codex_core::config::Config;
use codex_scheduler::PauseState;
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;

use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::outgoing_message::OutgoingMessageSender;
use crate::user_authority::Authority;

pub(crate) struct PauseSwitch {
    config: Config,
    _forwarder: AbortOnDropHandle<()>,
}

impl PauseSwitch {
    /// The data folder's switch, whose changes go to every client.
    pub(crate) fn new(config: &Config, outgoing: Arc<OutgoingMessageSender>) -> Self {
        let data_folder = config.codex_home.as_path().to_path_buf();
        let changes = codex_scheduler::pause_changes(&data_folder);
        let forwarder =
            AbortOnDropHandle::new(tokio::spawn(forward(data_folder, changes, outgoing)));
        Self {
            config: config.clone(),
            _forwarder: forwarder,
        }
    }

    pub(crate) fn read(&self, _params: PauseReadParams) -> PauseReadResponse {
        PauseReadResponse {
            pause: codex_scheduler::pause_state(self.config.codex_home.as_path())
                .as_ref()
                .map(pause),
        }
    }

    /// Pauses everything, or resumes what the pause paused: the user's own control.
    pub(crate) async fn set(
        &self,
        params: PauseSetParams,
        authority: Authority,
    ) -> Result<PauseSetResponse, JSONRPCErrorError> {
        let paused = params.paused;
        let data_folder = self.config.codex_home.as_path();
        // Voice stops at the click, and learns of it once it is done. What another client does is
        // no click of the user's.
        let clicked = authority == Authority::User;
        if clicked {
            codex_core::user_clicked(data_folder, /*click*/ None).await;
        }
        let response = self.apply(params).await?;
        if clicked {
            codex_core::user_clicked(data_folder, Some(&Click::everything(paused))).await;
        }
        Ok(response)
    }

    async fn apply(&self, params: PauseSetParams) -> Result<PauseSetResponse, JSONRPCErrorError> {
        let PauseSetParams { paused, reason } = params;
        if paused {
            let (state, not_paused) = codex_core::pause_everything(&self.config, reason.as_deref())
                .await
                .map_err(work_error)?;
            Ok(PauseSetResponse {
                pause: Some(pause(&state)),
                not_paused,
            })
        } else {
            codex_core::resume_everything(&self.config)
                .await
                .map_err(work_error)?;
            Ok(PauseSetResponse {
                pause: None,
                not_paused: Vec::new(),
            })
        }
    }
}

fn work_error(error: codex_core::WorkError) -> JSONRPCErrorError {
    match error {
        codex_core::WorkError::Invalid(message) | codex_core::WorkError::Refused(message) => {
            invalid_request(message)
        }
        codex_core::WorkError::Failed(message) => internal_error(message),
    }
}

fn pause(state: &PauseState) -> Pause {
    Pause {
        reason: state.reason.clone(),
        paused_at: state.paused_at.map(|at| at / 1000),
        paused_work: state.paused_work.clone(),
    }
}

/// Sends the switch as it is after each change; changes that come together are sent once.
async fn forward(
    data_folder: PathBuf,
    mut changes: watch::Receiver<()>,
    outgoing: Arc<OutgoingMessageSender>,
) {
    while changes.changed().await.is_ok() {
        let state = codex_scheduler::pause_state(&data_folder);
        outgoing
            .send_server_notification(ServerNotification::PauseChanged(PauseChangedNotification {
                pause: state.as_ref().map(pause),
            }))
            .await;
    }
}
