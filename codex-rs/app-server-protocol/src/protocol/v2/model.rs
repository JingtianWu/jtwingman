use super::shared::v2_enum_from_core;
use crate::JsonSchema;
use crate::TS;
use codex_protocol::openai_models::InputModality;
use codex_protocol::openai_models::ModelAvailabilityNux as CoreModelAvailabilityNux;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openai_models::default_input_modalities;
use codex_protocol::protocol::ModelRerouteReason as CoreModelRerouteReason;
use codex_protocol::protocol::MultiAgentVersion as CoreMultiAgentVersion;
use serde::Deserialize;
use serde::Serialize;

v2_enum_from_core!(
    pub enum ModelRerouteReason from CoreModelRerouteReason {
        HighRiskCyberActivity
    }
);

v2_enum_from_core!(
    /// Multi-agent runtime supported by a model.
    pub enum MultiAgentVersion from CoreMultiAgentVersion {
        Disabled,
        V1,
        V2
    }
);

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderCapabilitiesReadParams {}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderCapabilitiesReadResponse {
    pub namespace_tools: bool,
    pub web_search: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderListParams {}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderListResponse {
    /// Every configured provider, built-in ones first, then the user's by id.
    pub data: Vec<ModelProviderSummary>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderSummary {
    /// The provider's id, as `model_provider` names it in the settings.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// The ways JT can connect to it, the common ones first; empty when its token comes from a
    /// command in the settings.
    pub connect_methods: Vec<ModelProviderConnectMethod>,
    /// The credentials JT keeps for it, in the order requests try them (another provider's
    /// for a provider that takes that provider's credentials).
    pub credentials: Vec<ModelProviderCredential>,
    /// Whether its token comes from a command in the settings rather than stored credentials.
    pub uses_command: bool,
    /// What its realtime voice offers, for a provider that serves realtime models.
    pub voice: Option<ModelProviderVoice>,
}

/// A provider's realtime voice: its models and each model's voices.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderVoice {
    pub models: Vec<String>,
    /// The model voice uses when the settings name none.
    pub default_model: String,
    /// Each model's voices, its default first.
    pub voices_by_model: std::collections::BTreeMap<String, Vec<String>>,
}

/// One way to connect to a provider.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderConnectMethod {
    pub id: String,
    pub kind: ModelProviderConnectKind,
    pub label: String,
    pub hint: Option<String>,
    /// One of the common ways, shown first; the rest go under other ways to connect.
    pub featured: bool,
    /// What else the user enters, sent as the `apiKey` or `cloud` login's `fields`
    /// (Cloudflare AI Gateway's account and gateway IDs, a Foundry endpoint).
    pub fields: Vec<ModelProviderConnectField>,
}

/// A value the user enters with a provider's API key.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderConnectField {
    pub id: String,
    pub label: String,
    /// The value may be left out.
    pub optional: bool,
    /// The value is a secret, such as a session token: entered masked and never shown again.
    pub secret: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/", rename_all = "camelCase")]
pub enum ModelProviderConnectKind {
    /// Enter an API key (`account/login/start` with `apiKey`).
    ApiKey,
    /// Sign in to the provider's account in the browser (`account/login/start` with
    /// `signIn`).
    SignIn,
    /// Sign in with a code entered on another device (`account/login/start` with
    /// `deviceCode`).
    DeviceCode,
    /// Paste a token (`account/login/start` with `token`).
    Token,
    /// Set up a model that runs on this machine (`account/login/start` with `local`).
    Local,
    /// Use this machine's cloud sign-in, such as the Azure CLI's (`account/login/start` with
    /// `cloud`).
    Cloud,
}

/// A credential JT keeps for a provider.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderCredential {
    pub profile_id: String,
    pub kind: ModelProviderCredentialKind,
    /// The account's email or name, when the credential names one.
    pub label: Option<String>,
    /// For a provider whose endpoint depends on the plan or region (Qwen's Coding Plan or
    /// pay-as-you-go, for China or Global), the one this credential uses.
    pub endpoint: Option<ModelProviderCredentialEndpoint>,
    pub state: ModelProviderCredentialState,
    /// Until when a cooling-down or disabled credential is skipped, in Unix seconds.
    #[ts(type = "number | null")]
    pub unusable_until: Option<i64>,
}

/// The plan and region a credential is for, by the way to connect that names its endpoint.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelProviderCredentialEndpoint {
    /// That way's label, such as "Coding Plan API Key for China (subscription)".
    pub label: String,
    /// The credential was saved through that way. Otherwise it names no endpoint, and the
    /// provider's own, this one, is used.
    pub chosen: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/", rename_all = "camelCase")]
pub enum ModelProviderCredentialKind {
    ApiKey,
    Token,
    #[serde(rename = "oauth")]
    #[ts(rename = "oauth")]
    OAuth,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/", rename_all = "camelCase")]
pub enum ModelProviderCredentialState {
    Ready,
    /// Skipped for a while after a failure, then tried again.
    CoolingDown,
    /// Skipped for a longer while after a billing or permanent sign-in failure.
    Disabled,
    /// A token past its expiry.
    Expired,
    /// A sign-in JT no longer uses; an API key takes its place.
    Unsupported,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelListParams {
    /// Opaque pagination cursor returned by a previous call.
    #[ts(optional = nullable)]
    pub cursor: Option<String>,
    /// Optional page size; defaults to a reasonable server-side value.
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
    /// When true, include models that are hidden from the default picker list.
    #[ts(optional = nullable)]
    pub include_hidden: Option<bool>,
    /// The provider whose models to list; JT's current reasoning provider when omitted.
    #[ts(optional = nullable)]
    pub provider: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelAvailabilityNux {
    pub message: String,
}

impl From<CoreModelAvailabilityNux> for ModelAvailabilityNux {
    fn from(value: CoreModelAvailabilityNux) -> Self {
        Self {
            message: value.message,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelServiceTier {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct Model {
    pub id: String,
    pub model: String,
    pub upgrade: Option<String>,
    pub upgrade_info: Option<ModelUpgradeInfo>,
    pub availability_nux: Option<ModelAvailabilityNux>,
    pub display_name: String,
    pub description: String,
    #[serde(default)]
    pub model_specialty: Option<String>,
    pub hidden: bool,
    pub supported_reasoning_efforts: Vec<ReasoningEffortOption>,
    pub default_reasoning_effort: ReasoningEffort,
    #[serde(default = "default_input_modalities")]
    pub input_modalities: Vec<InputModality>,
    #[serde(default)]
    pub supports_personality: bool,
    /// Multi-agent runtime declared by this model, when available.
    pub multi_agent_version: Option<MultiAgentVersion>,
    /// Deprecated: use `serviceTiers` instead.
    #[serde(default)]
    pub additional_speed_tiers: Vec<String>,
    #[serde(default)]
    pub service_tiers: Vec<ModelServiceTier>,
    /// Catalog default service tier id for this model, when one is configured.
    #[serde(default)]
    pub default_service_tier: Option<String>,
    // Only one model should be marked as default.
    pub is_default: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelUpgradeInfo {
    pub model: String,
    pub upgrade_copy: Option<String>,
    pub model_link: Option<String>,
    pub migration_markdown: Option<String>,
    /// Informational Unix timestamp for this upgrade's scheduled retirement, if known.
    #[ts(type = "number | null")]
    pub retirement_at: Option<i64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ReasoningEffortOption {
    pub reasoning_effort: ReasoningEffort,
    pub description: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelListResponse {
    pub data: Vec<Model>,
    /// Opaque cursor to pass to the next call to continue after the last item.
    /// If None, there are no more items to return.
    pub next_cursor: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct ModelReroutedNotification {
    pub thread_id: String,
    pub turn_id: String,
    pub from_model: String,
    pub to_model: String,
    pub reason: ModelRerouteReason,
}
