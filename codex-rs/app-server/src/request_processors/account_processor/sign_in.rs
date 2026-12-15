//! Account sign-ins over `account/login/start` (`signIn`, `deviceCode`) and `account/login/cancel`:
//! one sign-in at a time, a new one replacing the last, its end reported by
//! `account/login/completed` and `account/updated`.

use std::sync::Arc;
use std::time::Duration;

use codex_app_server_protocol::CancelLoginAccountParams;
use codex_app_server_protocol::CancelLoginAccountResponse;
use codex_app_server_protocol::CancelLoginAccountStatus;
use codex_login::accounts;
use tokio::sync::Notify;

use super::*;

/// How long a browser sign-in waits for its callback.
const BROWSER_SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Replaces the providers' sign-in service, for stand-ins (`CODEX_APP_SERVER_LOGIN_ISSUER`).
const LOGIN_ISSUER_OVERRIDE_ENV_VAR: &str = "CODEX_APP_SERVER_LOGIN_ISSUER";

/// The sign-in in progress; dropping it stops it.
pub(super) struct ActiveSignIn {
    login_id: Uuid,
    credential_provider: String,
    cancel: Arc<Notify>,
}

impl Drop for ActiveSignIn {
    fn drop(&mut self) {
        self.cancel.notify_one();
    }
}

pub(super) fn issuer_override() -> Option<String> {
    std::env::var(LOGIN_ISSUER_OVERRIDE_ENV_VAR)
        .ok()
        .filter(|issuer| !issuer.trim().is_empty())
}

impl AccountRequestProcessor {
    /// Makes `cancel`'s sign-in the one in progress, stopping any other.
    pub(super) async fn begin_sign_in(
        &self,
        credential_provider: &str,
        cancel: Arc<Notify>,
    ) -> Uuid {
        let login_id = Uuid::new_v4();
        let mut active = self.active_sign_in.lock().await;
        *active = Some(ActiveSignIn {
            login_id,
            credential_provider: credential_provider.to_string(),
            cancel,
        });
        login_id
    }

    /// Stops a pending sign-in before replacing or removing that provider's credentials.
    pub(super) async fn cancel_sign_in_for(&self, credential_provider: &str) {
        let mut active = self.active_sign_in.lock().await;
        if active
            .as_ref()
            .is_some_and(|sign_in| sign_in.credential_provider == credential_provider)
        {
            active.take();
        }
    }

    /// Reports the sign-in's end and clears it, unless another replaced it.
    pub(super) async fn finish_sign_in(
        &self,
        login_id: Uuid,
        credential_provider: &str,
        result: std::io::Result<()>,
    ) {
        match result {
            Ok(()) => {
                self.send_login_success_notifications(Some(login_id), credential_provider)
                    .await;
            }
            Err(error) => {
                self.outgoing
                    .send_server_notification(ServerNotification::AccountLoginCompleted(
                        AccountLoginCompletedNotification {
                            login_id: Some(login_id.to_string()),
                            success: false,
                            error: Some(error.to_string()),
                            onboarding_entrypoint: None,
                        },
                    ))
                    .await;
            }
        }
        let mut active = self.active_sign_in.lock().await;
        if active.as_ref().map(|sign_in| sign_in.login_id) == Some(login_id) {
            *active = None;
        }
    }

    /// Sets up a model that runs on this machine: Apple Foundation Models' helper is built in the
    /// background and the model checked; the end is reported as a sign-in's is, and
    /// `account/login/cancel` stops it.
    pub(super) async fn set_up_local(
        &self,
        provider: &str,
    ) -> Result<LoginAccountResponse, JSONRPCErrorError> {
        let credential_provider = self.credential_provider(provider).await?;
        if credential_provider != codex_apple_fm::APPLE_FM_PROVIDER_ID
            || !codex_apple_fm::native::available_here()
        {
            return Err(invalid_request(format!(
                "`{provider}` cannot be set up on this machine"
            )));
        }
        let cancel = Arc::new(Notify::new());
        let login_id = self
            .begin_sign_in(&credential_provider, Arc::clone(&cancel))
            .await;
        let apple =
            codex_apple_fm::native::AppleFm::new(self.auth_manager.codex_home().to_path_buf());
        let processor = self.clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                _ = cancel.notified() => Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "The setup was canceled.",
                )),
                facts = apple.prepare() => facts
                    .and_then(|facts| codex_model_provider::apple_fm_usable(&facts))
                    .map_err(std::io::Error::other),
            };
            processor
                .finish_sign_in(login_id, &credential_provider, result)
                .await;
        });
        Ok(LoginAccountResponse::Local {
            login_id: login_id.to_string(),
        })
    }

    /// Starts a browser sign-in; the response carries the page to open.
    pub(super) async fn sign_in(
        &self,
        provider: &str,
        client_id: Option<String>,
    ) -> Result<LoginAccountResponse, JSONRPCErrorError> {
        let credential_provider = self.credential_provider(provider).await?;
        let sign_in = accounts::start_browser_sign_in(
            &credential_provider,
            self.auth_manager.profiles().clone(),
            issuer_override(),
            client_id,
        )
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput => {
                invalid_request(error.to_string())
            }
            _ => internal_error(format!("failed to start the sign-in: {error}")),
        })?;
        let cancel = sign_in.cancel_handle();
        let login_id = self
            .begin_sign_in(&credential_provider, Arc::clone(&cancel))
            .await;
        let auth_url = sign_in.auth_url.clone();
        let processor = self.clone();
        tokio::spawn(async move {
            let result = match tokio::time::timeout(BROWSER_SIGN_IN_TIMEOUT, sign_in.wait()).await {
                Ok(result) => result,
                Err(_) => {
                    cancel.notify_one();
                    Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "The sign-in timed out.",
                    ))
                }
            };
            processor
                .finish_sign_in(login_id, &credential_provider, result)
                .await;
        });
        Ok(LoginAccountResponse::SignIn {
            login_id: login_id.to_string(),
            auth_url,
        })
    }

    /// Starts a device-code sign-in; the response carries the code and where to enter it.
    pub(super) async fn device_code_sign_in(
        &self,
        provider: &str,
    ) -> Result<LoginAccountResponse, JSONRPCErrorError> {
        let credential_provider = self.credential_provider(provider).await?;
        let device_code = accounts::request_device_code(&credential_provider, issuer_override())
            .await
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::Unsupported
                | std::io::ErrorKind::NotFound
                | std::io::ErrorKind::InvalidInput => invalid_request(error.to_string()),
                _ => internal_error(format!("failed to request a device code: {error}")),
            })?;
        let cancel = Arc::new(Notify::new());
        let login_id = self
            .begin_sign_in(&credential_provider, Arc::clone(&cancel))
            .await;
        let response = LoginAccountResponse::DeviceCode {
            login_id: login_id.to_string(),
            verification_url: device_code.verification_url.clone(),
            user_code: device_code.user_code.clone(),
        };
        let processor = self.clone();
        let store = self.auth_manager.profiles().clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                () = cancel.notified() => Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "Sign-in was cancelled",
                )),
                result = accounts::complete_device_code(&store, device_code, issuer_override())
                    => result.map(|_| ()),
            };
            processor
                .finish_sign_in(login_id, &credential_provider, result)
                .await;
        });
        Ok(response)
    }

    pub(crate) async fn cancel_login_account(
        &self,
        params: CancelLoginAccountParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let login_id = Uuid::parse_str(&params.login_id)
            .map_err(|_| invalid_request(format!("invalid login id: {}", params.login_id)))?;
        let mut active = self.active_sign_in.lock().await;
        let status = if active.as_ref().map(|sign_in| sign_in.login_id) == Some(login_id) {
            // Dropping it stops the sign-in, which then reports its end.
            active.take();
            CancelLoginAccountStatus::Canceled
        } else {
            CancelLoginAccountStatus::NotFound
        };
        Ok(Some(CancelLoginAccountResponse { status }.into()))
    }
}
