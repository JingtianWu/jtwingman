use super::*;
use codex_protocol::error::RetryLimitReachedError;
use codex_protocol::error::UnexpectedResponseError;
use pretty_assertions::assert_eq;

fn status(code: u16, body: &str) -> CodexErr {
    CodexErr::UnexpectedStatus(UnexpectedResponseError {
        status: StatusCode::from_u16(code).expect("status"),
        body: body.to_string(),
        user_message: None,
        url: None,
        cf_ray: None,
        request_id: None,
        identity_authorization_error: None,
        identity_error_code: None,
    })
}

#[test]
fn statuses_that_concern_the_credential_name_their_reason() {
    let cases = [
        (401, "invalid api key", Some(FailureReason::Auth)),
        (403, "forbidden", Some(FailureReason::Auth)),
        (
            401,
            r#"{"error":{"code":"api_key_revoked"}}"#,
            Some(FailureReason::AuthPermanent),
        ),
        (
            403,
            "This account has been deactivated.",
            Some(FailureReason::AuthPermanent),
        ),
        (402, "insufficient credits", Some(FailureReason::Billing)),
        (
            402,
            "rate limit: try again in a minute",
            Some(FailureReason::RateLimit),
        ),
        (429, "too many requests", Some(FailureReason::RateLimit)),
        (404, "model not found", Some(FailureReason::ModelNotFound)),
        // These say nothing about the credential.
        (400, "invalid request", None),
        (500, "internal error", None),
        (503, "unavailable", None),
        (529, "overloaded", None),
    ];
    for (code, body, expected) in cases {
        assert_eq!(
            credential_failure_reason(&status(code, body)),
            expected,
            "{code} {body}"
        );
    }
}

#[test]
fn typed_limits_and_quotas_name_their_reason() {
    assert_eq!(
        credential_failure_reason(&CodexErr::QuotaExceeded),
        Some(FailureReason::Billing)
    );
    assert_eq!(
        credential_failure_reason(&CodexErr::RetryLimit(RetryLimitReachedError {
            status: StatusCode::TOO_MANY_REQUESTS,
            request_id: None,
        })),
        Some(FailureReason::RateLimit)
    );
    for err in [
        CodexErr::ServerOverloaded,
        CodexErr::InternalServerError,
        CodexErr::RequestTimeout,
        CodexErr::Stream("disconnected".to_string()),
    ] {
        assert_eq!(credential_failure_reason(&err), None, "{err}");
    }
}

#[test]
fn billing_payloads_survive_request_error_mapping() {
    for body in [
        r#"{"error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#,
        "insufficient credits",
        "monthly spending limit reached",
        "extra usage is required for long context requests",
        r#"{"error":{"code":"InvalidSubscription"}}"#,
    ] {
        assert_eq!(
            credential_failure_reason(&CodexErr::InvalidRequest(body.to_string())),
            Some(FailureReason::Billing)
        );
        assert_eq!(
            credential_failure_reason(&status(422, body)),
            Some(FailureReason::Billing)
        );
    }
    for body in [
        "invalid request",
        "invalid tool schema",
        "received 402 records",
        "## Billing\ncredit balance\n## Help\ncontact support",
    ] {
        assert_eq!(
            credential_failure_reason(&CodexErr::InvalidRequest(body.to_string())),
            None
        );
    }
    assert_eq!(
        credential_failure_reason(&status(503, "credit balance unavailable")),
        None
    );
}
