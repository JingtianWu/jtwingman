//! JT's Google Gemini brain adapter: the Gemini API's `streamGenerateContent`, contract context in,
//! contract events out.

pub mod model;
pub mod request;
pub mod schema;
pub mod stream;
pub mod thinking;
pub mod transport;

mod messages;

/// The wire API Gemini models speak.
pub const GOOGLE_GENERATIVE_AI_API: &str = "google-generative-ai";
/// Gemini on Vertex AI.
pub const GOOGLE_VERTEX_API: &str = "google-vertex";
