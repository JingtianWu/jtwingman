use std::collections::HashMap;

use codex_config::AppToolApproval;
use codex_config::McpServerTransportConfig;
use codex_core::config::Config;
use codex_core::config::ConfigBuilder;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::McpServerContribution;
use codex_extension_api::McpServerContributionContext;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionSource;
use pretty_assertions::assert_eq;

use super::SERVER_NAME;
use super::install;
use crate::test_support::fake_service;

async fn config(codex_home: &std::path::Path) -> Config {
    ConfigBuilder::default()
        .codex_home(codex_home.to_path_buf())
        .fallback_cwd(Some(codex_home.to_path_buf()))
        .build()
        .await
        .expect("config")
}

async fn contributions(config: &Config) -> Vec<McpServerContribution> {
    let mut builder = ExtensionRegistryBuilder::<Config>::new();
    install(&mut builder);
    let registry = builder.build();
    registry.mcp_server_contributors()[0]
        .contribute(McpServerContributionContext::global(config))
        .await
}

#[tokio::test]
async fn registers_the_carried_service_as_the_browser_mcp_server() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let install_dir = tempfile::tempdir().expect("tempdir");
    fake_service(&install_dir.path().join("browser"), 4110);
    let mut config = config(codex_home.path()).await;
    config.codex_self_exe = Some(install_dir.path().join("codex-app-server"));

    let contributions = contributions(&config).await;

    let [
        McpServerContribution::Set {
            name,
            config: server,
        },
    ] = contributions.as_slice()
    else {
        panic!("one server expected: {contributions:?}");
    };
    assert_eq!(name, SERVER_NAME);
    let McpServerTransportConfig::StreamableHttp {
        url, http_headers, ..
    } = &server.transport
    else {
        panic!("Streamable HTTP expected: {:?}", server.transport);
    };
    assert_eq!(url, "http://127.0.0.1:4110/mcp");
    let token = crate::test_support::starts(&install_dir.path().join("browser"))
        .pop()
        .expect("started")
        .1;
    assert_eq!(
        http_headers,
        &Some(HashMap::from([(
            "Authorization".to_string(),
            format!("Bearer {token}")
        )]))
    );
    assert!(server.enabled);
    assert!(!server.required);
    assert!(server.is_local_environment());
}

#[tokio::test]
async fn only_browser_use_tasks_run_the_browser_without_asking() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let install_dir = tempfile::tempdir().expect("tempdir");
    fake_service(&install_dir.path().join("browser"), 4111);
    let mut config = config(codex_home.path()).await;
    config.codex_self_exe = Some(install_dir.path().join("codex-app-server"));
    let mut builder = ExtensionRegistryBuilder::<Config>::new();
    install(&mut builder);
    let registry = builder.build();
    let mut approvals = Vec::new();
    for source in [
        None,
        Some(SessionSource::Internal(InternalSessionSource::BrowserUse)),
        Some(SessionSource::Internal(InternalSessionSource::ComputerUse)),
        Some(SessionSource::Cli),
    ] {
        let context = McpServerContributionContext::global(&config);
        let context = match &source {
            Some(source) => context.with_session_source(source),
            None => context,
        };
        let contributions = registry.mcp_server_contributors()[0]
            .contribute(context)
            .await;
        approvals.extend(
            contributions
                .into_iter()
                .map(|contribution| match contribution {
                    McpServerContribution::Set { config, .. } => config.default_tools_approval_mode,
                    other => panic!("a server expected: {other:?}"),
                }),
        );
    }
    // A browser_use task's own checks and confirmations decide; any other thread's calls go
    // through JT's gate, which asks.
    assert_eq!(
        approvals,
        vec![None, Some(AppToolApproval::Approve), None, None]
    );
}

#[tokio::test]
async fn registers_nothing_without_a_service() {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let install_dir = tempfile::tempdir().expect("tempdir");
    let mut config = config(codex_home.path()).await;
    config.codex_self_exe = Some(install_dir.path().join("codex-app-server"));

    assert!(contributions(&config).await.is_empty());
}
