use std::time::Duration;

use anyhow::Result;
use app_test_support::TestAppServer;
use app_test_support::to_response;
use codex_app_server_protocol::EnvironmentStatusKind;
use codex_app_server_protocol::EnvironmentStatusParams;
use codex_app_server_protocol::EnvironmentStatusResponse;
use codex_app_server_protocol::JSONRPCResponse;
use codex_app_server_protocol::RequestId;
use pretty_assertions::assert_eq;
use tokio::time::timeout;

const RPC_TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn environment_status_reports_connection_states_with_auto_env() -> Result<()> {
    let mut app_server = TestAppServer::builder().build().await?;
    timeout(RPC_TIMEOUT, app_server.initialize()).await??;
    let auto_environment_id = app_server.auto_env()?.selection().environment_id.clone();
    assert_eq!(
        read_environment_status(&mut app_server, &auto_environment_id).await?,
        EnvironmentStatusResponse {
            status: EnvironmentStatusKind::Ready,
            error: None
        }
    );
    assert_eq!(
        read_environment_status(&mut app_server, "missing").await?,
        EnvironmentStatusResponse {
            status: EnvironmentStatusKind::Unknown,
            error: Some("unknown environment id `missing`".to_string()),
        }
    );
    Ok(())
}

async fn read_environment_status(
    app_server: &mut TestAppServer,
    environment_id: &str,
) -> Result<EnvironmentStatusResponse> {
    let params = EnvironmentStatusParams {
        environment_id: environment_id.to_string(),
    };
    let request_id = app_server
        .send_raw_request("environment/status", Some(serde_json::to_value(params)?))
        .await?;
    let response: JSONRPCResponse = timeout(
        RPC_TIMEOUT,
        app_server.read_stream_until_response_message(RequestId::Integer(request_id)),
    )
    .await??;
    to_response(response)
}
