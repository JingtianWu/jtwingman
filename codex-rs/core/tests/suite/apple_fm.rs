#![allow(clippy::unwrap_used)]
//! Apple Foundation Models: the helper's report lists the on-device model and a turn is
//! answered by its `run`, through JT's production client with a shell script standing in for
//! the Swift helper (this needs no Mac with Apple Intelligence).

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;

use codex_core::TurnInputRequest;
use codex_core::TurnStartOptions;
use codex_model_provider_info::built_in_model_providers;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;

/// The helper override is read when the client is built; the guard restores it after.
struct EnvVarGuard {
    key: &'static str,
    original: Option<OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
        let original = std::env::var_os(key);
        unsafe {
            std::env::set_var(key, value);
        }
        Self { key, original }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.original {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_on_device_model_answers_through_its_helper() {
    let dir = tempfile::tempdir().unwrap();
    let helper = dir.path().join("helper");
    std::fs::write(
        &helper,
        r#"#!/bin/sh
if [ "$1" = info ]; then
  echo '{"available":true,"modelName":"Apple Intelligence","contextWindow":16384}'
  exit 0
fi
input=$(cat)
case "$input" in
  *'"text":"invalid"'*) echo '{"text":"{\"answer\":\"secret\"}","toolCalls":[],"inputTokens":12,"outputTokens":2}' ;;
  *'"responseFormat":'*) echo '{"text":"{\"answer\":\"ok\"}","toolCalls":[],"inputTokens":12,"outputTokens":2}' ;;
  *'"text":"structured"'*) echo '{"error":"missing responseFormat"}' ;;
  *'"text":"hello"'*) echo '{"text":"Hello","toolCalls":[],"inputTokens":12,"outputTokens":2}' ;;
  *) echo '{"error":"unexpected request"}' ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _guard = EnvVarGuard::set("CODEX_APPLE_FM_HELPER", helper.as_os_str());

    let provider = codex_model_provider::create_model_provider(
        built_in_model_providers(None).remove("apple-fm").unwrap(),
        Some(std::sync::Arc::new(codex_login::AuthManager::new(
            dir.path().to_path_buf(),
            /*enable_codex_api_key_env*/ false,
        ))),
    );
    for manager in [
        provider.models_manager(dir.path().join("models.json"), None),
        provider.models_manager_without_cache(None),
    ] {
        let catalog = manager
            .raw_model_catalog(
                codex_models_manager::manager::RefreshStrategy::Online,
                codex_http_client::HttpClientFactory::new(
                    codex_http_client::OutboundProxyPolicy::ReqwestDefault,
                ),
            )
            .await;
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(
            (
                catalog.models[0].display_name.as_str(),
                catalog.models[0].context_window
            ),
            ("Apple Intelligence", Some(16384)),
        );
    }

    let server = wiremock::MockServer::start().await;
    let codex = test_codex()
        .with_config(|config| {
            let provider = built_in_model_providers(None).remove("apple-fm").unwrap();
            config.model_provider_id = "apple-fm".to_string();
            config.model_provider = provider;
            config.model = Some("system".to_string());
            config.model_catalog = None;
        })
        .build(&server)
        .await
        .unwrap();
    codex
        .codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "hello".to_string(),
            text_elements: Vec::new(),
        }]))
        .await
        .unwrap();
    let event = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    let EventMsg::TurnComplete(completed) = event else {
        panic!("{event:?}")
    };
    assert_eq!(completed.last_agent_message.as_deref(), Some("Hello"));

    codex
        .codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "structured".to_string(),
                text_elements: Vec::new(),
            }])
            .on_start(TurnStartOptions {
                final_output_json_schema: Some(serde_json::json!({
                    "type": "object",
                    "properties": { "answer": { "type": "string", "maxLength": 2 } },
                    "required": ["answer"],
                    "additionalProperties": false,
                })),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let event = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    let EventMsg::TurnComplete(completed) = event else {
        panic!("{event:?}")
    };
    assert_eq!(
        completed.last_agent_message.as_deref(),
        Some(r#"{"answer":"ok"}"#)
    );

    codex
        .codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "invalid".to_string(),
                text_elements: Vec::new(),
            }])
            .on_start(TurnStartOptions {
                final_output_json_schema: Some(serde_json::json!({
                    "type": "object",
                    "properties": { "answer": { "type": "string", "maxLength": 2 } },
                    "required": ["answer"],
                })),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let event = wait_for_event(&codex.codex, |event| {
        matches!(event, EventMsg::Error(_) | EventMsg::TurnComplete(_))
    })
    .await;
    let EventMsg::Error(error) = event else {
        panic!("{event:?}")
    };
    assert!(
        error.message.contains("invalid structured response"),
        "{error:?}"
    );
    assert!(!error.message.contains("secret"), "{error:?}");
}
