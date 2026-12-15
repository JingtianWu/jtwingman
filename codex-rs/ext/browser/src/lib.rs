//! JT's browser: the browser service (the repo's `browser/` package), one per data folder,
//! registered as the `browser` MCP server.

mod extension;
mod location;
mod service;
#[cfg(test)]
mod test_support;

pub use extension::SERVER_NAME;
pub use extension::install;
pub use service::BrowserRequestError;
pub use service::close_conversations;
pub use service::focus_tab;
