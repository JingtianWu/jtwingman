//! JT's desktop driver for `computer_use` tasks: cua-driver, whose daemon the HUD runs, offered
//! to each task as the `cua_driver` MCP server through the driver's own MCP client.

mod extension;

pub use extension::SERVER_NAME;
pub use extension::install;
