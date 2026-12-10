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
        let (stream, peer) = tokio::select! {
            _ = ct.cancelled() => return Ok(()),
            accepted = listener.accept() => accepted?,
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

    // Frames in -> lines to the handler.
    let inbound = {
        let writer = writer.clone();
        async move {
            loop {
                match reader.recv().await {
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
    let outbound = {
        let writer = writer.clone();
        async move {
            let mut lines = BufReader::new(bridge_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.is_empty() {
                    continue;
                }
                if writer.lock().await.send(line.as_bytes()).await.is_err() {
                    break;
                }
            }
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
    // When the inbound side ends (close, tamper, replay) everything stops and
    // the socket is dropped.
    let outbound = tokio::spawn(outbound);
    let session = tokio::spawn(session);
    inbound.await;
    let _ = tokio::time::timeout(std::time::Duration::from_millis(200), session).await;
    outbound.abort();
    writer.lock().await.shutdown().await;
    Ok(())
}
