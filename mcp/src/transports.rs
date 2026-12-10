//! The three ways to reach the handler: stdio, Streamable HTTP, and the
//! post-quantum channel over TCP.

use std::sync::Arc;

use rmcp::{
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    ServiceExt,
};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

use crate::{
    channel::{self, ChannelConfig, ClientPolicy, Identity},
    server::{App, PqServer, TransportKind},
};

/// Serve one session on stdin/stdout. stdout carries only JSON-RPC.
pub async fn serve_stdio(app: Arc<App>) -> anyhow::Result<()> {
    let service = PqServer::new(app, TransportKind::Stdio)
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}

/// What to do with an outgoing message that does not fit in one frame.
#[derive(Debug, PartialEq)]
enum Oversized {
    /// A reply to one request: send this error under the same id instead.
    Answer(String),
    /// A notification: nobody waits for it.
    Drop,
    /// Anything else (a batch, a request from the server, junk): a caller is
    /// waiting and cannot be answered, so the session has to end.
    Close,
}

fn oversized(line: &str) -> Oversized {
    let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
        return Oversized::Close;
    };
    let id = message.get("id").filter(|id| !id.is_null());
    match (message.get("method").is_some(), id) {
        (true, None) => Oversized::Drop,
        (false, Some(id)) => {
            let error = serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32603,
                    "message": format!(
                        "the reply is {} bytes, more than one frame of the PQ channel can carry ({} bytes); ask for less",
                        line.len(),
                        crate::channel::record::MAX_PLAINTEXT
                    ),
                },
            })
            .to_string();
            // An absurdly long id would make the error too large as well.
            if error.len() <= crate::channel::record::MAX_PLAINTEXT {
                Oversized::Answer(error)
            } else {
                Oversized::Close
            }
        }
        _ => Oversized::Close,
    }
}

/// Build the HTTP router: `POST/GET/DELETE /mcp` and `GET /health`.
///
/// Sessions (`Mcp-Session-Id`) are kept for clients on protocol 2025-11-25
/// and earlier; 2026-07-28 clients are served statelessly. `Host` must be a
/// loopback name and a browser `Origin` must be local (DNS rebinding).
pub fn http_router(app: Arc<App>, token: Option<String>, ct: CancellationToken) -> axum::Router {
    let mut hosts: Vec<String> = ["localhost", "127.0.0.1", "::1"].map(String::from).into();
    let mut origins: Vec<String> = ["http://localhost:*", "http://127.0.0.1:*", "http://[::1]:*"]
        .map(String::from)
        .into();
    for host in &app.allowed_hosts {
        hosts.push(host.clone());
        origins.push(format!("http://{host}:*"));
    }
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(hosts)
        .with_allowed_origins(origins)
        .with_cancellation_token(ct);
    let service: StreamableHttpService<PqServer, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(PqServer::new(app.clone(), TransportKind::Http)),
        Default::default(),
        config,
    );
    let mcp = axum::Router::new().nest_service("/mcp", service);
    let mcp = match token {
        Some(token) => mcp.layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let expected = format!("Bearer {token}");
                async move {
                    let given = request
                        .headers()
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    use subtle::ConstantTimeEq;
                    if bool::from(given.as_bytes().ct_eq(expected.as_bytes())) {
                        next.run(request).await
                    } else {
                        axum::response::IntoResponse::into_response((
                            axum::http::StatusCode::UNAUTHORIZED,
                            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
                            "missing or wrong bearer token\n",
                        ))
                    }
                }
            },
        )),
        None => mcp,
    };
    mcp.route(
        "/health",
        axum::routing::get(|| async { axum::Json(json!({ "ok": true, "server": "pq-mcp" })) }),
    )
}

pub async fn serve_http(
    listener: TcpListener,
    app: Arc<App>,
    token: Option<String>,
    ct: CancellationToken,
) -> anyhow::Result<()> {
    let router = http_router(app, token, ct.clone());
    axum::serve(listener, router)
        .with_graceful_shutdown(async move { ct.cancelled_owned().await })
        .await?;
    Ok(())
}

/// Options of the PQ channel listener.
pub struct PqOptions {
    pub identity: Arc<Identity>,
    pub policy: ClientPolicy,
    pub config: ChannelConfig,
}

/// Accept TCP connections and serve MCP over the post-quantum channel.
pub async fn serve_pq(
    listener: TcpListener,
    app: Arc<App>,
    options: PqOptions,
    ct: CancellationToken,
) -> anyhow::Result<()> {
    let options = Arc::new(options);
    loop {
        let accepted = tokio::select! {
            _ = ct.cancelled() => return Ok(()),
            accepted = listener.accept() => accepted,
        };
        // A failed accept is about one connection (the peer reset it while
        // queued, or the process is out of file descriptors for a moment).
        // It must not end the listener, and with it every later session.
        let (stream, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(e) => {
                tracing::warn!("pq listener: accept failed: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        let (app, options) = (app.clone(), options.clone());
        tokio::spawn(async move {
            match serve_pq_connection(stream, app, &options).await {
                Ok(()) => tracing::info!(%peer, "pq session ended"),
                // The peer gets no detail: on any failure the socket just closes.
                Err(e) => tracing::warn!(%peer, "pq session refused or aborted: {e}"),
            }
        });
    }
}

fn parse_error() -> Vec<u8> {
    json!({
        "jsonrpc": "2.0",
        "id": null,
        "error": { "code": -32700, "message": "Parse error: frame is not valid JSON" },
    })
    .to_string()
    .into_bytes()
}

/// One connection: handshake, then one JSON-RPC message per encrypted frame.
///
/// The SDK reads newline-delimited JSON from a byte stream, so each decrypted
/// frame is parsed here first and re-serialized on one line. That gives the
/// handler exactly one interpretation of every frame, and lets a frame that
/// is not JSON be answered with -32700 without ending the session.
async fn serve_pq_connection<S>(stream: S, app: Arc<App>, options: &PqOptions) -> anyhow::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let handshake = channel::accept(stream, &options.identity, &options.policy, options.config);
    let (mut reader, writer, client) =
        tokio::time::timeout(std::time::Duration::from_secs(10), handshake)
            .await
            .map_err(|_| anyhow::anyhow!("handshake timed out"))??;
    tracing::info!(
        client = client
            .map(|k| k.fingerprint_hex())
            .unwrap_or_else(|| "anonymous".into()),
        "pq handshake complete"
    );
    let writer = Arc::new(Mutex::new(writer));

    let (handler_side, bridge_side) = tokio::io::duplex(channel::MAX_FRAME);
    let (bridge_read, mut bridge_write) = tokio::io::split(bridge_side);

    // Set by whichever direction fails; both directions stop when it is.
    let closed = CancellationToken::new();

    // Frames in -> lines to the handler.
    let inbound = {
        let writer = writer.clone();
        let closed = closed.clone();
        async move {
            loop {
                let received = tokio::select! {
                    _ = closed.cancelled() => break,
                    received = reader.recv() => received,
                };
                match received {
                    Ok(Some(frame)) => match serde_json::from_slice::<Value>(&frame) {
                        Ok(value) => {
                            let mut line = value.to_string().into_bytes();
                            line.push(b'\n');
                            if bridge_write.write_all(&line).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => {
                            if writer.lock().await.send(&parse_error()).await.is_err() {
                                break;
                            }
                        }
                    },
                    Ok(None) => break,
                    Err(e) => {
                        tracing::warn!("closing pq session: {e}");
                        break;
                    }
                }
            }
            // Dropping bridge_write ends the handler's input.
        }
    };
    // Lines from the handler -> frames out.
    //
    // A reply too large for one frame is replaced by an error under the same
    // id, so the client learns why and the session goes on. If the socket
    // itself fails, the whole session ends: stopping only this direction
    // would leave a client waiting for ever for answers.
    let outbound = {
        let writer = writer.clone();
        let closed = closed.clone();
        async move {
            let mut lines = BufReader::new(bridge_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.is_empty() {
                    continue;
                }
                // A reply too big for one frame cannot be sent. Tell the
                // client so, under the same id, and keep the session.
                let line = if line.len() > crate::channel::record::MAX_PLAINTEXT {
                    match oversized(&line) {
                        Oversized::Answer(error) => error,
                        // Nobody is waiting for a notification.
                        Oversized::Drop => {
                            tracing::warn!(
                                bytes = line.len(),
                                "dropped a notification too large for one frame"
                            );
                            continue;
                        }
                        // A batch, or a request of the server's own: someone
                        // is waiting and cannot be told. A closed connection
                        // is the one signal every client understands.
                        Oversized::Close => {
                            closed.cancel();
                            return Err(crate::channel::ChannelError::FrameTooLarge(line.len()));
                        }
                    }
                } else {
                    line
                };
                if let Err(e) = writer.lock().await.send(line.as_bytes()).await {
                    closed.cancel();
                    return Err(e);
                }
            }
            Ok(())
        }
    };
    let session = async move {
        match PqServer::new(app, TransportKind::PqChannel)
            .serve(handler_side)
            .await
        {
            Ok(service) => {
                let _ = service.waiting().await;
            }
            Err(e) => tracing::debug!("mcp session did not initialize: {e}"),
        }
    };
    // When the inbound side ends (close, tamper, replay, or a send that
    // failed) everything stops and the socket is dropped.
    let mut outbound = tokio::spawn(outbound);
    let session = tokio::spawn(session);
    inbound.await;
    let _ = tokio::time::timeout(std::time::Duration::from_millis(200), session).await;
    // If the outbound side is what ended the session, it has finished and
    // its error is the reason to report; otherwise it is stopped here.
    let sent = if closed.is_cancelled() {
        (&mut outbound).await.unwrap_or(Ok(()))
    } else {
        outbound.abort();
        Ok(())
    };
    writer.lock().await.shutdown().await;
    sent.map_err(|e| anyhow::anyhow!("a reply could not be sent, session closed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{channel::ServerPin, store::Store, wallet::Wallet};
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(30);

    #[test]
    fn what_happens_to_a_message_too_large_to_send() {
        let big = "x".repeat(40);
        // A reply: the caller gets an error under its id.
        let reply = json!({ "jsonrpc": "2.0", "id": 7, "result": big }).to_string();
        let Oversized::Answer(error) = oversized(&reply) else {
            panic!("a reply must be answered");
        };
        let error: Value = serde_json::from_str(&error).unwrap();
        assert_eq!(error["id"], 7);
        assert_eq!(error["error"]["code"], -32603);
        // A notification: dropped, nobody waits.
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": big });
        assert_eq!(oversized(&note.to_string()), Oversized::Drop);
        // A batch, a request of the server's own, a reply without an id, and
        // junk: a caller waits and cannot be told, so the session must end.
        for other in [
            json!([{ "jsonrpc": "2.0", "id": 1, "result": big }]),
            json!({ "jsonrpc": "2.0", "id": 9, "method": "sampling/createMessage" }),
            json!({ "jsonrpc": "2.0", "id": null, "result": big }),
        ] {
            assert_eq!(oversized(&other.to_string()), Oversized::Close, "{other}");
        }
        assert_eq!(oversized("not json"), Oversized::Close);
    }

    /// A reply too large for one frame cannot be delivered. The client gets
    /// an error under the id of its request, and the session stays usable.
    #[tokio::test]
    async fn a_reply_over_the_frame_limit_becomes_an_error_the_client_can_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .add_wallet(&Wallet::from_entropy(&[1; 32]), Some("alice"))
            .unwrap();
        let identity = Arc::new(Identity::generate().unwrap());
        let pin = ServerPin::Fingerprint(identity.public().fingerprint());
        let options = PqOptions {
            identity,
            policy: ClientPolicy::AllowAny,
            config: ChannelConfig::default(),
        };
        let (client_side, server_side) = tokio::io::duplex(1 << 16);
        let server = tokio::spawn(async move {
            serve_pq_connection(server_side, Arc::new(App::new(store)), &options).await
        });

        let (mut reader, mut writer, _) = tokio::time::timeout(
            WAIT,
            channel::connect(client_side, &pin, None, ChannelConfig::default()),
        )
        .await
        .expect("handshake in time")
        .unwrap();
        let send = |v: Value| v.to_string().into_bytes();
        writer
            .send(&send(json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "t", "version": "0" } },
            })))
            .await
            .unwrap();
        let hello = tokio::time::timeout(WAIT, reader.recv())
            .await
            .expect("initialize answered in time")
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&hello).contains("serverInfo"));
        writer
            .send(&send(
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            ))
            .await
            .unwrap();

        // A small call works: the session is healthy before the big one.
        writer
            .send(&send(json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "wallet_list", "arguments": {} },
            })))
            .await
            .unwrap();
        let listed = tokio::time::timeout(WAIT, reader.recv())
            .await
            .expect("wallet_list answered in time")
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&listed).contains("alice"));

        // The envelope comes back in hex, twice the size of the plaintext:
        // a request that fits in a frame, a reply that does not.
        let plaintext = "x".repeat(channel::record::MAX_PLAINTEXT * 6 / 10);
        writer
            .send(&send(json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": { "name": "envelope_seal",
                            "arguments": { "recipient": "alice", "context": "c", "plaintext": plaintext } },
            })))
            .await
            .unwrap();
        // The reply does not fit in a frame. The client is told so, under
        // the id of its request, and the session goes on.
        let answer = tokio::time::timeout(WAIT, reader.recv())
            .await
            .expect("an answer must arrive, not a hang")
            .expect("the session must stay open")
            .expect("a frame, not end of stream");
        let answer: Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer["id"], 3, "{answer}");
        assert_eq!(answer["error"]["code"], -32603);
        assert!(
            answer["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("more than one frame")),
            "{answer}"
        );
        // Still usable afterwards.
        writer
            .send(&send(json!({
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": { "name": "wallet_list", "arguments": {} },
            })))
            .await
            .unwrap();
        let again = tokio::time::timeout(WAIT, reader.recv())
            .await
            .expect("answered in time")
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&again).contains("alice"));
        drop(writer);
        drop(reader);
        let _ = tokio::time::timeout(WAIT, server).await;
    }

    /// The web backend opens one HTTP session per request. Each one must be
    /// forgotten when it is closed, or the server's lists grow for ever.
    #[tokio::test]
    async fn closed_http_sessions_are_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(App::new(Store::open(dir.path()).unwrap()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let ct = CancellationToken::new();
        let server = tokio::spawn(serve_http(listener, app.clone(), None, ct.clone()));
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let post = |session: Option<String>, body: Value| {
            let mut request = http
                .post(&url)
                .timeout(WAIT)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .header("Mcp-Protocol-Version", "2025-06-18")
                .body(body.to_string());
            if let Some(id) = session {
                request = request.header("Mcp-Session-Id", id);
            }
            request.send()
        };
        let eventually = |what: &'static str, want: (usize, usize)| {
            let app = app.clone();
            async move {
                let deadline = tokio::time::Instant::now() + WAIT;
                while app.session_counts() != want {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "{what}: {:?}, expected {want:?}",
                        app.session_counts()
                    );
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        };

        for round in 0..12 {
            let opened = post(
                None,
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": { "name": "t", "version": "0" } },
                }),
            )
            .await
            .unwrap();
            assert_eq!(opened.status().as_u16(), 200);
            let session = opened
                .headers()
                .get("mcp-session-id")
                .expect("a session id")
                .to_str()
                .unwrap()
                .to_string();
            let _ = opened.bytes().await;
            let ready = post(
                Some(session.clone()),
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            )
            .await
            .unwrap();
            assert!(ready.status().is_success(), "{}", ready.status());
            let subscribed = post(
                Some(session.clone()),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/subscribe",
                        "params": { "uri": crate::server::WALLETS_URI } }),
            )
            .await
            .unwrap();
            assert!(subscribed.status().is_success());
            let _ = subscribed.bytes().await;
            eventually("session registered", (1, 1)).await;

            // The client closes its session, as the web backend does.
            let closed = http
                .delete(&url)
                .timeout(WAIT)
                .header("Mcp-Session-Id", session)
                .send()
                .await
                .unwrap();
            assert!(
                closed.status().is_success(),
                "round {round}: {}",
                closed.status()
            );
            eventually("session forgotten", (0, 0)).await;
        }
        ct.cancel();
        let _ = tokio::time::timeout(WAIT, server).await;
    }
}
