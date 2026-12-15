//! Connecting Amazon Bedrock, through Mantle or Converse: a Bedrock API key with its region, AWS
//! access keys, or this machine's AWS sign-in (the SDK's credential chain or a named profile),
//! checked before it is kept.

use std::collections::BTreeMap;
use std::io;

use codex_app_server_protocol::ModelProviderConnectField;
use codex_app_server_protocol::ModelProviderConnectKind;
use codex_app_server_protocol::ModelProviderConnectMethod;
use codex_model_provider::amazon_bedrock as bedrock;

pub(super) const API_KEY_METHOD_ID: &str = "amazon-bedrock-api-key";
pub(super) const ACCESS_KEYS_METHOD_ID: &str = "amazon-bedrock-access-keys";
pub(super) const AWS_SIGN_IN_METHOD_ID: &str = "amazon-bedrock-aws";
const API_KEY_PROFILE: &str = "default";
const ACCESS_KEYS_PROFILE: &str = "access-keys";
const AWS_SIGN_IN_PROFILE: &str = "aws";
const REGION_FIELD: &str = "region";
const ACCESS_KEY_ID_FIELD: &str = "accessKeyId";
const SESSION_TOKEN_FIELD: &str = "sessionToken";
const PROFILE_FIELD: &str = "profile";

fn field(id: &str, label: &str, optional: bool) -> ModelProviderConnectField {
    ModelProviderConnectField {
        id: id.to_string(),
        label: label.to_string(),
        optional,
        secret: false,
    }
}

/// Whether `provider` is Bedrock's: Mantle, or Converse.
pub(super) fn is_bedrock(provider: &str) -> bool {
    provider == bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID
        || provider == codex_model_provider::amazon_bedrock_converse::AMAZON_BEDROCK_PROVIDER_ID
}

/// Bedrock's ways to connect.
pub(super) fn connect_methods() -> Vec<ModelProviderConnectMethod> {
    vec![
        ModelProviderConnectMethod {
            id: AWS_SIGN_IN_METHOD_ID.to_string(),
            kind: ModelProviderConnectKind::Cloud,
            label: "AWS sign-in on this Mac".to_string(),
            hint: Some(
                "Use the AWS CLI's credentials: SSO, a named profile, or environment keys"
                    .to_string(),
            ),
            featured: false,
            fields: vec![
                field(PROFILE_FIELD, "AWS profile", true),
                field(REGION_FIELD, "AWS region", true),
            ],
        },
        ModelProviderConnectMethod {
            id: API_KEY_METHOD_ID.to_string(),
            kind: ModelProviderConnectKind::ApiKey,
            label: "Amazon Bedrock API key".to_string(),
            hint: Some("A Bedrock API key and the region it is for".to_string()),
            featured: false,
            fields: vec![field(REGION_FIELD, "AWS region", false)],
        },
        ModelProviderConnectMethod {
            id: ACCESS_KEYS_METHOD_ID.to_string(),
            kind: ModelProviderConnectKind::ApiKey,
            label: "AWS access keys".to_string(),
            hint: Some("The secret access key, with its key ID".to_string()),
            featured: false,
            fields: vec![
                field(ACCESS_KEY_ID_FIELD, "Access key ID", false),
                // A bearer credential, like the secret access key it comes with.
                ModelProviderConnectField {
                    secret: true,
                    ..field(SESSION_TOKEN_FIELD, "Session token", true)
                },
                field(REGION_FIELD, "AWS region", true),
            ],
        },
    ]
}

fn value<'a>(fields: &'a BTreeMap<String, String>, id: &str) -> Option<&'a str> {
    fields
        .get(id)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
}

fn check_fields(
    provider: &str,
    fields: &BTreeMap<String, String>,
    allowed: &[&str],
) -> Result<(), String> {
    match fields.keys().find(|id| !allowed.contains(&id.as_str())) {
        Some(id) => Err(format!("`{provider}` takes no field `{id}`")),
        None => Ok(()),
    }
}

/// A region the provider serves: one of Mantle's, or for Converse any AWS region.
fn check_region(provider: &str, region: &str) -> Result<(), String> {
    let served = if provider == bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID {
        bedrock::is_supported_region(region)
    } else {
        let parts: Vec<&str> = region.split('-').collect();
        parts.len() >= 3
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
            })
            && parts
                .last()
                .is_some_and(|last| last.chars().all(|ch| ch.is_ascii_digit()))
    };
    if served {
        Ok(())
    } else if provider == bedrock::AMAZON_BEDROCK_MANTLE_PROVIDER_ID {
        Err(format!(
            "Amazon Bedrock Mantle does not support region `{region}`"
        ))
    } else {
        Err(format!("`{region}` is not an AWS region"))
    }
}

fn region(
    provider: &str,
    fields: &BTreeMap<String, String>,
    required: bool,
) -> Result<Option<String>, String> {
    match value(fields, REGION_FIELD) {
        Some(region) => check_region(provider, region).map(|()| Some(region.to_string())),
        None if required => Err("AWS region is required".to_string()),
        None => Ok(None),
    }
}

/// The profile a key entered through `connect_method` is kept as.
pub(super) fn profile_id(provider: &str, connect_method: Option<&str>) -> String {
    let profile = match connect_method {
        Some(ACCESS_KEYS_METHOD_ID) => ACCESS_KEYS_PROFILE,
        _ => API_KEY_PROFILE,
    };
    format!("{provider}:{profile}")
}

/// What a key keeps: for a Bedrock API key its region, for access keys the key ID, session token
/// and region.
pub(super) fn key_metadata(
    provider: &str,
    connect_method: Option<&str>,
    fields: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut metadata = BTreeMap::new();
    let mut insert = |key: &str, value: &str| {
        metadata.insert(key.to_string(), value.to_string());
    };
    match connect_method.unwrap_or(API_KEY_METHOD_ID) {
        API_KEY_METHOD_ID => {
            check_fields(provider, fields, &[REGION_FIELD])?;
            insert(bedrock::AUTH_METHOD_METADATA, bedrock::API_KEY_METHOD);
            if let Some(region) = region(provider, fields, /*required*/ true)? {
                insert(bedrock::REGION_METADATA, &region);
            }
        }
        ACCESS_KEYS_METHOD_ID => {
            check_fields(
                provider,
                fields,
                &[ACCESS_KEY_ID_FIELD, SESSION_TOKEN_FIELD, REGION_FIELD],
            )?;
            let access_key_id = value(fields, ACCESS_KEY_ID_FIELD)
                .ok_or_else(|| "Access key ID is required".to_string())?;
            insert(bedrock::AUTH_METHOD_METADATA, bedrock::ACCESS_KEYS_METHOD);
            insert(bedrock::ACCESS_KEY_ID_METADATA, access_key_id);
            if let Some(token) = value(fields, SESSION_TOKEN_FIELD) {
                insert(bedrock::SESSION_TOKEN_METADATA, token);
            }
            if let Some(region) = region(provider, fields, /*required*/ false)? {
                insert(bedrock::REGION_METADATA, &region);
            }
        }
        other => {
            return Err(format!("`{provider}` has no key method `{other}`"));
        }
    }
    Ok(metadata)
}

impl super::AccountRequestProcessor {
    /// Connects Bedrock with this machine's AWS sign-in once it gives credentials; the end is
    /// reported as a sign-in's is.
    pub(super) async fn connect_aws_sign_in(
        &self,
        credential_provider: &str,
        connect_method: Option<&str>,
        fields: &BTreeMap<String, String>,
    ) -> Result<super::LoginAccountResponse, super::JSONRPCErrorError> {
        if connect_method.is_some_and(|id| id != AWS_SIGN_IN_METHOD_ID) {
            return Err(super::invalid_request(format!(
                "`{credential_provider}` has no cloud method `{}`",
                connect_method.unwrap_or_default()
            )));
        }
        check_fields(credential_provider, fields, &[PROFILE_FIELD, REGION_FIELD])
            .map_err(super::invalid_request)?;
        let profile = value(fields, PROFILE_FIELD).map(str::to_string);
        let region = region(credential_provider, fields, /*required*/ false)
            .map_err(super::invalid_request)?;
        let cancel = std::sync::Arc::new(tokio::sync::Notify::new());
        let login_id = self
            .begin_sign_in(credential_provider, std::sync::Arc::clone(&cancel))
            .await;
        let processor = self.clone();
        let store = self.auth_manager.profiles().clone();
        let credential_provider = credential_provider.to_string();
        tokio::spawn(async move {
            let connect = async {
                let resolved = bedrock::check_aws_sign_in(profile.as_deref(), region.as_deref())
                    .await
                    .map_err(io::Error::other)?;
                check_region(&credential_provider, &resolved).map_err(io::Error::other)?;
                let mut metadata = BTreeMap::from([
                    (
                        bedrock::AUTH_METHOD_METADATA.to_string(),
                        bedrock::AWS_SDK_METHOD.to_string(),
                    ),
                    (bedrock::REGION_METADATA.to_string(), resolved),
                ]);
                if let Some(profile) = profile {
                    metadata.insert(bedrock::PROFILE_METADATA.to_string(), profile);
                }
                super::connect::store_first(
                    &store,
                    &credential_provider,
                    &format!("{credential_provider}:{AWS_SIGN_IN_PROFILE}"),
                    bedrock::AWS_SDK_KEY,
                    metadata,
                )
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
        Ok(super::LoginAccountResponse::Cloud {
            login_id: login_id.to_string(),
            verification_url: None,
            user_code: None,
        })
    }
}

#[cfg(test)]
#[path = "bedrock_tests.rs"]
mod tests;
