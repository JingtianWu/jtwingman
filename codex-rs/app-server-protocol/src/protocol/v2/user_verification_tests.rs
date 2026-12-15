use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn error_details_reject_cross_category_reasons_and_native_payloads() {
    let details = UserVerificationErrorDetails::Cancelled {
        reason: UserVerificationCancellationReason::UserCancelled,
    };
    assert_eq!(
        serde_json::to_value(details).unwrap(),
        json!({"type": "cancelled", "reason": "userCancelled"})
    );
    for invalid in [
        json!({"type": "failed", "reason": "userCancelled"}),
        json!({"type": "unavailable", "reason": "providerUnavailable", "nativeError": {"code": 1}}),
    ] {
        assert!(serde_json::from_value::<UserVerificationErrorDetails>(invalid).is_err());
    }
}
