use serde::Deserialize;
use serde::Serialize;

/// Coarse terminal status for the rollout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutStatus {
    /// Writer has not seen a terminal rollout event.
    Running,
    /// Rollout ended normally.
    Completed,
    /// Rollout ended because an operation failed.
    Failed,
    /// Rollout was cancelled or otherwise stopped before normal completion.
    Aborted,
}

/// Coarse lifecycle status for a runtime object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    /// Object is still live or the trace ended before its terminal event.
    Running,
    /// Object completed successfully.
    Completed,
    /// Object reached an error state.
    Failed,
    /// Object was cancelled by user/policy/runtime before completion.
    Cancelled,
    /// Object was aborted when its owner/runtime stopped.
    Aborted,
}
