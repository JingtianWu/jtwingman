//! JT's own agents as tools for the coding agents JT delegates to: one MCP server, `jt`, on
//! loopback HTTP, whose `computer_use` and `browser_use` start JT's background agents as child
//! tasks of the calling delegation. Each executor session gets its own grant; the grant, not
//! anything the client sends, decides whose task it is and what it may spend. Confirmations
//! and hand-offs stay with JT: no tool answers them.

mod calls;
mod grants;
pub mod lane;
mod server;
mod tools;

pub use calls::Browser;
pub use calls::CALL_BOUND;
pub use calls::CancelledBy;
pub use calls::HostFuture;
pub use calls::TaskHost;
pub use calls::TaskId;
pub use calls::TaskRequest;
pub use calls::TaskState;
pub use calls::TaskStatus;
pub use grants::GrantScope;
pub use grants::GrantToken;
pub use grants::Grants;
pub use grants::TaskBudget;
pub use server::AgentToolsServer;
pub use server::SERVER_NAME;
pub use tools::TOOL_NAMES;
