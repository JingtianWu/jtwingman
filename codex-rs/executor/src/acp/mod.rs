//! The Agent Client Protocol as JT speaks it with its executors.

mod connection;
pub mod protocol;

pub(crate) use connection::Connection;
pub(crate) use connection::Incoming;
pub(crate) use connection::Pending;
pub(crate) use connection::Responder;
pub use connection::RpcError;
pub(crate) use connection::close_all;
pub(crate) use connection::resolve;
