use std::sync::Mutex;

use pretty_assertions::assert_eq;

use super::*;

fn bound() -> BoundCallbackServer {
    BoundCallbackServer::bind(CallbackServerOptions {
        port: 0,
        fallback_port: None,
        callback_path: "/auth/callback".to_string(),
        redirect_host: "127.0.0.1".to_string(),
        provider_name: "Acme".to_string(),
    })
    .expect("bind")
}

async fn get(url: &str) -> (u16, String) {
    let response = crate::default_client::create_client()
        .get(url)
        .send()
        .await
        .expect("request");
    let status = response.status().as_u16();
    (status, response.text().await.expect("body"))
}

#[tokio::test]
async fn only_the_sign_ins_state_completes_it() {
    let server = bound();
    let redirect_uri = server.redirect_uri();
    assert!(
        redirect_uri.starts_with("http://127.0.0.1:"),
        "{redirect_uri}"
    );
    let received = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&received);
    let running = server.serve(
        "state-1".to_string(),
        Box::new(move |code| {
            Box::pin(async move {
                seen.lock().expect("codes").push(code);
                Ok(())
            })
        }),
    );

    let (status, body) = get(&format!("{redirect_uri}?state=other&code=stolen")).await;
    assert_eq!((status, body.as_str()), (400, "State mismatch"));
    let (status, body) = get(&format!("{redirect_uri}?state=state-1&code=code-1")).await;
    assert_eq!(status, 200);
    assert!(body.contains("Signed in to Acme"), "{body}");
    running.wait().await.expect("signed in");
    assert_eq!(*received.lock().expect("codes"), vec!["code-1".to_string()]);
}

#[tokio::test]
async fn a_failed_exchange_or_a_refusal_ends_the_sign_in_with_its_message() {
    let server = bound();
    let redirect_uri = server.redirect_uri();
    let running = server.serve(
        "state-1".to_string(),
        Box::new(|_| Box::pin(async { Err("The <code> was used".to_string()) })),
    );
    let (_, body) = get(&format!("{redirect_uri}?state=state-1&code=code-1")).await;
    assert!(body.contains("The &lt;code&gt; was used"), "{body}");
    let error = running.wait().await.expect_err("failed");
    assert_eq!(error.to_string(), "The <code> was used");

    let server = bound();
    let redirect_uri = server.redirect_uri();
    let running = server.serve(
        "state-1".to_string(),
        Box::new(|_| Box::pin(async { Ok(()) })),
    );
    get(&format!(
        "{redirect_uri}?state=state-1&error=access_denied&error_description=Not+allowed"
    ))
    .await;
    let error = running.wait().await.expect_err("refused");
    assert_eq!(
        (error.kind(), error.to_string()),
        (
            io::ErrorKind::PermissionDenied,
            "Acme refused the sign-in: Not allowed".to_string()
        )
    );
}

#[tokio::test]
async fn a_sign_in_can_be_cancelled() {
    let server = bound();
    let running = server.serve(
        "state-1".to_string(),
        Box::new(|_| Box::pin(async { Ok(()) })),
    );
    running.cancel_handle().notify_one();
    let error = running.wait().await.expect_err("cancelled");
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
}

#[tokio::test]
async fn completed_sign_ins_do_not_leave_a_reusable_browser_connection() {
    let client = crate::default_client::create_client();
    let mut server = bound();
    let port = server.port;
    for attempt in 0..2 {
        let redirect_uri = server.redirect_uri();
        let running = server.serve(
            "state-1".to_string(),
            Box::new(|_| Box::pin(async { Ok(()) })),
        );
        let response = client
            .get(format!("{redirect_uri}?state=state-1&code=code-1"))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .expect("callback on the current sign-in server");
        assert_eq!(
            response
                .headers()
                .get("connection")
                .and_then(|header| header.to_str().ok()),
            Some("close")
        );
        assert!(
            response
                .text()
                .await
                .expect("page")
                .contains("Signed in to Acme")
        );
        running.wait().await.expect("signed in");
        if attempt == 1 {
            break;
        }
        server = BoundCallbackServer::bind(CallbackServerOptions {
            port,
            fallback_port: None,
            callback_path: "/auth/callback".to_string(),
            redirect_host: "127.0.0.1".to_string(),
            provider_name: "Acme".to_string(),
        })
        .expect("reuse the callback port");
    }
}
