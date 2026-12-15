//! The ways a user connects to a provider (`modelProvider/list` `connectMethods`), and what a key
//! entered through one keeps with it: a regional or plan key's endpoint, and the values a provider
//! asks for with its key (Cloudflare AI Gateway's account and gateway IDs).

use std::collections::BTreeMap;

use codex_app_server_protocol::ModelProviderConnectField;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderConnectMethod;
use codex_app_server_protocol::ModelProviderCredentialEndpoint;
use codex_login::accounts;
use codex_login::profiles::ProfileCredential;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::registry::registry_provider;

/// Which endpoint a stored credential of a provider with several (its plans or regions) uses,
/// by the way to connect that names it: a key saved through such a way keeps that endpoint; a
/// token, or a key saved without one, uses the provider's own and has none chosen. A sign-in
/// keeps the endpoint its provider returned. `None` for a provider with one endpoint or an
/// endpoint no way names.
pub(super) fn credential_endpoint(
    info: &ModelProviderInfo,
    credential: &ProfileCredential,
) -> Option<ModelProviderCredentialEndpoint> {
    let entry = registry_provider(info.credential_provider())?;
    let mut endpoints: Vec<&str> = entry
        .method_base_urls
        .values()
        .map(String::as_str)
        .collect();
    endpoints.extend(entry.base_url.as_deref());
    endpoints.sort_unstable();
    endpoints.dedup();
    if endpoints.len() < 2 {
        return None;
    }
    let stored_base_url = match credential {
        ProfileCredential::ApiKey { metadata, .. } => metadata
            .get(codex_login::KEY_BASE_URL_METADATA)
            .map(String::as_str),
        ProfileCredential::Token { .. } | ProfileCredential::OAuth { .. } => None,
    };
    let base_url = stored_base_url.or(info.base_url.as_deref())?;
    let chosen = stored_base_url.is_some();
    let method = entry
        .method_base_urls
        .iter()
        .find(|(_, url)| url.as_str() == base_url)
        .map(|(method, _)| method.as_str());
    let label = entry
        .connect
        .iter()
        .find(|connect| Some(connect.method.as_str()) == method)
        .or_else(|| {
            // A plain key method without an override uses the provider's own endpoint.
            entry.connect.iter().find(|connect| {
                entry.base_url.as_deref() == Some(base_url)
                    && connect.is_api_key()
                    && !entry.method_base_urls.contains_key(&connect.method)
            })
        })?
        .label
        .clone();
    Some(ModelProviderCredentialEndpoint { label, chosen })
}

/// What a key entered through connect method `connect_method` (the plain key when `None`)
/// keeps with it: the endpoint a regional or plan key is for, and the values the provider asks
/// for with its key, with the endpoint they name. An error names what is wrong.
pub(super) fn key_metadata(
    provider: &str,
    credential_provider: &str,
    connect_method: Option<&str>,
    fields: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    // A Mantle key is a Bedrock API key or the secret of AWS access keys.
    if super::bedrock::is_bedrock(credential_provider) {
        return super::bedrock::key_metadata(credential_provider, connect_method, fields);
    }
    // A Foundry key names its resource and deployment.
    if credential_provider == codex_model_provider::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID
    {
        if let Some(id) = connect_method.filter(|id| *id != super::foundry::API_KEY_METHOD_ID) {
            return Err(format!("`{provider}` has no key method `{id}`"));
        }
        return super::foundry::key_metadata(fields);
    }
    let entry = registry_provider(credential_provider);
    let mut metadata = BTreeMap::new();
    if let Some(id) = connect_method {
        if !connect_methods(credential_provider)
            .iter()
            .any(|method| method.id == id && method.kind == ModelProviderConnectKind::ApiKey)
        {
            return Err(format!("`{provider}` has no key method `{id}`"));
        }
        let base_url = entry.and_then(|entry| {
            let method = entry.connect.iter().find(|method| method.id == id)?;
            entry.method_base_urls.get(&method.method)
        });
        if let Some(base_url) = base_url {
            metadata.insert(
                codex_login::KEY_BASE_URL_METADATA.to_string(),
                base_url.clone(),
            );
        }
    }
    let declared = entry
        .map(|entry| entry.key_fields.as_slice())
        .unwrap_or_default();
    if let Some(id) = fields
        .keys()
        .find(|id| !declared.iter().any(|field| &field.id == *id))
    {
        return Err(format!("`{provider}` takes no key field `{id}`"));
    }
    if declared.is_empty() {
        return Ok(metadata);
    }
    let mut base_url = entry.and_then(|entry| entry.key_base_url.clone());
    for field in declared {
        let value = fields
            .get(&field.id)
            .map(|value| value.trim())
            .unwrap_or_default();
        if value.is_empty() {
            return Err(format!("{} is required", field.label));
        }
        // The value becomes a segment of the key's endpoint.
        if matches!(value, "." | "..")
            || !value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!(
                "{} may hold only letters, digits, `-`, `_` and `.`",
                field.label
            ));
        }
        base_url = base_url.map(|url| url.replace(&format!("{{{}}}", field.id), value));
        metadata.insert(field.id.clone(), value.to_string());
    }
    if let Some(base_url) = base_url {
        metadata.insert(codex_login::KEY_BASE_URL_METADATA.to_string(), base_url);
    }
    Ok(metadata)
}

/// The Z.AI endpoint a key answers on: any of them for the plain key, else the chosen one's; `None`
/// keeps the method's endpoint, or the default.
pub(super) async fn zai_endpoint(api_key: &str, connect_method: Option<&str>) -> Option<String> {
    let endpoint = match connect_method {
        Some(id) => {
            let entry = registry_provider(accounts::zai::ZAI_PROVIDER_ID)?;
            let method = entry.connect.iter().find(|method| method.id == id)?;
            (!method.is_api_key()).then(|| method.method.clone())
        }
        None => None,
    };
    accounts::zai::detect_endpoint(
        api_key,
        endpoint.as_deref(),
        super::sign_in::issuer_override().as_deref(),
    )
    .await
    .map(|detected| detected.base_url)
}

/// The ways JT connects to a provider whose credentials it stores, the common ones first: its
/// registry entry's, or an API key for a provider the registry does not offer one for.
pub(super) fn connect_methods(credential_provider: &str) -> Vec<ModelProviderConnectMethod> {
    let mut methods: Vec<_> = registry_provider(credential_provider)
        .map(|provider| {
            provider
                .connect
                .iter()
                .filter_map(|method| {
                    let regional_key = provider.method_base_urls.contains_key(&method.method)
                        && accounts::sign_in_kind(credential_provider, &method.method).is_none();
                    let kind = if method.is_api_key() || regional_key {
                        ModelProviderConnectKind::ApiKey
                    } else if method.method == "local"
                        && credential_provider == codex_apple_fm::APPLE_FM_PROVIDER_ID
                    {
                        // The provider list also probes the model before offering setup.
                        if !codex_apple_fm::native::available_here() {
                            return None;
                        }
                        ModelProviderConnectKind::Local
                    } else {
                        match accounts::sign_in_kind(credential_provider, &method.method)? {
                            accounts::SignInKind::Browser => ModelProviderConnectKind::SignIn,
                            accounts::SignInKind::DeviceCode => {
                                ModelProviderConnectKind::DeviceCode
                            }
                        }
                    };
                    Some((method, kind))
                })
                .collect()
        })
        .unwrap_or_default();
    // Stable, so the rest keep the registry's order.
    methods
        .sort_by_key(|(method, _)| (!method.featured, method.featured.then_some(method.priority)));
    let key_fields: Vec<ModelProviderConnectField> = registry_provider(credential_provider)
        .map(|provider| {
            provider
                .key_fields
                .iter()
                .map(|field| ModelProviderConnectField {
                    id: field.id.clone(),
                    label: field.label.clone(),
                    optional: false,
                    // The registry's key fields name an account or gateway, not a secret.
                    secret: false,
                })
                .collect()
        })
        .unwrap_or_default();
    let methods: Vec<_> = methods
        .into_iter()
        .map(|(method, kind)| ModelProviderConnectMethod {
            id: method.id.clone(),
            kind,
            label: method.label.clone(),
            hint: method.hint.clone(),
            featured: method.featured,
            fields: if kind == ModelProviderConnectKind::ApiKey {
                key_fields.clone()
            } else {
                Vec::new()
            },
        })
        .collect();
    // The on-device model and Claude on Vertex take their credentials from the machine (the
    // helper, Google Cloud's application default credentials), not a key.
    if credential_provider == codex_apple_fm::APPLE_FM_PROVIDER_ID
        || credential_provider == codex_model_provider::ANTHROPIC_VERTEX_PROVIDER_ID
    {
        return methods;
    }
    // A Foundry connection names the resource and its deployments with the credential; a bare
    // key or token cannot.
    if credential_provider == codex_model_provider::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID
    {
        return super::foundry::connect_methods();
    }
    if super::bedrock::is_bedrock(credential_provider) {
        return super::bedrock::connect_methods();
    }
    let mut methods = if methods.is_empty() {
        vec![ModelProviderConnectMethod {
            id: "api-key".to_string(),
            kind: ModelProviderConnectKind::ApiKey,
            label: "API key".to_string(),
            hint: None,
            // Only the choices the registry marks are featured, and custom providers.
            featured: registry_provider(credential_provider).is_none(),
            fields: key_fields,
        }]
    } else {
        methods
    };
    // Anthropic takes API keys only: its account tokens are for its own apps.
    if credential_provider == codex_model_provider_info::ANTHROPIC_PROVIDER_ID {
        return methods;
    }
    // Any other provider takes a pasted token, among the other ways.
    methods.push(ModelProviderConnectMethod {
        id: super::token::PASTE_TOKEN_METHOD_ID.to_string(),
        kind: ModelProviderConnectKind::Token,
        label: "Paste a token".to_string(),
        hint: Some("A token for this provider, kept until it expires".to_string()),
        featured: false,
        fields: Vec::new(),
    });
    methods
}

/// The profile a key entered through `connect_method` is kept as, for a provider whose ways
/// to connect each keep their own (Foundry, Mantle); `None` keeps the provider's default.
pub(super) fn key_profile_id(
    credential_provider: &str,
    connect_method: Option<&str>,
) -> Option<String> {
    if credential_provider == codex_model_provider::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID
    {
        return Some(super::foundry::API_KEY_PROFILE_ID.to_string());
    }
    if super::bedrock::is_bedrock(credential_provider) {
        return Some(super::bedrock::profile_id(
            credential_provider,
            connect_method,
        ));
    }
    None
}

/// Keeps `provider`'s credential and puts it first among its profiles.
pub(super) fn store_first(
    store: &codex_login::profiles::ProfileStore,
    provider: &str,
    profile_id: &str,
    key: &str,
    metadata: BTreeMap<String, String>,
) -> std::io::Result<()> {
    store
        .update(|profiles| {
            profiles.upsert(
                profile_id,
                codex_login::profiles::ProfileCredential::ApiKey {
                    provider: provider.to_string(),
                    key: key.to_string(),
                    email: None,
                    display_name: None,
                    metadata,
                },
            );
            let mut order = vec![profile_id.to_string()];
            order.extend(profiles.provider_profile_ids(provider));
            profiles.set_order(provider, order);
            ((), true)
        })
        .map_err(std::io::Error::other)
}
