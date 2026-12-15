//! The claims JT reads from a sign-in's tokens without verifying them (the provider's token
//! endpoint is the authority).

use base64::Engine;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::profiles::EpochMs;

/// The parts of a ChatGPT ID token JT keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatGptClaims {
    pub email: Option<String>,
    /// The subscription plan's raw value (`free`, `plus`, `pro`, `business`, ...).
    pub plan_type: Option<String>,
    pub user_id: Option<String>,
    /// The workspace the sign-in belongs to; requests name it.
    pub account_id: Option<String>,
    pub is_fedramp: bool,
}

#[derive(Deserialize)]
struct IdClaims {
    #[serde(default)]
    email: Option<String>,
    #[serde(rename = "https://api.openai.com/profile", default)]
    profile: Option<ProfileClaims>,
    #[serde(rename = "https://api.openai.com/auth", default)]
    auth: Option<AuthClaims>,
}

#[derive(Deserialize)]
struct ProfileClaims {
    #[serde(default)]
    email: Option<String>,
}

#[derive(Deserialize)]
struct AuthClaims {
    #[serde(default)]
    chatgpt_plan_type: Option<String>,
    #[serde(default)]
    chatgpt_user_id: Option<String>,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    chatgpt_account_id: Option<String>,
    #[serde(default)]
    chatgpt_account_is_fedramp: bool,
}

#[derive(Deserialize)]
struct StandardClaims {
    #[serde(default)]
    exp: Option<i64>,
}

/// The JSON payload of a `header.payload.signature` token.
fn payload<T: DeserializeOwned>(jwt: &str) -> Option<T> {
    let mut parts = jwt.split('.');
    let (Some(header), Some(payload), Some(signature)) = (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if header.is_empty() || payload.is_empty() || signature.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// When a token expires, from its `exp` claim.
pub fn expires_at(jwt: &str) -> Option<EpochMs> {
    payload::<StandardClaims>(jwt)?
        .exp
        .and_then(|seconds| seconds.checked_mul(1000))
}

/// A ChatGPT ID token's account claims.
pub fn chatgpt_claims(jwt: &str) -> Option<ChatGptClaims> {
    let claims: IdClaims = payload(jwt)?;
    let email = claims
        .email
        .or_else(|| claims.profile.and_then(|profile| profile.email));
    Some(match claims.auth {
        Some(auth) => ChatGptClaims {
            email,
            plan_type: auth.chatgpt_plan_type,
            user_id: auth.chatgpt_user_id.or(auth.user_id),
            account_id: auth.chatgpt_account_id,
            is_fedramp: auth.chatgpt_account_is_fedramp,
        },
        None => ChatGptClaims {
            email,
            ..ChatGptClaims::default()
        },
    })
}

#[cfg(test)]
#[path = "jwt_tests.rs"]
pub(crate) mod tests;
