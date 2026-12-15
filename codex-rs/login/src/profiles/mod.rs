//! JT's credential profiles: every way the user reaches a model provider is a profile of one
//! of three kinds, kept in the data folder's credential files.
//!
//! A provider can hold several profiles; JT picks one per request by an order (the user's,
//! else by kind and least recent use), skips profiles cooling down after failures, and
//! records which profile last worked. Secrets (`credentials/auth-profiles.json`) are kept
//! apart from the non-secret selection state (`credentials/auth-state.json`).

mod failover;
mod legacy;
mod order;
mod removed;
pub mod sign_in;
mod store;
mod usage;

pub use failover::credential_failure_reason;
pub use legacy::import_legacy_keys;
pub use order::ProfileEligibility;
pub use order::ProfileEligibilityReason;
pub use order::ProfileState;
pub use order::TokenExpiryState;
pub use order::evaluate_credential_eligibility;
pub use order::listed_profile_order;
pub use order::profile_state;
pub use order::resolve_profile_order;
pub use order::resolve_token_expiry_state;
pub use removed::CLAUDE_SUBSCRIPTION_REMOVED;
pub use removed::is_claude_subscription_token;
pub use removed::removed_sign_in;
pub use store::PROFILES_FILE;
pub use store::ProfileStore;
pub use store::ProfileStoreError;
pub use store::STATE_FILE;
pub use usage::clear_expired_cooldowns;
pub use usage::compute_next_usage_stats;
pub use usage::is_profile_in_cooldown;
pub use usage::resolve_profile_unusable_until;
pub use usage::resolve_profiles_unavailable_reason;

use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;

/// The version of both credential files' format.
pub const PROFILES_VERSION: u32 = 1;

/// Milliseconds since the Unix epoch.
pub type EpochMs = i64;

/// A stored credential for one provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProfileCredential {
    /// The user's API key for the provider.
    ApiKey {
        provider: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        email: Option<String>,
        #[serde(
            default,
            rename = "displayName",
            skip_serializing_if = "Option::is_none"
        )]
        display_name: Option<String>,
        /// Provider-specific values, such as an account or gateway id.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        metadata: BTreeMap<String, String>,
    },
    /// A static bearer token JT does not refresh, such as an access token the user
    /// pasted.
    Token {
        provider: String,
        token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires: Option<EpochMs>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        email: Option<String>,
        #[serde(
            default,
            rename = "displayName",
            skip_serializing_if = "Option::is_none"
        )]
        display_name: Option<String>,
    },
    /// An account sign-in: an access token JT refreshes with its refresh token.
    #[serde(rename = "oauth")]
    OAuth {
        provider: String,
        access: String,
        refresh: String,
        expires: EpochMs,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        email: Option<String>,
        #[serde(
            default,
            rename = "displayName",
            skip_serializing_if = "Option::is_none"
        )]
        display_name: Option<String>,
        #[serde(flatten)]
        metadata: Box<OAuthMetadata>,
    },
}

impl ProfileCredential {
    pub fn provider(&self) -> &str {
        match self {
            Self::ApiKey { provider, .. }
            | Self::Token { provider, .. }
            | Self::OAuth { provider, .. } => provider,
        }
    }

    pub fn kind(&self) -> CredentialKind {
        match self {
            Self::ApiKey { .. } => CredentialKind::ApiKey,
            Self::Token { .. } => CredentialKind::Token,
            Self::OAuth { .. } => CredentialKind::OAuth,
        }
    }
}

/// The three kinds of stored credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    ApiKey,
    Token,
    #[serde(rename = "oauth")]
    OAuth,
}

/// Provider-owned values kept with a sign-in through storage and refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Scopes the sign-in asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_scope: Option<String>,
    /// Scopes the token endpoint granted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The provider's account id for this sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_plan_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_flow: Option<String>,
}

/// Why a request through a profile failed; drives cooldowns and disables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    Auth,
    AuthPermanent,
    Format,
    Overloaded,
    RateLimit,
    Billing,
    Timeout,
    ModelNotFound,
    SessionExpired,
    EmptyResponse,
    NoErrorDetails,
    Unclassified,
    Unknown,
}

/// A profile's use and failure record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileUsageStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<EpochMs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<EpochMs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_reason: Option<FailureReason>,
    /// The model a model-scoped cooldown applies to; none is every model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_until: Option<EpochMs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<FailureReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_count: Option<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub failure_counts: BTreeMap<FailureReason, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_at: Option<EpochMs>,
    /// The latest successful use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probe_at: Option<EpochMs>,
}

/// Every stored profile and the selection state, as one document in memory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profiles {
    /// Credentials by profile id (`provider:name`).
    pub profiles: BTreeMap<String, ProfileCredential>,
    /// The user's profile order per provider.
    pub order: BTreeMap<String, Vec<String>>,
    /// The profile that last worked, per provider.
    pub last_good: BTreeMap<String, String>,
    pub usage_stats: BTreeMap<String, ProfileUsageStats>,
}

impl Profiles {
    /// Adds or replaces a profile.
    pub fn upsert(&mut self, profile_id: &str, credential: ProfileCredential) {
        self.profiles.insert(profile_id.to_string(), credential);
    }

    /// Removes a profile with its order entries, last-good mark and usage.
    pub fn remove(&mut self, profile_id: &str) -> bool {
        let removed = self.profiles.remove(profile_id).is_some();
        for ids in self.order.values_mut() {
            ids.retain(|id| id != profile_id);
        }
        self.order.retain(|_, ids| !ids.is_empty());
        self.last_good.retain(|_, id| id != profile_id);
        self.usage_stats.remove(profile_id);
        removed
    }

    /// Removes every profile of a provider and its selection state. Returns the ids removed.
    pub fn remove_provider(&mut self, provider: &str) -> Vec<String> {
        let ids: Vec<String> = self
            .profiles
            .iter()
            .filter(|(_, credential)| credential.provider() == provider)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            self.remove(id);
        }
        self.order.remove(provider);
        self.last_good.remove(provider);
        ids
    }

    /// Sets the user's order of a provider's profiles; an empty order clears it.
    pub fn set_order(&mut self, provider: &str, profile_ids: Vec<String>) {
        let mut seen = std::collections::BTreeSet::new();
        let ids: Vec<String> = profile_ids
            .into_iter()
            .filter(|id| seen.insert(id.clone()))
            .collect();
        if ids.is_empty() {
            self.order.remove(provider);
        } else {
            self.order.insert(provider.to_string(), ids);
        }
    }

    /// The profile ids of a provider, in id order.
    pub fn provider_profile_ids(&self, provider: &str) -> Vec<String> {
        self.profiles
            .iter()
            .filter(|(_, credential)| credential.provider() == provider)
            .map(|(id, _)| id.clone())
            .collect()
    }
}

/// Now, in milliseconds since the Unix epoch.
pub fn now_ms() -> EpochMs {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| EpochMs::try_from(elapsed.as_millis()).unwrap_or(EpochMs::MAX))
        .unwrap_or(0)
}

/// The id a provider's first profile of a kind gets: `provider:default`.
pub fn default_profile_id(provider: &str) -> String {
    format!("{provider}:default")
}
