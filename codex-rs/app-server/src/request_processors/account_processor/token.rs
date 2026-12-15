//! Pasted tokens over `account/login/start` `token`: a static bearer token JT keeps until it
//! expires.

use codex_login::profiles::now_ms;

use super::*;

/// The method every provider whose credentials JT stores offers for a pasted token.
pub(super) const PASTE_TOKEN_METHOD_ID: &str = "paste-token";
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MAX_DATE_TIMESTAMP_MS: i64 = 8_640_000_000_000_000;

/// Whether a pasted token is an OpenAI API key.
fn looks_like_openai_api_key(token: &str) -> bool {
    token.strip_prefix("sk-").is_some_and(|rest| {
        rest.len() >= 8
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    })
}

fn unit_ms(unit: &str) -> Option<f64> {
    Some(match unit {
        "ms" => 1.0,
        "s" => 1_000.0,
        "m" => 60_000.0,
        "h" => 3_600_000.0,
        "d" => 86_400_000.0,
        _ => return None,
    })
}

/// A duration such as `365d`, `12h` or `1h30m` in milliseconds; a bare number is days.
pub(super) fn parse_duration_ms(raw: &str) -> Result<i64, String> {
    let text = raw.trim().to_lowercase();
    let invalid = || format!("Invalid duration: {raw}");
    if text.is_empty() {
        return Err(invalid());
    }
    let mut total = 0.0;
    let mut rest = text.as_str();
    let mut segments = 0;
    while !rest.is_empty() {
        let number_end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let (number, after) = rest.split_at(number_end);
        let unit_end = after
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(after.len());
        let (unit, after) = after.split_at(unit_end);
        let well_formed = !number.is_empty()
            && !number.starts_with('.')
            && !number.ends_with('.')
            && number.matches('.').count() <= 1;
        let value: f64 = number
            .parse()
            .ok()
            .filter(|_| well_formed)
            .ok_or_else(invalid)?;
        // Only a single bare number may leave out its unit.
        let unit = if unit.is_empty() && segments == 0 && after.is_empty() {
            "d"
        } else {
            unit
        };
        total += value * unit_ms(unit).ok_or_else(invalid)?;
        segments += 1;
        rest = after;
    }
    let rounded = total.round();
    if !rounded.is_finite() || rounded > MAX_SAFE_INTEGER {
        return Err(invalid());
    }
    Ok(rounded as i64)
}

impl AccountRequestProcessor {
    /// Stores a pasted token: the provider's own token method keeps it as its default credential, a
    /// pasted one as `<provider>:manual`.
    pub(super) async fn login_token(
        &self,
        provider: &str,
        token: &str,
        connect_method: Option<&str>,
        expires_in: Option<&str>,
    ) -> Result<String, JSONRPCErrorError> {
        let credential_provider = self.credential_provider(provider).await?;
        let methods = connect::connect_methods(&credential_provider);
        let method_id = connect_method.unwrap_or(PASTE_TOKEN_METHOD_ID);
        if !methods
            .iter()
            .any(|method| method.id == method_id && method.kind == ModelProviderConnectKind::Token)
        {
            return Err(invalid_request(format!(
                "`{provider}` has no token method `{method_id}`"
            )));
        }
        let mut token = token.to_string();
        if method_id == PASTE_TOKEN_METHOD_ID {
            // Pasting may add controls or rich-text artifacts. Preserve printable Latin-1
            // and internal spaces, as the manual secret input does.
            token.retain(|c| matches!(c, '\u{0020}'..='\u{007e}' | '\u{00a0}'..='\u{00ff}'));
        }
        let token = token.trim().to_string();
        if token.is_empty() {
            return Err(invalid_request("the token is empty"));
        }
        if is_claude_subscription_token(&token) {
            return Err(invalid_request(CLAUDE_SUBSCRIPTION_REMOVED));
        }
        if credential_provider == OPENAI_PROVIDER_ID && looks_like_openai_api_key(&token) {
            return Err(invalid_request(
                "That looks like an OpenAI API key. Enter it as an API key instead.",
            ));
        }
        let expires = expires_in
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                let duration = parse_duration_ms(value).map_err(invalid_request)?;
                let expires = now_ms()
                    .checked_add(duration)
                    .filter(|expires| duration > 0 && *expires <= MAX_DATE_TIMESTAMP_MS);
                if expires.is_none() && method_id == PASTE_TOKEN_METHOD_ID {
                    return Err(invalid_request(
                        "Invalid expiry duration: resulting token expiry is outside Date range.",
                    ));
                }
                Ok(expires)
            })
            .transpose()?
            .flatten();
        let profile_id = if method_id == PASTE_TOKEN_METHOD_ID {
            format!("{credential_provider}:manual")
        } else {
            default_profile_id(&credential_provider)
        };
        self.cancel_sign_in_for(&credential_provider).await;
        self.auth_manager
            .profiles()
            .upsert(
                &profile_id,
                ProfileCredential::Token {
                    provider: credential_provider.clone(),
                    token,
                    expires,
                    email: None,
                    display_name: None,
                },
            )
            .map_err(|err| internal_error(format!("failed to save the token: {err}")))?;
        Ok(credential_provider)
    }
}

#[cfg(test)]
#[path = "token_tests.rs"]
mod tests;
