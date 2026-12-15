use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use app_test_support::TestAppServer;
use codex_app_server_protocol::DelegationListResponse;
use codex_app_server_protocol::DelegationStatus;
use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus as RecordStatus;
use codex_executor::DelegationStore;
use codex_executor::Strategy;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

#[tokio::test]
async fn delegation_list_shows_the_data_folders_codex_work() -> Result<()> {
    let codex_home = TempDir::new()?;
    let store = DelegationStore::new(codex_home.path().join("delegations"));
    let finished = DelegationRecord {
        conversation_id: Some("thread-1".to_string()),
        status: RecordStatus::Idle,
        last_message: Some("The build passes.".to_string()),
        ..DelegationRecord::new(
            "codex",
            PathBuf::from("/work"),
            "Fix the build".to_string(),
            Strategy::Execute,
        )
    };
    store.save(&finished)?;

    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let all = server
        .send_request("delegation/list", Some(serde_json::json!({})))
        .await?;
    let all: DelegationListResponse = timeout(DEFAULT_TIMEOUT, server.read_response(all)).await??;
    let open = server
        .send_request("delegation/list", Some(serde_json::json!({ "open": true })))
        .await?;
    let open: DelegationListResponse =
        timeout(DEFAULT_TIMEOUT, server.read_response(open)).await??;

    assert_eq!(all.data.len(), 1);
    let listed = &all.data[0];
    assert_eq!(
        (
            listed.id.as_str(),
            listed.thread_id.as_deref(),
            listed.instruction.as_str(),
            listed.status,
            listed.last_message.as_deref(),
        ),
        (
            finished.id.as_str(),
            Some("thread-1"),
            "Fix the build",
            DelegationStatus::Idle,
            Some("The build passes."),
        )
    );
    assert_eq!(all.next_cursor, None);
    assert_eq!(open.data, Vec::new());
    Ok(())
}
