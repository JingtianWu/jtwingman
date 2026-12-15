//! JT's executor seam: the agents that do delegated work, reached over the Agent Client
//! Protocol.

mod acp;
mod acp_client;
mod control;
mod goal_loop;
mod homes;
mod journal;
mod manage;
mod manager;
mod receipt;
mod record_updates;
mod records;
mod registry;
mod session_setup;
#[cfg(test)]
mod test_support;

pub use acp::RpcError;
pub use acp::protocol;
pub use acp_client::AcpClient;
pub use acp_client::AcpClientError;
pub use acp_client::AgentEvent;
pub use acp_client::AgentLaunch;
pub use acp_client::InProcessAgent;
pub use acp_client::InProcessLaunch;
pub use acp_client::PermissionRequest;
pub use control::RaiseRequest;
pub use control::Raiser;
pub use control::UserControl;
pub use control::failed_run;
pub use homes::JtServer;
pub use journal::Action;
pub use journal::ActionJournal;
pub use journal::ActionOutcome;
pub use journal::ControlAction;
pub use journal::ControlBy;
pub use journal::ControlEvent;
pub use journal::PlanStep;
pub use journal::StepState;
pub use journal::TaskJournal;
pub use manage::DRAFT_CHANGED;
pub use manage::SteerOutcome;
pub use manager::CommandPermission;
pub use manager::DelegateRequest;
pub use manager::DelegationError;
pub use manager::DelegationEvent;
pub use manager::ExecutorManager;
pub use manager::PermissionReviewer;
pub use manager::PermissionVerdict;
pub use manager::RecordObserver;
pub use manager::Speed;
pub use manager::ToolsProvider;
pub use receipt::Receipt;
pub use records::Authority;
pub use records::DelegationRecord;
pub use records::DelegationStatus;
pub use records::DelegationStore;
pub use records::DraftField;
pub use records::GoalLoop;
pub use records::GoalRecord;
pub use records::GoalStatus;
pub use records::Holder;
pub use records::InteractionOption;
pub use records::PendingDraft;
pub use records::PendingInteraction;
pub use records::Strategy;
pub use records::now_millis;
pub use records::review_expired;
pub use registry::BRIEFING_EXECUTOR_ID;
pub use registry::BROWSER_USE_EXECUTOR_ID;
pub use registry::CLAUDE_CODE_EXECUTOR_ID;
pub use registry::CODEX_EXECUTOR_ID;
pub use registry::COMPUTER_USE_EXECUTOR_ID;
pub use registry::ExecutorDefinition;
pub use registry::GEMINI_CLI_EXECUTOR_ID;
pub use registry::LaunchError;
pub use registry::PDF_FORM_EXECUTOR_ID;
pub use registry::executor;
pub use registry::executors;
pub use registry::find_executable;
pub use registry::resolve_launch;

/// What done means for a goal: its completion contract. Every field is optional, and an empty
/// one is left out wherever the contract is shown.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GoalContract {
    /// The single end state that must be true when done.
    pub outcome: String,
    /// What proves the outcome.
    pub verification: String,
    /// What must not change or regress.
    pub constraints: String,
    /// What is in scope.
    pub boundaries: String,
    /// When to stop and ask the user.
    pub stop_when: String,
}

impl GoalContract {
    pub fn is_empty(&self) -> bool {
        self.fields().all(|(_, value)| value.is_empty())
    }

    /// The fields that are set, one labelled line each, in their order.
    pub fn block(&self) -> String {
        self.fields()
            .filter(|(_, value)| !value.is_empty())
            .map(|(label, value)| format!("- {label}: {value}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn fields(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("Outcome", &self.outcome),
            ("Verification", &self.verification),
            ("Constraints", &self.constraints),
            ("Boundaries", &self.boundaries),
            ("Stop when blocked", &self.stop_when),
        ]
        .into_iter()
        .map(|(label, value)| (label, value.trim()))
    }
}

/// What a goal's judge decided about the executor's latest reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalVerdict {
    /// The goal is fully satisfied.
    Done,
    /// The goal cannot be satisfied as stated, or its next step needs the user. Never done.
    Blocked,
    /// Not done, and the executor can take a next step now.
    Continue,
    /// Not done, and the next step is to wait for work that runs on its own.
    Wait(GoalWait),
}

/// What a waiting goal waits on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalWait {
    /// A background process's session, until it ends or signals.
    Session(String),
    /// A process, until it exits.
    Pid(u64),
    /// A fixed time, in seconds.
    Seconds(u64),
}

/// A judge's verdict and its reason. A judge that fails gives `Continue`, and says how it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judgement {
    pub verdict: GoalVerdict,
    pub reason: String,
    /// The judge answered, but not with a verdict it could read.
    pub parse_failed: bool,
    /// The judge's model could not be reached or did not finish its answer.
    pub transport_failed: bool,
}

/// Judges a goal JT drives itself after each of its turns: whether it is done, blocked, still
/// open, or waiting. The host supplies it, since the judge is a call on JT's reasoning model.
pub trait GoalJudge: Send + Sync {
    /// Judges `last_response`, the executor's latest reply, against `goal` and its `contract`
    /// (which may be empty), for the goal of delegation `delegation_id`, whose usage the call
    /// counts under. It never fails: a judge that cannot decide leaves the goal open.
    fn judge<'a>(
        &'a self,
        delegation_id: &'a str,
        goal: &'a str,
        contract: &'a GoalContract,
        last_response: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Judgement> + Send + 'a>>;
}
