//! The user's approval of an app coming to the front: it holds for that app for the rest of the
//! task, and covers only the app coming to the front. After a rejection the task first tries a
//! background way before it may ask again.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::PoisonError;

use serde_json::Value;

use super::scoped_arguments;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::tools::app_scope;

/// What the user has said about apps coming to the front in a task, by the apps' bundle ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FrontApprovals {
    approved: BTreeSet<String>,
    /// The user's last answer was no, and the task has tried nothing in the background since.
    pub(super) rejected: bool,
}

impl FrontApprovals {
    pub(super) fn approve(&mut self, target: &FrontTarget) {
        self.approved.extend(target.0.keys().cloned());
        self.rejected = false;
    }

    fn cover(&self, target: &FrontTarget) -> bool {
        target.0.keys().all(|app| self.approved.contains(app))
    }
}

/// A task's approvals are kept while JT runs, by its delegation, whose id a retry keeps though it
/// starts a new agent.
pub(super) fn task_key(session: &Session, turn: &TurnContext) -> String {
    turn.config
        .worker_delegation_id
        .clone()
        .unwrap_or_else(|| session.thread_id().to_string())
}

fn tasks() -> MutexGuard<'static, HashMap<String, FrontApprovals>> {
    static TASKS: OnceLock<Mutex<HashMap<String, FrontApprovals>>> = OnceLock::new();
    TASKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn approvals(task: &str) -> FrontApprovals {
    tasks().get(task).cloned().unwrap_or_default()
}

pub(super) fn approve(task: &str, target: &FrontTarget) {
    tasks().entry(task.to_string()).or_default().approve(target);
}

pub(super) fn reject(task: &str) {
    tasks().entry(task.to_string()).or_default().rejected = true;
}

/// The task acted in the background, so it may ask again.
pub(super) fn acted_in_background(task: &str) {
    if let Some(approvals) = tasks().get_mut(task) {
        approvals.rejected = false;
    }
}

/// The apps a call brings to the front, each by its bundle id, with its name; none when JT
/// cannot tell, which no approval covers later.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FrontTarget(BTreeMap<String, String>);

impl FrontTarget {
    /// The apps `arguments` target, by pid, by the owner of a window named alone, or by name, as
    /// the driver's app and window lists tell.
    pub(super) fn of(arguments: &Value, apps: Option<&Value>, windows: Option<&Value>) -> Self {
        let list = |list: Option<&Value>, name: &str| {
            list.and_then(|list| list[name].as_array())
                .cloned()
                .unwrap_or_default()
        };
        let (apps, windows) = (list(apps, "apps"), list(windows, "windows"));
        let mut target = BTreeMap::new();
        for arguments in scoped_arguments(arguments) {
            let given = |name: &str| arguments.get(name).filter(|value| !value.is_null());
            let mut records = Vec::new();
            if let Some(pid) = given("pid") {
                records.push(apps.iter().find(|app| app["pid"] == *pid));
            } else if let Some(window) = given("window_id") {
                records.push(
                    windows
                        .iter()
                        .find(|record| record["window_id"] == *window)
                        .and_then(|record| apps.iter().find(|app| app["pid"] == record["pid"])),
                );
            } else if given("window").is_some() {
                records.push(None);
            }
            for name in super::APP_ARGUMENTS
                .iter()
                .filter_map(|name| given(name).and_then(Value::as_str))
            {
                records.push(apps.iter().find(|app| app_scope::is_app(app, name)));
            }
            for record in records {
                let Some((id, name)) = record.and_then(|record| {
                    let id = record["bundle_id"].as_str().filter(|id| !id.is_empty())?;
                    Some((id, record["name"].as_str().unwrap_or(id)))
                }) else {
                    return Self::default();
                };
                target.insert(id.to_lowercase(), name.to_string());
            }
        }
        Self(target)
    }
}

/// How a call that comes to the front stands with the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Front {
    /// JT cannot tell which app would come to the front, so it asks each time.
    Unknown,
    /// JT asks to bring these apps to the front, by name.
    Asks(String),
    /// The user has allowed it for the task.
    Allowed,
}

impl Front {
    pub(super) fn of(target: &FrontTarget, approvals: &FrontApprovals) -> Self {
        if target.0.is_empty() {
            Self::Unknown
        } else if approvals.cover(target) {
            Self::Allowed
        } else {
            Self::Asks(
                target
                    .0
                    .values()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(" and "),
            )
        }
    }
}
