use base64::Engine;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

pub(crate) fn token(claims: serde_json::Value) -> String {
    let encode = |value: &serde_json::Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
    };
    format!(
        "{}.{}.signature",
        encode(&json!({ "alg": "none" })),
        encode(&claims)
    )
}

#[test]
fn a_chatgpt_id_token_names_the_account_plan_and_email() {
    let claims = chatgpt_claims(&token(json!({
        "https://api.openai.com/profile": { "email": "me@example.com" },
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "pro",
            "user_id": "user-1",
            "chatgpt_account_id": "acct-1",
        },
    })));
    assert_eq!(
        claims,
        Some(ChatGptClaims {
            email: Some("me@example.com".to_string()),
            plan_type: Some("pro".to_string()),
            user_id: Some("user-1".to_string()),
            account_id: Some("acct-1".to_string()),
            is_fedramp: false,
        })
    );
    assert_eq!(
        chatgpt_claims(&token(json!({ "email": "top@example.com" })))
            .and_then(|claims| claims.email),
        Some("top@example.com".to_string())
    );
    assert_eq!(chatgpt_claims("not-a-token"), None);
}

#[test]
fn a_tokens_expiry_comes_from_its_exp_claim() {
    assert_eq!(
        expires_at(&token(json!({ "exp": 1_800_000_000 }))),
        Some(1_800_000_000_000)
    );
    assert_eq!(expires_at(&token(json!({}))), None);
    assert_eq!(expires_at("a.b"), None);
}
