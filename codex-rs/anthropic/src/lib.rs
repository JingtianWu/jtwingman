//! JT's Anthropic brain adapter: the Messages API and the model contract its Claude models follow.

pub mod model_contract;

mod kimi;
mod messages;
pub mod payload_policy;
pub mod request;
pub mod stream_reducer;
#[cfg(test)]
mod test_messages;
pub mod tool_projection;
pub mod transport;
mod usage;
