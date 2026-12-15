use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;

use codex_model_provider_info::built_in_model_providers;
use pretty_assertions::assert_eq;

use super::*;

#[tokio::test]
async fn configured_provider_does_not_list_an_unprepared_model() {
    use codex_http_client::OutboundProxyPolicy;
    use codex_models_manager::manager::RefreshStrategy;

    let dir = tempfile::tempdir().expect("dir");
    let info = built_in_model_providers(None)
        .remove("apple-fm")
        .expect("provider");
    let provider = crate::create_model_provider(info, None);
    for manager in [
        provider.models_manager(dir.path().join("models.json"), None),
        provider.models_manager_without_cache(None),
    ] {
        let catalog = manager
            .raw_model_catalog(
                RefreshStrategy::Online,
                HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
            )
            .await;
        assert_eq!(catalog.models, Vec::new());
    }
}

fn stand_in(dir: &Path, info: &str) -> std::io::Result<PathBuf> {
    let path = dir.join("helper");
    std::fs::write(&path, format!("#!/bin/sh\necho '{info}'\n"))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// The models listed with a stand-in helper reporting `info`; `None` if the stand-in could not
/// be set up.
async fn listed(info: &str) -> Option<Vec<(String, String, Option<i64>, Option<i64>)>> {
    let dir = tempfile::tempdir().ok()?;
    let helper = stand_in(dir.path(), info).ok()?;
    let provider = built_in_model_providers(/*openai_base_url*/ None).remove("apple-fm")?;
    let endpoint = AppleFmModelsEndpoint::with_apple(
        provider,
        AppleFm::with_helper(dir.path().to_path_buf(), Some(helper)),
    );
    let models = endpoint
        .list()
        .await
        .into_iter()
        .map(|model| {
            (
                model.slug,
                model.display_name,
                model.context_window,
                model.max_output_tokens,
            )
        })
        .collect();
    Some(models)
}

#[tokio::test]
async fn a_ready_model_is_listed_with_the_helpers_name_and_context() {
    assert_eq!(
        listed(r#"{"available":true,"modelName":"Apple Intelligence","contextWindow":16384}"#)
            .await
            .expect("stand-in"),
        vec![(
            "system".to_string(),
            "Apple Intelligence".to_string(),
            Some(16384),
            Some(1024)
        )]
    );
}

#[tokio::test]
async fn an_unavailable_or_small_model_is_not_listed() {
    assert_eq!(
        listed(r#"{"available":false,"modelName":"Apple Foundation Models","contextWindow":0,"reason":"Enable Apple Intelligence"}"#).await.expect("stand-in"),
        Vec::new()
    );
    assert_eq!(
        listed(r#"{"available":true,"modelName":"Apple Intelligence","contextWindow":4096}"#)
            .await
            .expect("stand-in"),
        Vec::new()
    );
}
