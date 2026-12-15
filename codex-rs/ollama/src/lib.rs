//! JT's Ollama brain adapter: Ollama's native chat (`/api/chat`), contract context in, contract
//! events out.

pub mod model;
pub mod request;
pub mod stream;
mod tool_schema;
pub mod transport;
