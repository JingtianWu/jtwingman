//! Which request failures say something about the credential that made them, by their HTTP status
//! and the provider's message.

use super::FailureReason;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use http::StatusCode;
use regex_lite::Regex;
use std::sync::LazyLock;

/// The reason to record against the credential profile a failed request used, when the
/// failure says something about that credential: rejected or revoked credentials, billing,
/// rate limits and a model the credential cannot reach. Server errors, overload, timeouts and
/// malformed requests say nothing about it and give `None`; so does any other error.
pub fn credential_failure_reason(err: &CodexErr) -> Option<FailureReason> {
    match err.details() {
        CodexErrorDetails::UnexpectedStatus(error) => reason_for_status(error.status, &error.body),
        CodexErrorDetails::RetryLimit(error) => reason_for_status(error.status, ""),
        CodexErrorDetails::UsageLimitReached(_) | CodexErrorDetails::RateLimitExceeded(_) => {
            Some(FailureReason::RateLimit)
        }
        CodexErrorDetails::QuotaExceeded | CodexErrorDetails::UsageNotIncluded => {
            Some(FailureReason::Billing)
        }
        CodexErrorDetails::InvalidRequest(body) if is_billing_failure(body) => {
            Some(FailureReason::Billing)
        }
        _ => None,
    }
}

fn reason_for_status(status: StatusCode, body: &str) -> Option<FailureReason> {
    match status.as_u16() {
        401 | 403 if is_permanent_auth_failure(body) => Some(FailureReason::AuthPermanent),
        400 | 401 | 403 | 404 | 422 if is_billing_failure(body) => Some(FailureReason::Billing),
        401 | 403 => Some(FailureReason::Auth),
        402 if names_a_rate_limit(body) => Some(FailureReason::RateLimit),
        402 => Some(FailureReason::Billing),
        429 => Some(FailureReason::RateLimit),
        404 => Some(FailureReason::ModelNotFound),
        _ => None,
    }
}

/// Providers also report exhausted balances and plan entitlements as request/auth errors.
#[expect(
    clippy::expect_used,
    reason = "the constant regex patterns are validated by the classifier tests"
)]
fn is_billing_failure(body: &str) -> bool {
    static BILLING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?i)["']?(?:status|code)["']?\s*[:=]\s*402\b|\bhttp\s*402\b|\berror(?:\s+code)?\s*[:=]?\s*402\b|^\s*402\s+payment"#,
            r"|(?P<count>\b(?:got|returned|received)\s+(?:a\s+)?402\b)|payment required|insufficient credits|used\s+all\s+available\s+credits",
            r"|(?:monthly\s+)?spend(?:ing)?\s+limit|insufficient[_ ]quota|\b(?:go|free)usagelimiterror\b",
            r"|available balance|out of budget|credit balance|plans & billing|insufficient[_ ]balance",
            r"|\binsufficient\s+\w+\s+balance\b|insufficient usd or diem balance|requires?\s+more\s+credits",
            r"|out of extra usage|draw from your extra usage|extra usage is required|余额不足|欠费",
            r#"|"code"\s*:\s*"InvalidSubscription"|\bdoes not have a valid coding\s*plan subscription\b|"code"\s*:\s*1311\b"#,
            r"|\bcurrent\s+subscription\s+plan\b.*\b(?:does\s+not|doesn't|not)\b.*\binclude\s+access\b",
            r"|\bmodel\b.*\bnot\s+available\b.*\bcurrent\s+plan\b",
        )).expect("billing error patterns")
    });
    static SECTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^##\s+\S").expect("section pattern"));
    static RECORDS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s+records\b").expect("records pattern"));
    static BILLING_HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:error[:\s-]+)?billing(?:\s+error)?(?:[:\s-]+|$)|^(?:error[:\s-]+)?(?:credit balance|insufficient credits?|payment required|http\s*402\b)").expect("billing prefix")
    });
    // Explanatory Markdown and record counts are not payment failures.
    if SECTION.find_iter(body).take(2).count() > 1 {
        return false;
    }
    if BILLING.captures_iter(body).any(|captures| {
        captures
            .name("count")
            .is_none_or(|count| !RECORDS.is_match(&body[count.end()..]))
    }) {
        return true;
    }
    let text = body.trim().to_ascii_lowercase();
    BILLING_HEAD.is_match(body)
        && [
            "upgrade",
            "credits",
            "payment",
            "purchase",
            "subscription",
            "plan",
        ]
        .iter()
        .any(|hint| text.contains(hint))
}

/// A credential that will not work again soon: revoked or deleted keys, deactivated accounts.
fn is_permanent_auth_failure(body: &str) -> bool {
    let text = body.to_ascii_lowercase().replace('_', " ");
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    [
        "apikeyrevoked",
        "apikeydeactivated",
        "apikeydeleted",
        "deactivatedworkspace",
    ]
    .iter()
    .any(|pattern| compact.contains(pattern))
        || [
            "key has been disabled",
            "key has been revoked",
            "account has been deactivated",
            "not allowed for this organization",
        ]
        .iter()
        .any(|pattern| text.contains(pattern))
}

/// A payment-required response that is really a quota window, which clears by itself.
fn names_a_rate_limit(body: &str) -> bool {
    let text = body.to_ascii_lowercase().replace('_', " ");
    [
        "rate limit",
        "too many requests",
        "quota exceeded",
        "exceeded your current quota",
        "usage limit",
    ]
    .iter()
    .any(|pattern| text.contains(pattern))
}

#[cfg(test)]
#[path = "failover_tests.rs"]
mod tests;
