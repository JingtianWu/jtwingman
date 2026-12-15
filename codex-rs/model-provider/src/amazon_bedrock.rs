//! Amazon Bedrock credentials: a Bedrock API key sent as a bearer, or AWS credentials (access keys,
//! a named profile, or the AWS SDK's chain on this machine) that sign each request with SigV4 for
//! Mantle's `bedrock-mantle` service.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;

use codex_api::AuthError;
use codex_api::AuthProvider;
use codex_api::SharedAuthProvider;
use codex_aws_auth::AwsAccessKeys;
use codex_aws_auth::AwsAuthConfig;
use codex_aws_auth::AwsAuthContext;
use codex_aws_auth::AwsAuthError;
use codex_aws_auth::AwsRequestToSign;
use codex_http_client::Request;
use codex_http_client::RequestBody;
use codex_http_client::RequestCompression;
use codex_login::CodexAuth;
use http::HeaderMap;
use http::HeaderValue;
use http::header::AUTHORIZATION;

pub const AMAZON_BEDROCK_MANTLE_PROVIDER_ID: &str = "amazon-bedrock-mantle";
/// The key a credential keeps when requests are signed with AWS credentials from this machine.
pub const AWS_SDK_KEY: &str = "__amazon_bedrock_mantle_iam__";
/// The credential's metadata: how it signs, its region, and for access keys the key id and
/// session token (the secret is the credential's key); for this machine's sign-in, a profile.
pub const AUTH_METHOD_METADATA: &str = "authMethod";
pub const REGION_METADATA: &str = "region";
pub const PROFILE_METADATA: &str = "profile";
pub const ACCESS_KEY_ID_METADATA: &str = "accessKeyId";
pub const SESSION_TOKEN_METADATA: &str = "sessionToken";
pub const ACCESS_KEYS_METHOD: &str = "access-keys";
pub const API_KEY_METHOD: &str = "api-key";
pub const AWS_SDK_METHOD: &str = "aws-sdk";

const BEDROCK_MANTLE_SERVICE_NAME: &str = "bedrock-mantle";
/// The service Bedrock's runtime (Converse) and control plane sign for.
pub const BEDROCK_SERVICE_NAME: &str = "bedrock";
const AWS_REGION_ENV_VAR: &str = "AWS_REGION";
const AWS_DEFAULT_REGION_ENV_VAR: &str = "AWS_DEFAULT_REGION";
/// The region when none is configured.
const DEFAULT_REGION: &str = "us-east-1";
const MANTLE_SUPPORTED_REGIONS: [&str; 12] = [
    "us-east-2",
    "us-east-1",
    "us-west-2",
    "ap-southeast-3",
    "ap-south-1",
    "ap-northeast-1",
    "eu-central-1",
    "eu-west-1",
    "eu-west-2",
    "eu-south-1",
    "eu-north-1",
    "sa-east-1",
];

/// Whether Mantle serves `region`.
pub fn is_supported_region(region: &str) -> bool {
    MANTLE_SUPPORTED_REGIONS.contains(&region)
}

/// Mantle's endpoint in `region`.
pub fn mantle_endpoint(region: &str) -> String {
    format!("https://bedrock-mantle.{region}.api.aws")
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn metadata<'a>(auth: Option<&'a CodexAuth>, key: &str) -> Option<&'a str> {
    auth.and_then(|auth| auth.metadata(key))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// How a request is authorized.
enum BedrockCredential {
    Bearer(String),
    SigV4(AwsAuthContext),
}

/// Loaded profile and SDK signing contexts: loading reads the AWS config files and may ask
/// the instance metadata service. Managed access keys are loaded from the current credential.
static CONTEXTS: LazyLock<Mutex<HashMap<String, AwsAuthContext>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn auth_error(error: AwsAuthError) -> AuthError {
    let message = format!("failed to resolve Amazon Bedrock auth: {error}");
    if error.is_retryable() {
        AuthError::Transient(message)
    } else {
        AuthError::Build(message)
    }
}

/// The AWS signing context for the current credential and `service`.
async fn signing_context(
    auth: Option<&CodexAuth>,
    service: &str,
    request_region: Option<&str>,
) -> Result<AwsAuthContext, AuthError> {
    let profile = metadata(auth, PROFILE_METADATA).map(str::to_string);
    let region = request_region
        .or_else(|| metadata(auth, REGION_METADATA))
        .map(str::to_string)
        .or_else(|| env_var(AWS_REGION_ENV_VAR))
        .or_else(|| env_var(AWS_DEFAULT_REGION_ENV_VAR));
    let access_key_id = metadata(auth, ACCESS_KEY_ID_METADATA).map(str::to_string);
    let config = AwsAuthConfig {
        profile: profile.clone(),
        region: region.clone(),
        service: service.to_string(),
    };
    if let Some(access_key_id) = access_key_id {
        let secret_access_key = auth
            .and_then(CodexAuth::api_key)
            .unwrap_or_default()
            .to_string();
        let config = AwsAuthConfig {
            region: Some(region.unwrap_or_else(|| DEFAULT_REGION.to_string())),
            ..config
        };
        return AwsAuthContext::load_with_access_keys(
            config,
            AwsAccessKeys {
                access_key_id,
                secret_access_key,
                session_token: metadata(auth, SESSION_TOKEN_METADATA).map(str::to_string),
            },
        )
        .await
        .map_err(auth_error);
    }
    let cache_key = format!(
        "{}\u{0}{}\u{0}{service}",
        profile.as_deref().unwrap_or_default(),
        region.as_deref().unwrap_or_default()
    );
    if let Some(context) = CONTEXTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&cache_key)
    {
        return Ok(context.clone());
    }
    let load = |config| async {
        if profile.is_some() {
            AwsAuthContext::load_profile(config).await
        } else {
            AwsAuthContext::load(config).await
        }
    };
    let context = match load(config.clone()).await {
        Err(AwsAuthError::MissingRegion) => {
            load(AwsAuthConfig {
                region: Some(DEFAULT_REGION.to_string()),
                ..config
            })
            .await
        }
        result => result,
    }
    .map_err(auth_error)?;
    CONTEXTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(cache_key, context.clone());
    Ok(context)
}

/// The credential's way to authorize: a Bedrock API key as a bearer, else AWS credentials.
async fn credential(
    auth: Option<&CodexAuth>,
    service: &str,
    request_region: Option<&str>,
) -> Result<BedrockCredential, AuthError> {
    match auth.and_then(CodexAuth::api_key) {
        Some(key)
            if key != AWS_SDK_KEY
                && metadata(auth, AUTH_METHOD_METADATA) != Some(ACCESS_KEYS_METHOD) =>
        {
            Ok(BedrockCredential::Bearer(key.to_string()))
        }
        _ => signing_context(auth, service, request_region)
            .await
            .map(BedrockCredential::SigV4),
    }
}

/// The region the credential or the environment names.
pub fn configured_region(auth: Option<&CodexAuth>) -> Option<String> {
    metadata(auth, REGION_METADATA)
        .map(str::to_string)
        .or_else(|| env_var(AWS_REGION_ENV_VAR))
        .or_else(|| env_var(AWS_DEFAULT_REGION_ENV_VAR))
}

/// The region requests go to: the credential's, else `AWS_REGION` or `AWS_DEFAULT_REGION`,
/// else the AWS configuration's for its profile, else `us-east-1`.
pub async fn region(auth: Option<&CodexAuth>) -> String {
    if let Some(region) = configured_region(auth) {
        return region;
    }
    match credential(
        auth,
        BEDROCK_MANTLE_SERVICE_NAME,
        /*request_region*/ None,
    )
    .await
    {
        Ok(BedrockCredential::SigV4(context)) => context.region().to_string(),
        _ => DEFAULT_REGION.to_string(),
    }
}

/// Checks that this machine's AWS sign-in (the SDK's chain, or `profile`) gives credentials;
/// returns the region requests will use.
pub async fn check_aws_sign_in(
    profile: Option<&str>,
    region: Option<&str>,
) -> Result<String, String> {
    let config = AwsAuthConfig {
        profile: profile.map(str::to_string),
        region: region
            .map(str::to_string)
            .or_else(|| env_var(AWS_REGION_ENV_VAR))
            .or_else(|| env_var(AWS_DEFAULT_REGION_ENV_VAR)),
        service: BEDROCK_MANTLE_SERVICE_NAME.to_string(),
    };
    let loaded = match profile {
        Some(_) => AwsAuthContext::load_profile(config.clone()).await,
        None => AwsAuthContext::load(config.clone()).await,
    };
    let context = match loaded {
        Ok(context) => context,
        // Without a configured region, the default.
        Err(AwsAuthError::MissingRegion) => {
            let config = AwsAuthConfig {
                region: Some(DEFAULT_REGION.to_string()),
                ..config
            };
            match profile {
                Some(_) => AwsAuthContext::load_profile(config).await,
                None => AwsAuthContext::load(config).await,
            }
            .map_err(|error| error.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    // Signing resolves the credentials.
    context
        .sign(AwsRequestToSign {
            method: http::Method::GET,
            url: format!("{}/v1/models", mantle_endpoint(context.region())),
            headers: HeaderMap::new(),
            body: Default::default(),
        })
        .await
        .map_err(|error| format!("No AWS credentials on this machine: {error}"))?;
    Ok(context.region().to_string())
}

/// Mantle drops snake_case headers before verifying SigV4, so they cannot be signed.
fn remove_unpreserved_headers(headers: &mut HeaderMap) {
    let names: Vec<_> = headers
        .keys()
        .filter(|name| name.as_str().contains('_'))
        .cloned()
        .collect();
    for name in names {
        headers.remove(name);
    }
}

/// Puts the credential on a Mantle `request`: a bearer, or a SigV4 signature over its final
/// body.
pub async fn authorize(request: &mut Request, auth: Option<&CodexAuth>) -> Result<(), AuthError> {
    authorize_for(
        request,
        auth,
        BEDROCK_MANTLE_SERVICE_NAME,
        /*request_region*/ None,
    )
    .await
}

/// Puts the credential on a request to `service` (`bedrock-mantle`, or `bedrock` for the
/// runtime and control plane). `request_region` overrides the credential's region when
/// the request targets a model ARN in another region.
pub async fn authorize_for(
    request: &mut Request,
    auth: Option<&CodexAuth>,
    service: &str,
    request_region: Option<&str>,
) -> Result<(), AuthError> {
    for name in [AUTHORIZATION.as_str(), "x-api-key", "api-key"] {
        request.headers.remove(name);
    }
    match credential(auth, service, request_region).await? {
        BedrockCredential::Bearer(token) => {
            let value = HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| AuthError::Build("invalid Amazon Bedrock API key".to_string()))?;
            request.headers.insert(AUTHORIZATION, value);
            Ok(())
        }
        BedrockCredential::SigV4(context) => {
            if service == BEDROCK_MANTLE_SERVICE_NAME {
                remove_unpreserved_headers(&mut request.headers);
            }
            let prepared = request.prepare_body_for_send().map_err(AuthError::Build)?;
            let signed = context
                .sign(AwsRequestToSign {
                    method: request.method.clone(),
                    url: request.url.clone(),
                    headers: prepared.headers.clone(),
                    body: prepared.body_bytes(),
                })
                .await
                .map_err(auth_error)?;
            request.url = signed.url;
            request.headers = signed.headers;
            request.body = prepared.body.map(RequestBody::Raw);
            request.compression = RequestCompression::None;
            Ok(())
        }
    }
}

/// The credential as a Responses request's auth provider.
pub fn auth_provider(auth: Option<CodexAuth>) -> SharedAuthProvider {
    Arc::new(BedrockAuthProvider { auth })
}

struct BedrockAuthProvider {
    auth: Option<CodexAuth>,
}

impl AuthProvider for BedrockAuthProvider {
    fn add_auth_headers(&self, _headers: &mut HeaderMap) {}

    fn apply_auth(&self, request: Request) -> codex_api::AuthProviderFuture<'_> {
        Box::pin(async move {
            let mut request = request;
            authorize(&mut request, self.auth.as_ref()).await?;
            Ok(request)
        })
    }
}

#[cfg(test)]
#[path = "amazon_bedrock_tests.rs"]
mod tests;
