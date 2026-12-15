//! A typed check: code JT ships that looks at something and says whether to tell the user,
//! with no model call and no model-written code.

use futures::future::BoxFuture;
use serde_json::Value;

/// What one check found.
#[derive(Debug, Clone, PartialEq)]
pub enum CheckOutcome {
    /// The check ran. `fire` raises `message` for the user; `state`, when some, replaces what
    /// the check keeps for its next run.
    Evaluated {
        fire: bool,
        message: Option<String>,
        state: Option<Value>,
    },
    /// The check could not run.
    Failed { error: String },
}

pub trait TypedCheck: Send + Sync {
    /// Runs the check with what its previous runs kept.
    fn run<'a>(&'a self, state: Option<&'a Value>) -> BoxFuture<'a, CheckOutcome>;
}

/// Turns a stored check into one that runs.
pub trait CheckResolver: Send + Sync {
    fn resolve(&self, check: &Value) -> Result<Box<dyn TypedCheck>, String>;
}
