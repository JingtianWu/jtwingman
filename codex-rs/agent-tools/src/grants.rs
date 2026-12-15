//! Grants: one random bearer token per executor session, bound in the backend to the calling
//! delegation. A request is served only under a live grant; nothing the client sends widens it.

use std::fmt;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

/// Random bytes in a token.
const TOKEN_BYTES: usize = 32;

/// What a task started under a grant may spend: JT's cap for the caller's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskBudget {
    pub steps: u16,
    pub work_time: Duration,
}

/// Whose grant it is, as the backend recorded it when it minted the grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantScope {
    /// The calling delegation: every task started under the grant is its child.
    pub delegation: String,
    /// The run of the delegation the grant is for: its record's attempt.
    pub attempt: u32,
    /// The JT conversation the calling delegation belongs to.
    pub conversation: String,
    /// The calling executor's id, such as `claude-code`.
    pub caller_executor: String,
    pub budget: TaskBudget,
}

/// A grant's bearer token. Its `Debug` never shows the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct GrantToken(String);

impl GrantToken {
    /// The token, for the executor's environment or its `Authorization` header only.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for GrantToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("GrantToken(..)")
    }
}

/// Each live grant's token and scope, and whether it is suspended: a suspended grant resolves to
/// nothing until it is resumed.
type Live = Vec<(GrantToken, Arc<GrantScope>, bool)>;

/// The live grants of one backend. Clones share the same grants; they all end with the process.
#[derive(Clone, Default)]
pub struct Grants {
    live: Arc<Mutex<Live>>,
}

impl Grants {
    /// Mints a fresh grant for `scope`.
    pub fn mint(&self, scope: GrantScope) -> GrantToken {
        let bytes: [u8; TOKEN_BYTES] = rand::random();
        let token = GrantToken(bytes.iter().map(|byte| format!("{byte:02x}")).collect());
        self.lock().push((token.clone(), Arc::new(scope), false));
        token
    }

    /// The scope of the live grant whose token is `presented`. Every live token is compared in
    /// constant time, so the answer's timing says nothing about how much of a token matched.
    pub fn resolve(&self, presented: &str) -> Option<Arc<GrantScope>> {
        let live = self.lock();
        let mut found = None;
        for (token, scope, suspended) in live.iter() {
            if constant_time_eq::constant_time_eq(token.0.as_bytes(), presented.as_bytes())
                && !suspended
            {
                found = Some(Arc::clone(scope));
            }
        }
        found
    }

    /// Revokes one grant; returns whether it was live.
    pub fn revoke(&self, token: &GrantToken) -> bool {
        let mut live = self.lock();
        let before = live.len();
        live.retain(|(live_token, _, _)| live_token != token);
        live.len() != before
    }

    /// Revokes every grant of `delegation`, as when it stops, fails or closes; returns how many.
    pub fn revoke_delegation(&self, delegation: &str) -> usize {
        let mut live = self.lock();
        let before = live.len();
        live.retain(|(_, scope, _)| scope.delegation != delegation);
        before - live.len()
    }

    /// Revokes the grants of `delegation`'s runs before `attempt`, whose sessions have ended;
    /// returns how many.
    pub fn revoke_earlier(&self, delegation: &str, attempt: u32) -> usize {
        let mut live = self.lock();
        let before = live.len();
        live.retain(|(_, scope, _)| scope.delegation != delegation || scope.attempt >= attempt);
        before - live.len()
    }

    /// Suspends the grants of `delegation`'s runs through `attempt`, as when it stops but keeps
    /// its session: none resolves until the delegation works again. A later run's grant stays.
    pub fn suspend_through(&self, delegation: &str, attempt: u32) {
        for (_, scope, state) in self.lock().iter_mut() {
            if scope.delegation == delegation && scope.attempt <= attempt {
                *state = true;
            }
        }
    }

    /// Resumes `delegation`'s suspended grants, as when its session is steered again.
    pub fn resume_delegation(&self, delegation: &str) {
        for (_, scope, state) in self.lock().iter_mut() {
            if scope.delegation == delegation {
                *state = false;
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "grants_tests.rs"]
mod tests;
