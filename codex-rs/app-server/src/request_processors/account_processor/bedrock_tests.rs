use pretty_assertions::assert_eq;

use super::*;

const MANTLE: &str = "amazon-bedrock-mantle";
const CONVERSE: &str = "amazon-bedrock";

fn fields(values: &[(&str, &str)]) -> BTreeMap<String, String> {
    values
        .iter()
        .map(|(id, value)| (id.to_string(), value.to_string()))
        .collect()
}

#[test]
fn a_bedrock_api_key_keeps_its_region() {
    assert_eq!(
        key_metadata(
            MANTLE,
            Some(API_KEY_METHOD_ID),
            &fields(&[("region", "us-west-2")])
        ),
        Ok(fields(&[
            ("authMethod", "api-key"),
            ("region", "us-west-2")
        ]))
    );
    assert_eq!(
        key_metadata(MANTLE, None, &fields(&[])),
        Err("AWS region is required".to_string())
    );
    assert_eq!(
        key_metadata(MANTLE, None, &fields(&[("region", "us-west-1")])),
        Err("Amazon Bedrock Mantle does not support region `us-west-1`".to_string())
    );
    assert_eq!(profile_id(MANTLE, None), "amazon-bedrock-mantle:default");
}

#[test]
fn access_keys_keep_their_id_and_session_token() {
    assert_eq!(
        key_metadata(
            MANTLE,
            Some(ACCESS_KEYS_METHOD_ID),
            &fields(&[("accessKeyId", " AKID "), ("sessionToken", "token")])
        ),
        Ok(fields(&[
            ("authMethod", "access-keys"),
            ("accessKeyId", "AKID"),
            ("sessionToken", "token"),
        ]))
    );
    assert_eq!(
        key_metadata(MANTLE, Some(ACCESS_KEYS_METHOD_ID), &fields(&[])),
        Err("Access key ID is required".to_string())
    );
    assert_eq!(
        key_metadata(
            MANTLE,
            Some(ACCESS_KEYS_METHOD_ID),
            &fields(&[("profile", "p")])
        ),
        Err("`amazon-bedrock-mantle` takes no field `profile`".to_string())
    );
    assert_eq!(
        profile_id(CONVERSE, Some(ACCESS_KEYS_METHOD_ID)),
        "amazon-bedrock:access-keys"
    );
}

#[test]
fn converse_takes_any_aws_region() {
    assert_eq!(
        key_metadata(CONVERSE, None, &fields(&[("region", "us-west-1")])),
        Ok(fields(&[
            ("authMethod", "api-key"),
            ("region", "us-west-1")
        ]))
    );
    assert_eq!(
        key_metadata(CONVERSE, None, &fields(&[("region", "nowhere")])),
        Err("`nowhere` is not an AWS region".to_string())
    );
}

/// The session token of temporary AWS credentials is a bearer secret: it is entered like the
/// secret access key, never shown. The key ID, region and profile name are not secrets.
#[test]
fn the_session_token_is_entered_as_a_secret() {
    let secret_fields = connect_methods()
        .into_iter()
        .map(|method| {
            (
                method.id,
                method
                    .fields
                    .into_iter()
                    .map(|field| (field.id, field.secret))
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        secret_fields,
        vec![
            (
                AWS_SIGN_IN_METHOD_ID.to_string(),
                vec![
                    ("profile".to_string(), false),
                    ("region".to_string(), false)
                ]
            ),
            (
                API_KEY_METHOD_ID.to_string(),
                vec![("region".to_string(), false)]
            ),
            (
                ACCESS_KEYS_METHOD_ID.to_string(),
                vec![
                    ("accessKeyId".to_string(), false),
                    ("sessionToken".to_string(), true),
                    ("region".to_string(), false),
                ]
            ),
        ]
    );
}
