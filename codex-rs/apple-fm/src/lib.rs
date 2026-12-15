//! JT's Apple Foundation Models brain adapter: Apple's on-device model, reached through a small
//! Swift helper JT builds on the Mac and runs once per request, contract context in, contract
//! events out.

pub mod native;
pub mod stream;

pub const APPLE_FM_PROVIDER_ID: &str = "apple-fm";
/// The one model the helper serves.
pub const APPLE_FM_MODEL_ID: &str = "system";
/// The output limit of a reply.
pub const APPLE_FM_MAX_TOKENS: u64 = 1_024;
/// The smallest context window JT sets the model up with (`APPLE_FM_MIN_CONTEXT_WINDOW`).
pub const APPLE_FM_MIN_CONTEXT_WINDOW: u64 = 8_192;
/// The API its replies are recorded under.
pub const APPLE_FM_API: &str = "openai-completions";
