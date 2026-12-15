use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use codex_login::AuthManager;
use codex_login::profiles::ProfileCredential;
use codex_model_provider_info::built_in_model_providers;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::microsoft_foundry::AUTH_METHOD_METADATA;
use crate::microsoft_foundry::DEPLOYMENTS_METADATA;
use crate::microsoft_foundry::ENDPOINT_METADATA;
use crate::microsoft_foundry::MICROSOFT_FOUNDRY_PROVIDER_ID;
use crate::microsoft_foundry::MODEL_ID_METADATA;
use crate::microsoft_foundry_models::FoundryModelsEndpoint;

/// JT's credential store holding one Foundry profile.
async fn foundry_auth(
    key: &str,
    metadata: &[(&str, &str)],
) -> (tempfile::TempDir, Arc<AuthManager>) {
    let folder = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
    let manager = Arc::new(AuthManager::new(folder.path().to_path_buf(), false));
    manager
        .profiles()
        .upsert(
            "microsoft-foundry:default",
            ProfileCredential::ApiKey {
                provider: MICROSOFT_FOUNDRY_PROVIDER_ID.to_string(),
                key: key.to_string(),
                email: None,
                display_name: None,
                metadata: metadata
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect::<BTreeMap<_, _>>(),
            },
        )
        .unwrap_or_else(|error| panic!("{error}"));
    (folder, manager)
}

fn headers(header: &FoundryAuthHeader) -> serde_json::Value {
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer other"));
    headers.insert("x-api-key", HeaderValue::from_static("other"));
    header.apply(&mut headers);
    json!(
        headers
            .iter()
            .map(|(name, value)| (
                name.to_string(),
                value.to_str().unwrap_or_default().to_string()
            ))
            .collect::<BTreeMap<_, _>>()
    )
}

#[tokio::test]
async fn a_key_goes_in_azures_header_and_claudes() {
    let (_folder, manager) = foundry_auth("azure-key", &[]).await;
    let auth = manager.auth_for(MICROSOFT_FOUNDRY_PROVIDER_ID).await;
    let openai = foundry_auth_header(auth.as_ref(), /*anthropic*/ false)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(headers(&openai), json!({ "api-key": "azure-key" }));
    let claude = foundry_auth_header(auth.as_ref(), /*anthropic*/ true)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(headers(&claude), json!({ "x-api-key": "azure-key" }));
    assert!(foundry_auth_header(None, false).await.is_err());
}

#[tokio::test]
async fn entra_id_takes_the_azure_clis_token_for_the_api_and_account() {
    let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
    let script = dir.path().join("az");
    // The token names the arguments az was given.
    std::fs::write(
        &script,
        "#!/bin/sh\nargs=$(echo \"$*\" | tr ' ' '_')\nprintf '{\"accessToken\":\"%s\",\"expires_on\":%s}' \"$args\" $(( $(date +%s) + 3600 ))\n",
    )
    .unwrap_or_else(|error| panic!("{error}"));
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|error| panic!("{error}"));
    let (_folder, manager) = foundry_auth(
        crate::microsoft_foundry::ENTRA_ID_KEY,
        &[
            (AUTH_METHOD_METADATA, "entra-id"),
            (SUBSCRIPTION_METADATA, "sub-entra-test"),
            (TENANT_METADATA, "tenant"),
        ],
    )
    .await;
    let auth = manager.auth_for(MICROSOFT_FOUNDRY_PROVIDER_ID).await;
    // SAFETY: no other test in this crate reads the variable.
    unsafe { std::env::set_var("CODEX_AZURE_CLI", &script) };
    let openai = foundry_auth_header(auth.as_ref(), /*anthropic*/ false).await;
    let claude = foundry_auth_header(auth.as_ref(), /*anthropic*/ true).await;
    unsafe { std::env::remove_var("CODEX_AZURE_CLI") };
    let openai = openai.unwrap_or_else(|error| panic!("{error}"));
    let claude = claude.unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        headers(&openai),
        json!({ "authorization": "Bearer account_get-access-token_--resource_https://cognitiveservices.azure.com_--output_json_--subscription_sub-entra-test" })
    );
    assert_eq!(
        headers(&claude),
        json!({ "authorization": "Bearer account_get-access-token_--scope_https://ai.azure.com/.default_--output_json_--subscription_sub-entra-test" })
    );
}

#[tokio::test]
async fn the_models_are_the_connections_deployments_with_the_chosen_one_first() {
    let deployments = json!([
        { "name": "chat", "modelName": "Llama-4-Maverick" },
        { "name": "prod-gpt", "modelName": "gpt-5.4" },
        { "name": "team-claude", "modelName": "claude-fable-5" },
        { "name": "pictures", "modelName": "MAI-Image-2" },
    ])
    .to_string();
    let (_folder, manager) = foundry_auth(
        "azure-key",
        &[
            (ENDPOINT_METADATA, "https://res.services.ai.azure.com"),
            (DEPLOYMENTS_METADATA, &deployments),
            (MODEL_ID_METADATA, "prod-gpt"),
        ],
    )
    .await;
    let info = built_in_model_providers(/*openai_base_url*/ None)
        .remove(MICROSOFT_FOUNDRY_PROVIDER_ID)
        .unwrap_or_else(|| panic!("Foundry is built in"));
    let mut models = FoundryModelsEndpoint::new(info, Some(manager)).list().await;
    models.sort_by_key(|model| model.priority);
    let summary: Vec<_> = models
        .iter()
        .map(|model| {
            json!({
                "slug": model.slug,
                "name": model.display_name,
                "api": model.wire_api,
                "base": model.base_url,
                "levels": model.supported_reasoning_levels.iter().map(|level| level.effort.to_string()).collect::<Vec<_>>(),
                "default": model.default_reasoning_level.as_ref().map(ToString::to_string),
            })
        })
        .collect();
    assert_eq!(
        json!(summary),
        json!([
            { "slug": "prod-gpt", "name": "gpt-5.4", "api": "openai-responses",
              "base": "https://res.services.ai.azure.com/openai/v1",
              "levels": ["none", "low", "medium", "high"], "default": "medium" },
            { "slug": "chat", "name": "Llama-4-Maverick", "api": null,
              "base": "https://res.services.ai.azure.com/openai/v1", "levels": [], "default": null },
            { "slug": "team-claude", "name": "claude-fable-5", "api": "anthropic-messages",
              "base": "https://res.services.ai.azure.com/anthropic",
              "levels": models[2].supported_reasoning_levels.iter().map(|level| level.effort.to_string()).collect::<Vec<_>>(),
              "default": models[2].default_reasoning_level.as_ref().map(ToString::to_string) },
        ])
    );
    assert!(!models[2].supported_reasoning_levels.is_empty());
    assert_eq!(
        models[1]
            .chat_completions_compat
            .as_ref()
            .map(|compat| json!(compat)),
        Some(json!({ "supportsReasoningEffort": false, "maxTokensField": "max_tokens" }))
    );
}
