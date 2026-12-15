//! Account sign-ins: the browser and device-code flows that store a provider's sign-in profile,
//! and the refreshers that renew them.

pub mod azure_cli;
pub mod azure_discovery;
pub mod callback_server;
pub mod chutes;
mod form;
mod jwt;
pub mod openai;
pub mod openrouter;
mod pages;
pub mod zai;

use std::io;
use std::sync::Arc;

use crate::profiles::ProfileStore;
use crate::profiles::sign_in::SignInRefreshers;

/// A browser sign-in waiting for its callback.
pub struct BrowserSignIn {
    /// The page the user opens to sign in.
    pub auth_url: String,
    server: callback_server::CallbackServer,
}

impl BrowserSignIn {
    fn new(auth_url: String, server: callback_server::CallbackServer) -> Self {
        Self { auth_url, server }
    }

    /// Waits until the sign-in is stored, fails or is cancelled.
    pub async fn wait(self) -> io::Result<()> {
        self.server.wait().await
    }

    pub fn cancel_handle(&self) -> std::sync::Arc<tokio::sync::Notify> {
        self.server.cancel_handle()
    }
}

/// How the user signs in to a provider's account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInKind {
    /// In a browser on this machine, returning to a local callback.
    Browser,
    /// With a code entered on any device.
    DeviceCode,
}

/// The sign-in a registry connect method stands for, when JT can do it for `provider`.
pub fn sign_in_kind(provider: &str, method: &str) -> Option<SignInKind> {
    match (provider, method) {
        (openai::OPENAI_PROVIDER_ID, "oauth") => Some(SignInKind::Browser),
        (openai::OPENAI_PROVIDER_ID, "device-code") => Some(SignInKind::DeviceCode),
        (openrouter::OPENROUTER_PROVIDER_ID | chutes::CHUTES_PROVIDER_ID, "oauth") => {
            Some(SignInKind::Browser)
        }
        _ => None,
    }
}

/// Whether JT signs in to `provider` by `kind` with any of its methods.
fn supports(provider: &str, kind: SignInKind) -> bool {
    ["oauth", "device-code"]
        .iter()
        .any(|method| sign_in_kind(provider, method) == Some(kind))
}

/// A device-code sign-in waiting for the user to enter its code.
#[derive(Debug, Clone)]
pub struct DeviceCode {
    /// The page where the user enters the code.
    pub verification_url: String,
    pub user_code: String,
    code: openai::DeviceCode,
}

fn stand_in(issuer: Option<String>) -> Option<String> {
    issuer.filter(|issuer| !issuer.trim().is_empty())
}

/// Where a provider's sign-in goes; `issuer` replaces its sign-in service, for stand-ins.
fn openai_endpoints(issuer: Option<String>) -> openai::ChatGptEndpoints {
    let mut endpoints = openai::ChatGptEndpoints::default();
    if let Some(issuer) = stand_in(issuer) {
        endpoints.issuer = issuer;
    }
    endpoints
}

fn unsupported(provider: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("JT cannot sign in to {provider} this way."),
    )
}

/// Starts a browser sign-in to `provider`; the client opens its page.
pub fn start_browser_sign_in(
    provider: &str,
    store: ProfileStore,
    issuer: Option<String>,
    client_id: Option<String>,
) -> io::Result<BrowserSignIn> {
    if !supports(provider, SignInKind::Browser) {
        return Err(unsupported(provider));
    }
    match provider {
        openrouter::OPENROUTER_PROVIDER_ID => openrouter::start_browser_sign_in(
            store,
            stand_in(issuer).map_or_else(openrouter::OpenRouterEndpoints::default, |origin| {
                openrouter::OpenRouterEndpoints::stand_in(&origin)
            }),
            /*port*/ None,
            /*open_browser*/ false,
        ),
        chutes::CHUTES_PROVIDER_ID => chutes::start_browser_sign_in(
            store,
            stand_in(issuer).map_or_else(chutes::ChutesEndpoints::default, |idp| {
                chutes::ChutesEndpoints { idp }
            }),
            chutes::ChutesApp::resolve(client_id)?,
            /*open_browser*/ false,
        ),
        _ => openai::start_browser_sign_in(
            store,
            openai_endpoints(issuer),
            /*port*/ None,
            /*open_browser*/ false,
        ),
    }
}

/// Asks `provider` for a device code.
pub async fn request_device_code(provider: &str, issuer: Option<String>) -> io::Result<DeviceCode> {
    if !supports(provider, SignInKind::DeviceCode) {
        return Err(unsupported(provider));
    }
    let code = openai::request_device_code(&openai_endpoints(issuer)).await?;
    Ok(DeviceCode {
        verification_url: code.verification_url.clone(),
        user_code: code.user_code.clone(),
        code,
    })
}

/// Waits until the user enters the code, then stores the sign-in; returns its profile id.
pub async fn complete_device_code(
    store: &ProfileStore,
    device_code: DeviceCode,
    issuer: Option<String>,
) -> io::Result<String> {
    openai::complete_device_code(store, &openai_endpoints(issuer), device_code.code).await
}

/// The refreshers for every provider JT signs in to.
pub fn default_sign_in_refreshers() -> SignInRefreshers {
    SignInRefreshers::default()
        .with(
            openai::OPENAI_PROVIDER_ID,
            Arc::new(openai::ChatGptRefresher::default()),
        )
        .with(
            chutes::CHUTES_PROVIDER_ID,
            Arc::new(chutes::ChutesRefresher::default()),
        )
}
