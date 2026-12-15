use super::*;

pub(super) struct ExecutionScope {
    pub(super) environment_id: String,
}

impl NetworkProxy {
    /// Returns a proxy scoped to the execution environment and attachment policy.
    pub fn for_execution(
        &self,
        environment_id: &str,
        environment_policy: Option<crate::EnvironmentNetworkPolicy>,
        fallback_policy_decider: Option<Arc<dyn NetworkPolicyDecider>>,
    ) -> Result<Self> {
        anyhow::ensure!(
            self.execution_scope.is_none(),
            "cannot scope an execution-scoped network proxy"
        );
        let mut proxy = self.clone();
        proxy.policy_decider = proxy.policy_decider.or(fallback_policy_decider);
        // Strict attachment allowlists cannot be expanded through approval callbacks.
        if matches!(&environment_policy, Some(policy) if policy.managed_allowed_domains_only) {
            proxy.policy_decider = None;
        }
        proxy.execution_scope = Some(Arc::new(ExecutionScope {
            environment_id: environment_id.to_string(),
        }));
        Ok(proxy)
    }
}
