//! JT's Radius brain adapter: Radius speaks Pi's native message protocol, so the contract context
//! goes out as it is and the contract's own events come back over server-sent events.

pub mod request;
pub mod stream;
pub mod transport;

/// The wire API Radius models speak.
pub const RADIUS_API: &str = "pi-messages";

/// The model a request names and where it is served.
#[derive(Debug, Clone, PartialEq)]
pub struct RadiusModel {
    pub provider: String,
    pub id: String,
    pub base_url: String,
}
