use std::collections::BTreeMap;
use std::sync::Arc;

use codex_login::AuthManager;
use codex_login::profiles::ProfileCredential;
use http::Method;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

/// The credential JT keeps for a Bedrock profile holding `key` and `metadata`.
async fn bedrock_auth(
    key: &str,
    metadata: &[(&str, &str)],
) -> (tempfile::TempDir, Option<CodexAuth>) {
    let folder = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
    let manager = Arc::new(AuthManager::new(folder.path().to_path_buf(), false));
    manager
        .profiles()
        .upsert(
            "amazon-bedrock-mantle:default",
            ProfileCredential::ApiKey {
                provider: AMAZON_BEDROCK_MANTLE_PROVIDER_ID.to_string(),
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
    let auth = manager.auth_for(AMAZON_BEDROCK_MANTLE_PROVIDER_ID).await;
    (folder, auth)
}

fn request() -> Request {
    let mut request = Request::new(
        Method::POST,
        "https://bedrock-mantle.us-west-2.api.aws/openai/v1/responses".to_string(),
    );
    request
        .headers
        .insert("session_id", HeaderValue::from_static("s1"));
    request
        .headers
        .insert("x-client", HeaderValue::from_static("jt"));
    request
        .headers
        .insert(AUTHORIZATION, HeaderValue::from_static("Bearer other"));
    request.body = Some(RequestBody::Json(json!({ "model": "openai.gpt-5.5" })));
    request
}

fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
}

#[tokio::test]
async fn a_bedrock_api_key_is_a_bearer() {
    let (_folder, auth) = bedrock_auth("bedrock-api-key", &[(REGION_METADATA, "us-west-2")]).await;
    let mut request = request();
    authorize(&mut request, auth.as_ref())
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        header(&request, "authorization"),
        Some("Bearer bedrock-api-key")
    );
    // Only signing drops snake_case headers.
    assert_eq!(header(&request, "session_id"), Some("s1"));
    assert_eq!(region(auth.as_ref()).await, "us-west-2");
}

#[tokio::test]
async fn access_keys_sign_the_final_body_for_mantle() {
    let (_folder, auth) = bedrock_auth(
        "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        &[
            (AUTH_METHOD_METADATA, ACCESS_KEYS_METHOD),
            (ACCESS_KEY_ID_METADATA, "AKIDEXAMPLE"),
            (SESSION_TOKEN_METADATA, "session-token"),
            (REGION_METADATA, "us-west-2"),
        ],
    )
    .await;
    let mut request = request();
    authorize(&mut request, auth.as_ref())
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    let authorization = header(&request, "authorization").unwrap_or_default();
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/")
            && authorization.contains("/us-west-2/bedrock-mantle/aws4_request"),
        "{authorization}"
    );
    assert_eq!(
        header(&request, "x-amz-security-token"),
        Some("session-token")
    );
    assert_eq!(header(&request, "session_id"), None);
    assert_eq!(header(&request, "x-client"), Some("jt"));
    assert!(matches!(request.body, Some(RequestBody::Raw(_))));
    assert_eq!(request.compression, RequestCompression::None);
}

#[test]
fn mantle_is_served_in_its_regions() {
    assert!(is_supported_region("eu-west-1"));
    assert!(!is_supported_region("us-west-1"));
    assert_eq!(
        mantle_endpoint("us-east-2"),
        "https://bedrock-mantle.us-east-2.api.aws"
    );
}

#[tokio::test]
async fn replacing_access_keys_uses_the_current_session_token() {
    for token in [Some("first-token"), Some("replacement-token"), None] {
        let mut metadata = vec![
            (AUTH_METHOD_METADATA, ACCESS_KEYS_METHOD),
            (ACCESS_KEY_ID_METADATA, "AKIDREPLACEMENT"),
            (REGION_METADATA, "us-west-2"),
        ];
        if let Some(token) = token {
            metadata.push((SESSION_TOKEN_METADATA, token));
        }
        let (_folder, auth) = bedrock_auth("secret-access-key", &metadata).await;
        let signed = auth_provider(auth)
            .apply_auth(request())
            .await
            .expect("current credentials should sign");
        assert_eq!(header(&signed, "x-amz-security-token"), token);
    }
}

#[tokio::test]
async fn sdk_region_and_error_handling() {
    const CASE_ENV: &str = "JT_BEDROCK_AUTH_TEST_CASE";
    if let Ok(case) = std::env::var(CASE_ENV) {
        match case.as_str() {
            "default-region" => {
                assert_eq!(region(None).await, "us-east-1");
                let signed = auth_provider(None)
                    .apply_auth(request())
                    .await
                    .expect("SDK credentials should sign with the default region");
                assert!(
                    header(&signed, "authorization")
                        .unwrap()
                        .contains("Credential=ENVKEY/")
                );
                assert!(
                    header(&signed, "authorization")
                        .unwrap()
                        .contains("/us-east-1/bedrock-mantle/aws4_request")
                );
            }
            "named-profile" => {
                let (_folder, auth) =
                    bedrock_auth(AWS_SDK_KEY, &[(PROFILE_METADATA, "selected")]).await;
                assert_eq!(region(auth.as_ref()).await, "eu-west-1");
                let signed = auth_provider(auth)
                    .apply_auth(request())
                    .await
                    .expect("the named profile should sign");
                let authorization = header(&signed, "authorization").unwrap();
                assert!(authorization.contains("Credential=PROFILEKEY/"));
                assert!(authorization.contains("/eu-west-1/bedrock-mantle/aws4_request"));
            }
            "retryable-error" => {
                let (_folder, auth) =
                    bedrock_auth(AWS_SDK_KEY, &[(PROFILE_METADATA, "failing")]).await;
                let error = auth_provider(auth).apply_auth(request()).await.unwrap_err();
                assert!(matches!(error, AuthError::Transient(_)), "{error}");
            }
            "permanent-error" => {
                let (_folder, auth) =
                    bedrock_auth(AWS_SDK_KEY, &[(PROFILE_METADATA, "missing")]).await;
                let error = auth_provider(auth).apply_auth(request()).await.unwrap_err();
                assert!(matches!(error, AuthError::Build(_)), "{error}");
            }
            _ => panic!("unknown test case: {case}"),
        }
        return;
    }

    // Run each SDK scenario with isolated AWS files and environment, without changing the
    // test process's environment or consulting credentials on the developer's machine.
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("config");
    let credentials = folder.path().join("credentials");
    std::fs::write(
        &config,
        "[profile selected]\nregion = eu-west-1\n\
        [profile failing]\nregion = us-west-2\ncredential_process = /usr/bin/false\n\
        [profile missing]\nregion = us-west-2\n",
    )
    .unwrap();
    std::fs::write(
        &credentials,
        "[selected]\naws_access_key_id = PROFILEKEY\n\
        aws_secret_access_key = profile-secret\n",
    )
    .unwrap();
    let mut failures = Vec::new();
    for case in [
        "default-region",
        "named-profile",
        "retryable-error",
        "permanent-error",
    ] {
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "amazon_bedrock::tests::sdk_region_and_error_handling",
                "--nocapture",
                "--test-threads=4",
            ])
            .env_clear()
            .env("HOME", folder.path())
            .env("TMPDIR", folder.path())
            .env("AWS_CONFIG_FILE", &config)
            .env("AWS_SHARED_CREDENTIALS_FILE", &credentials)
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .env("AWS_ACCESS_KEY_ID", "ENVKEY")
            .env("AWS_SECRET_ACCESS_KEY", "env-secret")
            .env(CASE_ENV, case)
            .kill_on_drop(true);
        let output = tokio::time::timeout(std::time::Duration::from_secs(30), command.output())
            .await
            .expect("SDK test should finish")
            .expect("SDK test should start");
        if !output.status.success() {
            failures.push(format!(
                "{case}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
