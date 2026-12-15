//! JT's Amazon Bedrock brain adapter: the Converse API's `converse-stream` over REST JSON and its
//! event stream, contract context in, contract events out.

pub mod model;
pub mod request;
pub mod stream;
pub mod thinking;
pub mod transport;

/// The wire API Converse models speak.
pub const BEDROCK_CONVERSE_API: &str = "bedrock-converse-stream";
