# codex-app-server-client

`RemoteAppServerClient` connects to an external app-server over WebSocket or a
Unix socket. It performs the initialize handshake, correlates JSON-RPC requests
and responses, and delivers server requests and notifications through its event
queue. Callers can submit answers with `resolve_server_request` or reject a request
with `reject_server_request`.

`request_typed` distinguishes transport, server, and response-decoding errors.
`shutdown` closes the connection and joins the transport task within its existing
timeout. The crate retains external Codex wire compatibility for the later bridge;
the bridge itself is outside the current milestone.
