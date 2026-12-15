use std::time::Duration;

use anyhow::Result;
use app_test_support::TestAppServer;
use codex_app_server_protocol::DesktopDriverAttachResponse;
use codex_app_server_protocol::JSONRPCError;
use codex_app_server_protocol::RequestId;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

#[tokio::test]
async fn jt_app_names_itself_and_its_desktop_driver_by_an_absolute_socket() -> Result<()> {
    let codex_home = TempDir::new()?;
    let mut server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .without_auto_env()
        .build_initialized_with_timeout(DEFAULT_TIMEOUT)
        .await?;
    let socket = codex_home.path().join("cua").join("driver.sock");
    let helper = codex_home.path().join("desktop").join("helper.sock");

    let attached = server
        .send_request(
            "desktop/driver/attach",
            Some(json!({
                "socket": socket.display().to_string(),
                "helperSocket": helper.display().to_string(),
                "bundleId": "com.jtwingman.jt",
                "pid": 4242,
            })),
        )
        .await?;
    let attached: DesktopDriverAttachResponse =
        timeout(DEFAULT_TIMEOUT, server.read_response(attached)).await??;
    // A JT.app that runs no driver still names itself.
    let without_driver = server
        .send_request(
            "desktop/driver/attach",
            Some(json!({ "bundleId": "com.jtwingman.jt", "pid": 4242 })),
        )
        .await?;
    let without_driver: DesktopDriverAttachResponse =
        timeout(DEFAULT_TIMEOUT, server.read_response(without_driver)).await??;
    let relative = server
        .send_request(
            "desktop/driver/attach",
            Some(json!({
                "socket": "cua/driver.sock",
                "bundleId": "com.jtwingman.jt",
                "pid": 4242,
            })),
        )
        .await?;
    let refused: JSONRPCError = timeout(
        DEFAULT_TIMEOUT,
        server.read_stream_until_error_message(RequestId::Integer(relative)),
    )
    .await??;
    let relative_helper = server
        .send_request(
            "desktop/driver/attach",
            Some(json!({
                "helperSocket": "desktop/helper.sock",
                "bundleId": "com.jtwingman.jt",
                "pid": 4242,
            })),
        )
        .await?;
    let refused_helper: JSONRPCError = timeout(
        DEFAULT_TIMEOUT,
        server.read_stream_until_error_message(RequestId::Integer(relative_helper)),
    )
    .await??;
    // An attach that does not say which process is JT.app is not taken.
    let anonymous = server
        .send_request(
            "desktop/driver/attach",
            Some(json!({ "socket": socket.display().to_string() })),
        )
        .await?;
    let anonymous: JSONRPCError = timeout(
        DEFAULT_TIMEOUT,
        server.read_stream_until_error_message(RequestId::Integer(anonymous)),
    )
    .await??;

    assert_eq!(
        (
            attached,
            without_driver,
            refused.error.message,
            refused_helper.error.message,
            anonymous.error.message.contains("bundleId")
        ),
        (
            DesktopDriverAttachResponse {},
            DesktopDriverAttachResponse {},
            "the desktop driver's socket must be an absolute path: cua/driver.sock".to_string(),
            "the desktop helper's socket must be an absolute path: desktop/helper.sock".to_string(),
            true,
        )
    );
    Ok(())
}
