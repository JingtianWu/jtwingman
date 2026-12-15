//! Connecting Microsoft Foundry: an API key with the resource endpoint and a deployment, or Entra
//! ID through the Azure CLI, which finds the subscription's resource and its deployments and tests
//! the connection.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use codex_app_server_protocol::ModelProviderConnectField;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderConnectMethod;
use codex_login::accounts::azure_cli;
use codex_login::accounts::azure_cli::AzAccount;
use codex_login::accounts::azure_cli::TokenRequest;
use codex_login::accounts::azure_discovery;
use codex_login::accounts::azure_discovery::FoundryResource;
use codex_model_provider::microsoft_foundry as foundry;
use codex_model_provider::microsoft_foundry::Deployment;
use codex_model_provider_info::registry::registry_provider;
use serde_json::json;
use tracing::warn;

pub(super) const ENTRA_METHOD_ID: &str = "microsoft-foundry-entra";
pub(super) const API_KEY_METHOD_ID: &str = "microsoft-foundry-apikey";
pub(super) const ENTRA_PROFILE_ID: &str = "microsoft-foundry:entra";
pub(super) const API_KEY_PROFILE_ID: &str = "microsoft-foundry:default";
const ENDPOINT_FIELD: &str = "endpoint";
const DEPLOYMENT_FIELD: &str = "deployment";
const MODEL_NAME_FIELD: &str = "modelName";
const SUBSCRIPTION_FIELD: &str = "subscription";
const TENANT_FIELD: &str = "tenant";
const CONNECTION_TEST_TIMEOUT: Duration = Duration::from_secs(15);

fn field(id: &str, label: &str, optional: bool) -> ModelProviderConnectField {
    ModelProviderConnectField {
        id: id.to_string(),
        label: label.to_string(),
        optional,
        secret: false,
    }
}

/// Foundry's ways to connect, with the registry's labels: Entra ID through the Azure CLI,
/// which finds the resource itself, and an API key with the resource and deployment.
pub(super) fn connect_methods() -> Vec<ModelProviderConnectMethod> {
    let registry = registry_provider(foundry::MICROSOFT_FOUNDRY_PROVIDER_ID);
    let described = |id: &str, label: &str| {
        let method = registry.and_then(|entry| entry.connect.iter().find(|method| method.id == id));
        (
            method.map_or_else(|| label.to_string(), |method| method.label.clone()),
            method.and_then(|method| method.hint.clone()),
            method.is_some_and(|method| method.featured),
        )
    };
    let (entra_label, entra_hint, entra_featured) =
        described(ENTRA_METHOD_ID, "Microsoft Foundry (Entra ID / az login)");
    let (key_label, key_hint, key_featured) =
        described(API_KEY_METHOD_ID, "Microsoft Foundry (API key)");
    vec![
        ModelProviderConnectMethod {
            id: ENTRA_METHOD_ID.to_string(),
            kind: ModelProviderConnectKind::Cloud,
            label: entra_label,
            hint: entra_hint,
            featured: entra_featured,
            fields: vec![
                field(ENDPOINT_FIELD, "Endpoint URL", true),
                field(DEPLOYMENT_FIELD, "Deployment name", true),
                field(MODEL_NAME_FIELD, "Model name", true),
                field(SUBSCRIPTION_FIELD, "Azure subscription", true),
                field(TENANT_FIELD, "Azure tenant ID", true),
            ],
        },
        ModelProviderConnectMethod {
            id: API_KEY_METHOD_ID.to_string(),
            kind: ModelProviderConnectKind::ApiKey,
            label: key_label,
            hint: key_hint,
            featured: key_featured,
            fields: vec![
                field(ENDPOINT_FIELD, "Endpoint URL", false),
                field(DEPLOYMENT_FIELD, "Deployment name", false),
                field(MODEL_NAME_FIELD, "Model name", true),
            ],
        },
    ]
}

/// A field's value, trimmed; empty is absent.
fn value<'a>(fields: &'a BTreeMap<String, String>, id: &str) -> Option<&'a str> {
    fields
        .get(id)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
}

/// Rejects a field the method does not ask for.
fn check_fields(fields: &BTreeMap<String, String>, allowed: &[&str]) -> Result<(), String> {
    match fields.keys().find(|id| !allowed.contains(&id.as_str())) {
        Some(id) => Err(format!("`microsoft-foundry` takes no field `{id}`")),
        None => Ok(()),
    }
}

/// The endpoint entered, as the resource's address.
fn endpoint(fields: &BTreeMap<String, String>) -> Result<Option<String>, String> {
    let Some(entered) = value(fields, ENDPOINT_FIELD) else {
        return Ok(None);
    };
    foundry::extract_endpoint(entered)
        .map(Some)
        .ok_or_else(|| "Endpoint URL is invalid: enter an https:// address".to_string())
}

/// A deployment of `model_name`, called through the API its model takes.
fn deployment(name: &str, model_name: Option<&str>) -> Deployment {
    Deployment {
        name: name.to_string(),
        model_name: model_name.map(str::to_string),
        api: Some(foundry::resolve_api(name, model_name, None).to_string()),
    }
}

/// What a Foundry credential keeps, with its deployments.
fn credential_metadata(
    auth_method: &str,
    endpoint: &str,
    selected: &Deployment,
    deployments: &[Deployment],
    subscription: Option<&AzAccount>,
    tenant_id: Option<&str>,
) -> BTreeMap<String, String> {
    let mut metadata = BTreeMap::from([
        (
            foundry::AUTH_METHOD_METADATA.to_string(),
            auth_method.to_string(),
        ),
        (foundry::ENDPOINT_METADATA.to_string(), endpoint.to_string()),
        (
            foundry::MODEL_ID_METADATA.to_string(),
            selected.name.clone(),
        ),
        (
            "api".to_string(),
            selected
                .api
                .clone()
                .unwrap_or_else(|| foundry::CHAT_COMPLETIONS_API.to_string()),
        ),
        (
            "modelName".to_string(),
            foundry::model_name(&selected.name, selected.model_name.as_deref()).to_string(),
        ),
        (
            foundry::DEPLOYMENTS_METADATA.to_string(),
            json!(deployments).to_string(),
        ),
    ]);
    if let Some(subscription) = subscription {
        metadata.insert(
            foundry::SUBSCRIPTION_METADATA.to_string(),
            subscription.id.clone(),
        );
        metadata.insert("subscriptionName".to_string(), subscription.name.clone());
    }
    if let Some(tenant_id) = tenant_id {
        metadata.insert(foundry::TENANT_METADATA.to_string(), tenant_id.to_string());
    }
    metadata
}

/// What an API key keeps: the endpoint and deployment entered, the API resolved from the model
/// name.
pub(super) fn key_metadata(
    fields: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    check_fields(
        fields,
        &[ENDPOINT_FIELD, DEPLOYMENT_FIELD, MODEL_NAME_FIELD],
    )?;
    let endpoint = endpoint(fields)?.ok_or_else(|| "Endpoint URL is required".to_string())?;
    let name =
        value(fields, DEPLOYMENT_FIELD).ok_or_else(|| "Deployment name is required".to_string())?;
    let model_name = value(fields, MODEL_NAME_FIELD);
    if foundry::requires_entra_id_claude_auth(foundry::model_name(name, model_name)) {
        return Err("Claude Mythos deployments require Microsoft Entra ID auth; choose Entra ID auth or use a Claude model that supports API-key auth.".to_string());
    }
    let selected = deployment(name, model_name);
    Ok(credential_metadata(
        "api-key",
        &endpoint,
        &selected,
        std::slice::from_ref(&selected),
        /*subscription*/ None,
        /*tenant_id*/ None,
    ))
}

/// What an Entra ID connection was asked for.
#[derive(Debug, Clone, Default)]
pub(super) struct EntraRequest {
    endpoint: Option<String>,
    deployment: Option<String>,
    model_name: Option<String>,
    subscription: Option<String>,
    pub(super) tenant: Option<String>,
}

impl EntraRequest {
    pub(super) fn parse(fields: &BTreeMap<String, String>) -> Result<Self, String> {
        check_fields(
            fields,
            &[
                ENDPOINT_FIELD,
                DEPLOYMENT_FIELD,
                MODEL_NAME_FIELD,
                SUBSCRIPTION_FIELD,
                TENANT_FIELD,
            ],
        )?;
        let tenant = value(fields, TENANT_FIELD).map(str::to_string);
        if let Some(tenant) = &tenant
            && !is_tenant_identifier(tenant)
        {
            return Err("Enter a valid tenant ID or tenant domain".to_string());
        }
        Ok(Self {
            endpoint: endpoint(fields)?,
            deployment: value(fields, DEPLOYMENT_FIELD).map(str::to_string),
            model_name: value(fields, MODEL_NAME_FIELD).map(str::to_string),
            subscription: value(fields, SUBSCRIPTION_FIELD).map(str::to_string),
            tenant,
        })
    }
}

/// A tenant's id or domain.
fn is_tenant_identifier(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    let uuid = groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|group| group.chars().all(|ch| ch.is_ascii_hexdigit()));
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    let labels: Vec<&str> = value.split('.').collect();
    uuid || (labels.len() >= 2 && labels.iter().all(|part| label(part)))
}

/// The subscription to use: the one entered, else az's default, else the only one.
fn choose_subscription<'a>(
    subscriptions: &'a [AzAccount],
    entered: Option<&str>,
) -> io::Result<Option<&'a AzAccount>> {
    if let Some(entered) = entered {
        return subscriptions
            .iter()
            .find(|subscription| {
                subscription.id.eq_ignore_ascii_case(entered)
                    || subscription.name.eq_ignore_ascii_case(entered)
            })
            .map(Some)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "Azure subscription not found: {entered}. Enabled subscriptions: {}",
                    subscriptions
                        .iter()
                        .map(|subscription| format!("{} ({})", subscription.name, subscription.id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            });
    }
    Ok(subscriptions
        .iter()
        .find(|subscription| subscription.is_default)
        .or_else(|| (subscriptions.len() == 1).then(|| &subscriptions[0]))
        .or_else(|| subscriptions.first()))
}

/// The resource to use: the one at the endpoint entered, else the only one.
fn choose_resource<'a>(
    resources: &'a [FoundryResource],
    endpoint: Option<&str>,
    subscription: &AzAccount,
) -> io::Result<Option<&'a FoundryResource>> {
    if let Some(endpoint) = endpoint {
        let wanted = foundry::normalize_endpoint(endpoint);
        return Ok(resources
            .iter()
            .find(|resource| foundry::normalize_endpoint(&resource.endpoint) == wanted));
    }
    match resources {
        [] => Err(io::Error::other(format!(
            "No Azure AI Foundry or Azure OpenAI resources were found in subscription {} ({}).\nCreate one in Azure AI Foundry or Azure Portal, then connect again.\nAzure AI Foundry: https://ai.azure.com\nAzure OpenAI docs: https://learn.microsoft.com/azure/ai-foundry/openai/how-to/create-resource",
            subscription.name, subscription.id
        ))),
        [only] => Ok(Some(only)),
        several => Err(io::Error::other(format!(
            "Several Foundry resources are in subscription {}: {}. Enter the endpoint of the one to use.",
            subscription.name,
            several
                .iter()
                .map(|resource| format!("{} ({})", resource.account_name, resource.endpoint))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// The resource and deployments an Entra ID connection uses; returns the credential's metadata.
pub(super) async fn discover(request: &EntraRequest) -> io::Result<BTreeMap<String, String>> {
    let account = azure_cli::logged_in_account().await;
    let subscriptions = azure_cli::list_subscriptions().await;
    let subscription = choose_subscription(&subscriptions, request.subscription.as_deref())?;
    let tenant_id = request
        .tenant
        .clone()
        .or_else(|| subscription.and_then(|subscription| subscription.tenant_id.clone()))
        .or_else(|| account.and_then(|account| account.tenant_id));
    if subscription.is_none() && tenant_id.is_none() {
        return Err(io::Error::other(
            "No enabled Azure subscriptions were found. Enter your Azure tenant ID to continue with tenant-scoped Entra ID auth.",
        ));
    }
    let resource = match subscription {
        Some(subscription) => {
            let resources = azure_discovery::list_foundry_resources(Some(&subscription.id)).await;
            choose_resource(&resources, request.endpoint.as_deref(), subscription)?.cloned()
        }
        None => None,
    };
    let (endpoint, selected, deployments) = match &resource {
        Some(resource) => {
            let found = azure_discovery::list_resource_deployments(
                resource,
                subscription.map(|subscription| subscription.id.as_str()),
            )
            .await;
            if found.is_empty() {
                return Err(io::Error::other(format!(
                    "No model deployments were found in {}.\nDeploy a model in Microsoft Foundry or Azure OpenAI, then connect again.",
                    resource.account_name
                )));
            }
            let deployments: Vec<Deployment> = found
                .iter()
                .map(|found| deployment(&found.name, found.model_name.as_deref()))
                .collect();
            let selected = match request.deployment.as_deref() {
                Some(name) => deployments
                    .iter()
                    .find(|deployment| deployment.name == name)
                    .cloned()
                    .ok_or_else(|| {
                        io::Error::other(format!(
                            "{} has no deployment {name}. Its deployments: {}",
                            resource.account_name,
                            found
                                .iter()
                                .map(|found| found.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                    })?,
                None => deployments[0].clone(),
            };
            (resource.endpoint.clone(), selected, deployments)
        }
        // Without a resource to discover, the endpoint and deployment entered.
        None => {
            let (Some(endpoint), Some(name)) = (&request.endpoint, &request.deployment) else {
                return Err(io::Error::other(
                    "Enter the Foundry endpoint URL and deployment name: JT found no resource to use.",
                ));
            };
            let selected = deployment(name, request.model_name.as_deref());
            (endpoint.clone(), selected.clone(), vec![selected])
        }
    };
    test_connection(
        &endpoint,
        &selected,
        subscription.map(|subscription| subscription.id.as_str()),
        tenant_id.as_deref(),
    )
    .await;
    Ok(credential_metadata(
        "entra-id",
        &endpoint,
        &selected,
        &deployments,
        subscription,
        tenant_id.as_deref(),
    ))
}

/// A one-token request to the deployment; a failure is only reported, and the connection kept.
async fn test_connection(
    endpoint: &str,
    selected: &Deployment,
    subscription_id: Option<&str>,
    tenant_id: Option<&str>,
) {
    let name = foundry::model_name(&selected.name, selected.model_name.as_deref());
    if foundry::is_mai_image_model(name) {
        return;
    }
    let api = selected
        .api
        .as_deref()
        .unwrap_or(foundry::CHAT_COMPLETIONS_API);
    let anthropic = api == foundry::ANTHROPIC_MESSAGES_API;
    let token = match azure_cli::access_token(&TokenRequest {
        scope: anthropic.then(|| azure_cli::FOUNDRY_ANTHROPIC_SCOPE.to_string()),
        subscription_id: subscription_id.map(str::to_string),
        tenant_id: tenant_id.map(str::to_string),
    })
    .await
    {
        Ok(token) => token,
        Err(error) => {
            warn!("Foundry connection test failed: {error}");
            return;
        }
    };
    let base = foundry::base_url(endpoint, api);
    let (url, mut body) = match api {
        foundry::RESPONSES_API => (
            format!("{base}/responses"),
            json!({ "model": selected.name, "input": "hi", "max_output_tokens": 16 }),
        ),
        foundry::ANTHROPIC_MESSAGES_API => (
            format!("{base}/v1/messages"),
            json!({ "model": selected.name, "messages": [{ "role": "user", "content": "hi" }], "max_tokens": 1 }),
        ),
        _ => (
            format!("{base}/chat/completions"),
            json!({ "model": selected.name, "messages": [{ "role": "user", "content": "hi" }], "max_tokens": 1 }),
        ),
    };
    if anthropic && foundry::requires_mandatory_adaptive_claude_thinking(name) {
        body["thinking"] = json!({ "type": "adaptive" });
    }
    let mut request = codex_login::default_client::create_client()
        .post(&url)
        .timeout(CONNECTION_TEST_TIMEOUT)
        .header("Authorization", format!("Bearer {token}"))
        .json(&body);
    if anthropic {
        request = request.header("anthropic-version", "2023-06-01");
    }
    match request.send().await {
        Ok(response) if response.status().is_success() => {}
        Ok(response) if response.status().as_u16() == 400 => warn!(
            "Foundry endpoint is reachable but returned 400 Bad Request - check the deployment name and API version."
        ),
        Ok(response) => warn!(
            "Foundry connection test returned {}; the connection is kept.",
            response.status()
        ),
        Err(error) => warn!("Foundry connection test failed: {error}; the connection is kept."),
    }
}

/// Keeps a Foundry credential and puts it first among the provider's.
pub(super) fn store_profile(
    store: &codex_login::profiles::ProfileStore,
    profile_id: &str,
    key: &str,
    metadata: BTreeMap<String, String>,
) -> io::Result<()> {
    super::connect::store_first(
        store,
        foundry::MICROSOFT_FOUNDRY_PROVIDER_ID,
        profile_id,
        key,
        metadata,
    )
}

/// A login failure that needs the tenant named, with the tenants az suggested.
fn with_tenant_hint(error: io::Error, request: &EntraRequest) -> io::Error {
    let message = error.to_string();
    if request.tenant.is_some() || !azure_discovery::is_tenant_error(&message) {
        return error;
    }
    let suggestions = azure_discovery::tenant_suggestions(&message);
    let suggested = if suggestions.is_empty() {
        String::new()
    } else {
        format!(" Suggested tenants: {}.", suggestions.join(", "))
    };
    io::Error::other(format!(
        "Azure login needs a tenant-scoped retry. This often happens when your tenant requires MFA or your account has no Azure subscriptions. Enter your Azure tenant ID and connect again.{suggested}"
    ))
}

impl super::AccountRequestProcessor {
    /// Connects Foundry through the Azure CLI: its login, else a device-code login whose code
    /// the response carries; the resource is then found and the credential kept, and
    /// `account/login/completed` reports the end.
    pub(super) async fn connect_cloud(
        &self,
        provider: &str,
        connect_method: Option<&str>,
        fields: &BTreeMap<String, String>,
    ) -> Result<super::LoginAccountResponse, super::JSONRPCErrorError> {
        let credential_provider = self.credential_provider(provider).await?;
        if super::bedrock::is_bedrock(&credential_provider) {
            return self
                .connect_aws_sign_in(&credential_provider, connect_method, fields)
                .await;
        }
        if credential_provider != foundry::MICROSOFT_FOUNDRY_PROVIDER_ID
            || connect_method.is_some_and(|id| id != ENTRA_METHOD_ID)
        {
            return Err(super::invalid_request(format!(
                "`{provider}` cannot connect with a cloud sign-in"
            )));
        }
        let request = EntraRequest::parse(fields).map_err(super::invalid_request)?;
        if !azure_cli::is_installed().await {
            return Err(super::invalid_request(
                "Azure CLI (az) is not installed.
Install it from https://learn.microsoft.com/cli/azure/install-azure-cli",
            ));
        }
        // az's own login serves unless another tenant is entered.
        let account = azure_cli::logged_in_account().await;
        let needs_login = match (&account, &request.tenant) {
            (None, _) => true,
            (Some(account), Some(tenant)) => account
                .tenant_id
                .as_deref()
                .is_none_or(|own| !own.eq_ignore_ascii_case(tenant)),
            (Some(_), None) => false,
        };
        let device_login = if needs_login {
            Some(
                azure_discovery::start_device_login(request.tenant.as_deref())
                    .await
                    .map_err(|error| {
                        super::invalid_request(with_tenant_hint(error, &request).to_string())
                    })?,
            )
        } else {
            None
        };
        let cancel = std::sync::Arc::new(tokio::sync::Notify::new());
        let login_id = self
            .begin_sign_in(&credential_provider, std::sync::Arc::clone(&cancel))
            .await;
        let response = super::LoginAccountResponse::Cloud {
            login_id: login_id.to_string(),
            verification_url: device_login
                .as_ref()
                .map(|login| login.verification_url.clone()),
            user_code: device_login.as_ref().map(|login| login.user_code.clone()),
        };
        let processor = self.clone();
        let store = self.auth_manager.profiles().clone();
        tokio::spawn(async move {
            let connect = async {
                if let Some(login) = device_login {
                    login
                        .wait()
                        .await
                        .map_err(|error| with_tenant_hint(error, &request))?;
                }
                let metadata = discover(&request).await?;
                store_profile(&store, ENTRA_PROFILE_ID, foundry::ENTRA_ID_KEY, metadata)
            };
            let result = tokio::select! {
                () = cancel.notified() => Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Sign-in was cancelled",
                )),
                result = connect => result,
            };
            processor
                .finish_sign_in(login_id, &credential_provider, result)
                .await;
        });
        Ok(response)
    }
}

#[cfg(test)]
#[path = "foundry_tests.rs"]
mod tests;
