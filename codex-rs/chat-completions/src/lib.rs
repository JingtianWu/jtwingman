//! JT's Chat Completions brain adapter: OpenAI's Chat Completions API and the providers that speak
//! it.

mod budget;
pub use budget::estimate_string_chars;
mod cache;
mod chunk;
pub mod compat;
mod dsml;
mod final_text;
mod html_entities;
mod messages;
pub mod model;
pub mod providers;
pub mod reasoning;
pub mod reasoning_tags;
mod replay;
pub mod request;
pub mod stream;
mod stream_tool_calls;
#[cfg(test)]
mod test_support;
pub mod thinking_profile;
mod tool_call_deltas;
pub mod tool_schema;
mod tools;
pub mod transport;
