//! pq-web: web UI backend for testing pq-mcp.
//!
//! The browser never talks to the MCP server. It calls this backend, which
//! is an MCP client (the same wire-level client as `pq-cli`) and reaches the
//! server over the transport the user picks: stdio, HTTP or the PQ channel.
#![forbid(unsafe_code)]

use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Instant,
};

use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use clap::Parser;
use pq_cli::{client::Endpoint, selftest, ClientError, McpClient};
use pq_mcp::{attacks, channel::ServerPin, store::Store};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Parser)]
#[command(name = "pq-web", version, about = "Web UI for testing pq-mcp")]
struct Cli {
    /// Listen address of the web UI. Loopback only: the UI can export mnemonics
    #[arg(long, default_value = "127.0.0.1:8080")]
    addr: String,
    /// Data directory [default: $PQSTUDY_HOME or ~/.postquantumstudy]
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Built frontend (output of `trunk build` in web/frontend)
    #[arg(long, default_value = "web/frontend/dist")]
    dist: PathBuf,
    /// pq-mcp binary [default: next to this binary]
    #[arg(long)]
    server: Option<PathBuf>,
    /// Testing only: accept the page's `?autotest=1` result on
    /// POST /api/autotest and write it to this file
    #[arg(long)]
    autotest_report: Option<PathBuf>,
}

/// The `pq-mcp serve` child this backend started, killed on drop.
struct Backend {
    child: Child,
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct AppState {
    server_bin: PathBuf,
    data_dir: PathBuf,
    http_url: String,
    pq_addr: String,
    fingerprint: String,
    autotest_report: Option<PathBuf>,
    _backend: Backend,
}

impl AppState {
    fn endpoint(&self, transport: &str) -> Result<Endpoint, String> {
        match transport {
            "stdio" => Ok(Endpoint::Stdio {
                program: self.server_bin.clone(),
                args: vec![
                    "--data-dir".into(),
                    self.data_dir.display().to_string(),
                    "stdio".into(),
                ],
            }),
            "http" => Ok(Endpoint::Http {
                url: self.http_url.clone(),
                token: None,
            }),
            "pq" => Ok(Endpoint::Pq {
                addr: self.pq_addr.clone(),
                pin: self.pin()?,
                identity: None,
            }),
            other => Err(format!(
                "unknown transport {other:?}; use stdio, http or pq"
            )),
        }
    }

    fn fingerprint_bytes(&self) -> Result<[u8; 32], String> {
        hex::decode(&self.fingerprint)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| "bad server fingerprint".to_string())
    }

    fn pin(&self) -> Result<ServerPin, String> {
        Ok(ServerPin::Fingerprint(self.fingerprint_bytes()?))
    }
}

/// Start `pq-mcp serve` on free loopback ports and read its addresses.
fn start_mcp_server(
    bin: &PathBuf,
    data_dir: &PathBuf,
) -> anyhow::Result<(Backend, String, String, String)> {
    let mut child = Command::new(bin)
        .arg("--data-dir")
        .arg(data_dir)
        // The child holds the read end of this pipe and stops when it
        // closes, so it cannot outlive this process even if we are killed.
        .arg("--exit-on-stdin-close")
        .args([
            "serve",
            "--http-addr",
            "127.0.0.1:0",
            "--pq-addr",
            "127.0.0.1:0",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            anyhow::anyhow!(
                "cannot start {}: {e} (run `cargo build` first)",
                bin.display()
            )
        })?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("no stderr"))?;
    let backend = Backend { child };
    let mut lines = BufReader::new(stderr).lines();
    let (mut http, mut pq, mut fingerprint) = (None, None, None);
    while http.is_none() || pq.is_none() {
        let line = lines
            .next()
            .ok_or_else(|| anyhow::anyhow!("pq-mcp exited before listening"))??;
        if let Some(rest) = line.strip_prefix("pq-mcp http listening on ") {
            http = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("pq-mcp pq listening on ") {
            let mut parts = rest.split_whitespace();
            pq = parts.next().map(str::to_string);
            fingerprint = parts.nth(1).map(str::to_string);
        } else {
            eprintln!("[pq-mcp] {line}");
        }
    }
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            eprintln!("[pq-mcp] {line}");
        }
    });
    Ok((
        backend,
        http.unwrap_or_default(),
        pq.unwrap_or_default(),
        fingerprint.unwrap_or_default(),
    ))
}

fn rpc_error(e: &ClientError) -> Value {
    match e {
        ClientError::Rpc {
            code,
            message,
            data,
        } => json!({ "code": code, "message": message, "data": data }),
        ClientError::Transport(message) => json!({ "code": null, "message": message }),
    }
}

async fn status(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "data_dir": state.data_dir.display().to_string(),
        "transports": {
            "stdio": { "target": format!("{} stdio", state.server_bin.display()), "post_quantum": false },
            "http": { "target": state.http_url, "post_quantum": false },
            "pq": { "target": state.pq_addr, "post_quantum": true, "server_fingerprint": state.fingerprint },
        },
        "crack_demos": attacks::DEMOS,
    }))
}

#[derive(Deserialize)]
struct RpcBody {
    transport: String,
    method: String,
    #[serde(default)]
    params: Value,
}

/// One JSON-RPC request on a fresh MCP session over the chosen transport.
async fn rpc(State(state): State<Arc<AppState>>, Json(body): Json<RpcBody>) -> Json<Value> {
    let started = Instant::now();
    let endpoint = match state.endpoint(&body.transport) {
        Ok(e) => e,
        Err(e) => return Json(json!({ "ok": false, "error": { "code": null, "message": e } })),
    };
    let mut client = match McpClient::connect(endpoint).await {
        Ok(c) => c,
        Err(e) => return Json(json!({ "ok": false, "error": rpc_error(&e) })),
    };
    let connect_ms = started.elapsed().as_secs_f64() * 1000.0;
    // A progress token makes long tools (crack_run all) report progress.
    let outcome = if body.method == "tools/call" {
        let params = if body.params.is_object() {
            body.params
        } else {
            json!({})
        };
        client.request_with_progress(&body.method, params).await
    } else {
        client.request(&body.method, body.params).await
    };
    // Collect what arrived with the response, then give trailing log
    // notifications a moment to arrive.
    let mut notifications = Vec::new();
    while let Some(n) = client
        .next_notification(std::time::Duration::from_millis(60))
        .await
    {
        notifications.push(n);
        if notifications.len() >= 200 {
            break;
        }
    }
    let server_key = client.server_key.as_ref().map(|k| k.fingerprint_hex());
    let server = client.server.clone();
    client.close().await;
    let mut out = json!({
        "transport": body.transport,
        "notifications": notifications,
        "server_key": server_key,
        "server": server,
        "connect_ms": connect_ms,
        "total_ms": started.elapsed().as_secs_f64() * 1000.0,
    });
    match outcome {
        Ok(result) => {
            out["ok"] = json!(true);
            out["result"] = result;
        }
        Err(e) => {
            out["ok"] = json!(false);
            out["error"] = rpc_error(&e);
        }
    }
    Json(out)
}

#[derive(Deserialize)]
struct TransportBody {
    transport: String,
}

async fn run_selftest(
    State(state): State<Arc<AppState>>,
    Json(body): Json<TransportBody>,
) -> Json<Value> {
    let endpoint = match state.endpoint(&body.transport) {
        Ok(e) => e,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    match McpClient::connect(endpoint).await {
        Ok(mut client) => {
            let checks = selftest::run(&mut client).await;
            client.close().await;
            let failed = checks.iter().filter(|c| !c.pass).count();
            Json(
                json!({ "ok": failed == 0, "transport": body.transport, "failed": failed, "checks": checks }),
            )
        }
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

#[derive(Deserialize)]
struct CrackBody {
    demo: String,
}

/// Crack demos against the live PQ listener: this backend is the attacker.
async fn crack_live(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CrackBody>,
) -> Json<Value> {
    let fingerprint = match state.fingerprint_bytes() {
        Ok(f) => f,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    let target = attacks::Target::Tcp {
        addr: state.pq_addr.clone(),
        fingerprint,
    };
    let reports = if body.demo == "all" {
        attacks::run_all(&target).await
    } else {
        match attacks::run(&body.demo, &target).await {
            Ok(r) => vec![r],
            Err(e) => return Json(json!({ "ok": false, "error": e })),
        }
    };
    let executed = reports.iter().filter(|r| r.executed).count();
    let defended = reports.iter().filter(|r| r.executed && r.defended).count();
    Json(json!({
        "ok": true,
        "summary": format!("{defended} of {executed} executed attacks were refused"),
        "executed": executed,
        "defended": defended,
        "all_defended": executed == defended,
        "reports": reports,
    }))
}

/// Testing hook, off unless `--autotest-report` is given.
async fn autotest_report(State(state): State<Arc<AppState>>, body: String) -> StatusCode {
    match &state.autotest_report {
        Some(path) if std::fs::write(path, body).is_ok() => StatusCode::NO_CONTENT,
        Some(_) => StatusCode::INTERNAL_SERVER_ERROR,
        None => StatusCode::NOT_FOUND,
    }
}

/// The UI can read wallets and export mnemonics, so only this machine's own
/// pages may call it: `Host` must be a loopback name (DNS rebinding) and a
/// browser `Origin`, when present, must be this same host.
async fn local_only(request: Request, next: Next) -> Response {
    if is_local(request.headers()) {
        next.run(request).await
    } else {
        (StatusCode::FORBIDDEN, "pq-web only serves local pages\n").into_response()
    }
}

fn is_local(headers: &axum::http::HeaderMap) -> bool {
    let get = |name: header::HeaderName| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let host = get(header::HOST);
    let hostname = host.rsplit_once(':').map_or(host, |(h, _)| h);
    let origin = get(header::ORIGIN);
    matches!(hostname, "localhost" | "127.0.0.1" | "[::1]")
        && (origin.is_empty() || origin == format!("http://{host}"))
}

fn router(state: Arc<AppState>, dist: PathBuf) -> Router {
    let index = dist.join("index.html");
    let files = tower_http::services::ServeDir::new(&dist)
        .fallback(tower_http::services::ServeFile::new(index));
    Router::new()
        .route("/api/status", get(status))
        .route("/api/rpc", post(rpc))
        .route("/api/selftest", post(run_selftest))
        .route("/api/crack", post(crack_live))
        .route("/api/autotest", post(autotest_report))
        .with_state(state)
        .fallback_service(files)
        .layer(middleware::from_fn(local_only))
}

/// Ctrl-C or SIGTERM.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let data_dir = Store::resolve_dir(cli.data_dir).map_err(anyhow::Error::msg)?;
    Store::open(&data_dir).map_err(anyhow::Error::msg)?;
    let server_bin = cli.server.unwrap_or_else(pq_cli::sibling_server_binary);
    let (backend, http_url, pq_addr, fingerprint) = start_mcp_server(&server_bin, &data_dir)?;
    if !cli.dist.join("index.html").is_file() {
        eprintln!(
            "warning: {} has no index.html; build the frontend with `make web-build` (trunk). The API still works.",
            cli.dist.display()
        );
    }
    let state = Arc::new(AppState {
        server_bin,
        data_dir,
        http_url,
        pq_addr,
        fingerprint,
        autotest_report: cli.autotest_report,
        _backend: backend,
    });
    let listener = tokio::net::TcpListener::bind(&cli.addr).await?;
    eprintln!("pq-web listening on http://{}", listener.local_addr()?);
    eprintln!("  mcp http : {}", state.http_url);
    eprintln!(
        "  mcp pq   : {} (fingerprint {})",
        state.pq_addr, state.fingerprint
    );
    axum::serve(listener, router(state, cli.dist))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}
