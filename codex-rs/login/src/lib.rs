pub mod accounts;
pub mod auth;
pub mod auth_env_telemetry;
mod oauth;
pub mod profiles;

pub use codex_http_client::BuildCustomCaTransportError as BuildLoginHttpClientError;

pub use auth::AuthManager;
pub use auth::AuthManagerConfig;
pub use auth::CODEX_API_KEY_ENV_VAR;
pub use auth::CodexAuth;
pub use auth::ExternalAuth;
pub use auth::ExternalAuthFuture;
pub use auth::ExternalAuthRefreshContext;
pub use auth::ExternalAuthRefreshReason;
pub use auth::KEY_BASE_URL_METADATA;
pub use auth::OPENAI_API_KEY_ENV_VAR;
pub use auth::RefreshTokenError;
pub use auth::UnauthorizedRecovery;
pub use auth::default_client;
pub use auth_env_telemetry::AuthEnvTelemetry;
pub use auth_env_telemetry::collect_auth_env_telemetry;
