use pretty_assertions::assert_eq;

use super::*;

fn fields(values: &[(&str, &str)]) -> BTreeMap<String, String> {
    values
        .iter()
        .map(|(id, value)| (id.to_string(), value.to_string()))
        .collect()
}

fn subscription(id: &str, name: &str, is_default: bool) -> AzAccount {
    AzAccount {
        name: name.to_string(),
        id: id.to_string(),
        tenant_id: Some("tenant".to_string()),
        user: None,
        state: Some("Enabled".to_string()),
        is_default,
    }
}

fn resource(name: &str, endpoint: &str) -> FoundryResource {
    FoundryResource {
        id: format!("/{name}"),
        account_name: name.to_string(),
        kind: "AIServices".to_string(),
        location: None,
        resource_group: "rg".to_string(),
        endpoint: endpoint.to_string(),
    }
}

#[test]
fn a_key_keeps_its_endpoint_and_the_deployments_api() {
    let metadata = key_metadata(&fields(&[
        (
            "endpoint",
            "https://team.services.ai.azure.com/anthropic/v1/messages",
        ),
        ("deployment", "team-claude"),
        ("modelName", "claude-fable-5"),
    ]))
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        metadata,
        BTreeMap::from(
            [
                ("authMethod", "api-key"),
                ("endpoint", "https://team.services.ai.azure.com"),
                ("modelId", "team-claude"),
                ("api", "anthropic-messages"),
                ("modelName", "claude-fable-5"),
                (
                    "deployments",
                    r#"[{"api":"anthropic-messages","modelName":"claude-fable-5","name":"team-claude"}]"#
                ),
            ]
            .map(|(name, value)| (name.to_string(), value.to_string()))
        )
    );
    // Without a model name, the deployment's name picks the API.
    let gpt = key_metadata(&fields(&[
        ("endpoint", "https://team.openai.azure.com"),
        ("deployment", "gpt-5.4"),
    ]))
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(gpt.get("api").map(String::as_str), Some("openai-responses"));
}

#[test]
fn a_key_needs_its_endpoint_and_deployment_and_cannot_reach_mythos() {
    let error = |values: &[(&str, &str)]| key_metadata(&fields(values)).err();
    assert_eq!(
        error(&[("deployment", "gpt")]),
        Some("Endpoint URL is required".to_string())
    );
    assert_eq!(
        error(&[("endpoint", "https://team.openai.azure.com")]),
        Some("Deployment name is required".to_string())
    );
    assert_eq!(
        error(&[("endpoint", "team"), ("deployment", "gpt")]),
        Some("Endpoint URL is invalid: enter an https:// address".to_string())
    );
    assert!(
        error(&[
            ("endpoint", "https://team.services.ai.azure.com"),
            ("deployment", "mythos"),
            ("modelName", "claude-mythos-preview"),
        ])
        .is_some_and(|error| error.contains("Entra ID"))
    );
    assert_eq!(
        error(&[
            ("endpoint", "https://a.b"),
            ("deployment", "gpt"),
            ("tenant", "t")
        ]),
        Some("`microsoft-foundry` takes no field `tenant`".to_string())
    );
}

#[test]
fn an_entra_tenant_is_an_id_or_a_domain() {
    assert!(EntraRequest::parse(&fields(&[("tenant", "contoso.onmicrosoft.com")])).is_ok());
    assert!(
        EntraRequest::parse(&fields(&[(
            "tenant",
            "11111111-2222-3333-4444-555555555555"
        )]))
        .is_ok()
    );
    assert_eq!(
        EntraRequest::parse(&fields(&[("tenant", "not a tenant")])).err(),
        Some("Enter a valid tenant ID or tenant domain".to_string())
    );
    assert!(EntraRequest::parse(&fields(&[("unknown", "x")])).is_err());
}

#[test]
fn the_subscription_is_the_one_named_else_azs_default_else_the_only_one() {
    let subscriptions = [
        subscription("sub-1", "Dev", false),
        subscription("sub-2", "Prod", true),
    ];
    let chosen = |entered| {
        choose_subscription(&subscriptions, entered)
            .map(|chosen| chosen.map(|subscription| subscription.id.clone()))
            .map_err(|error| error.to_string())
    };
    assert_eq!(chosen(Some("dev")), Ok(Some("sub-1".to_string())));
    assert_eq!(chosen(None), Ok(Some("sub-2".to_string())));
    assert!(chosen(Some("Test")).is_err_and(|error| error.contains("Dev (sub-1)")));
    assert_eq!(
        choose_subscription(&[], None)
            .map(|chosen| chosen.is_none())
            .ok(),
        Some(true)
    );
}

#[test]
fn the_resource_is_the_one_at_the_endpoint_else_the_only_one() {
    let subscription = subscription("sub-1", "Dev", true);
    let resources = [
        resource("team", "https://team.services.ai.azure.com"),
        resource("legacy", "https://legacy.openai.azure.com"),
    ];
    let chosen = |resources: &[FoundryResource], endpoint| {
        choose_resource(resources, endpoint, &subscription)
            .map(|chosen| chosen.map(|resource| resource.account_name.clone()))
            .map_err(|error| error.to_string())
    };
    assert_eq!(
        chosen(
            &resources,
            Some("https://legacy.openai.azure.com/openai/v1")
        ),
        Ok(Some("legacy".to_string()))
    );
    // An endpoint the subscription does not list is used as entered.
    assert_eq!(
        chosen(&resources, Some("https://other.example.com")),
        Ok(None)
    );
    assert_eq!(chosen(&resources[..1], None), Ok(Some("team".to_string())));
    assert!(
        chosen(&resources, None)
            .is_err_and(|error| error.contains("team (https://team.services.ai.azure.com)"))
    );
    assert!(chosen(&[], None).is_err_and(|error| error.contains("No Azure AI Foundry")));
}
