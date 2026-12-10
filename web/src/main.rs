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
    sync::{Arc, Mutex},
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
    /// Also answer requests addressed to this host name or IP (repeatable),
    /// for testing from another machine. Loopback is always accepted. There
    /// is no login: whoever can reach the port can use every tool
    #[arg(long = "allow-host")]
    allow_hosts: Vec<String>,
    /// Address of the MCP server's HTTP endpoint that this backend starts.
    /// Port 0 picks a free one
    #[arg(long, default_value = "127.0.0.1:0")]
    mcp_http_addr: String,
    /// Address of the MCP server's post-quantum channel
    #[arg(long, default_value = "127.0.0.1:0")]
    mcp_pq_addr: String,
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
    /// Addresses the MCP server really listens on (may be 0.0.0.0), as
    /// opposed to `http_url` / `pq_addr`, which are how this backend reaches it.
    mcp_binds: [String; 2],
    /// Host names accepted besides loopback.
    allow_hosts: Vec<String>,
    /// Everything the server child has logged (capped), for the leak check.
    server_log: ServerLog,
    _backend: Backend,
}

type ServerLog = Arc<Mutex<String>>;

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
    http_addr: &str,
    pq_addr: &str,
    allow_hosts: &[String],
) -> anyhow::Result<(Backend, String, String, String, ServerLog)> {
    let mut child = Command::new(bin)
        .arg("--data-dir")
        .arg(data_dir)
        // The child holds the read end of this pipe and stops when it
        // closes, so it cannot outlive this process even if we are killed.
        .arg("--exit-on-stdin-close")
        .args(
            allow_hosts
                .iter()
                .flat_map(|h| ["--allow-host", h.as_str()]),
        )
        .args(["serve", "--http-addr", http_addr, "--pq-addr", pq_addr])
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
    let log = ServerLog::default();
    std::thread::spawn({
        let log = log.clone();
        move || {
            for line in lines.map_while(Result::ok) {
                eprintln!("[pq-mcp] {line}");
                if let Ok(mut log) = log.lock() {
                    if log.len() < 1 << 20 {
                        log.push_str(&line);
                        log.push('\n');
                    }
                }
            }
        }
    });
    // When the server listens on every interface, this backend still reaches
    // it over loopback.
    let local = |addr: Option<String>| addr.unwrap_or_default().replace("0.0.0.0", "127.0.0.1");
    Ok((
        backend,
        local(http),
        local(pq),
        fingerprint.unwrap_or_default(),
        log,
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
        // True only when started with --autotest-report: the page's
        // `?autotest=1` run creates and deletes wallets, so it must never
        // run against a data directory someone uses.
        "autotest": state.autotest_report.is_some(),
        // Copy-and-paste recipe to use this running server from Claude Code.
        "claude_code": {
            "connect": format!("claude mcp add --transport http pqmcp-web {}", state.http_url),
            "remove": "claude mcp remove pqmcp-web",
            "name": "pqmcp-web",
        },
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

fn check(attempt: impl Into<String>, observed: impl Into<String>, ok: bool) -> attacks::Step {
    attacks::Step {
        attempt: attempt.into(),
        observed: observed.into(),
        ok,
    }
}

fn advisory_report(
    id: &'static str,
    title: &'static str,
    attack: &'static str,
    lesson: &'static str,
    target: String,
    started: Instant,
    steps: Vec<attacks::Step>,
) -> attacks::Report {
    attacks::Report {
        id,
        assumptions: &[],
        title,
        attack,
        executed: true,
        defended: !steps.is_empty() && steps.iter().all(|s| s.ok),
        target,
        steps,
        lesson,
        elapsed_ms: started.elapsed().as_millis(),
    }
}

/// ABEL-002: the Abelian wallet printed its root seed when a wallet was
/// created. Here: create a wallet through the server, then look for its
/// mnemonic in every tool output and in the server's log.
async fn advisory_secrets(state: &AppState) -> attacks::Report {
    let started = Instant::now();
    let mut steps = Vec::new();
    let label = format!("advisory-check-{}", std::process::id());
    let outcome: Result<(), String> = async {
        let mut client = McpClient::connect(state.endpoint("pq")?)
            .await
            .map_err(|e| e.to_string())?;
        let mut outputs = String::new();
        let tool = async |client: &mut McpClient, name: &str, args: Value| {
            client.tool(name, args).await.map_err(|e| e.to_string())
        };
        let created = tool(&mut client, "wallet_create", json!({ "label": label })).await?;
        let address = created["address"].as_str().unwrap_or_default().to_string();
        outputs += &created.to_string();
        for (name, args) in [
            ("wallet_get", json!({ "wallet": address })),
            ("wallet_list", json!({})),
            ("sign_message", json!({ "wallet": address, "message": "advisory check" })),
        ] {
            outputs += &tool(&mut client, name, args).await?.to_string();
        }
        let refused = tool(&mut client, "wallet_export_mnemonic", json!({ "wallet": address })).await;
        steps.push(check(
            "ask for the mnemonic without confirm=true",
            match &refused {
                Ok(_) => "the server RETURNED it".to_string(),
                Err(e) => format!("refused: {e}"),
            },
            refused.is_err(),
        ));
        // The one deliberate way out, used here only to know what to look for.
        let exported = tool(
            &mut client,
            "wallet_export_mnemonic",
            json!({ "wallet": address, "confirm": true }),
        )
        .await?;
        let mnemonic = exported["mnemonic"].as_str().unwrap_or_default().to_string();
        let words: Vec<&str> = mnemonic.split(' ').collect();
        let leaked = |text: &str| {
            words.len() != 24 || words.windows(4).any(|w| text.contains(&w.join(" ")))
        };
        steps.push(check(
            "create a wallet, read it back, list wallets, sign: search every output for the mnemonic",
            if leaked(&outputs) {
                "the mnemonic IS in a tool output".to_string()
            } else {
                format!("not present in {} bytes of tool output", outputs.len())
            },
            !leaked(&outputs) && !outputs.contains("\"mnemonic\""),
        ));
        let log = state.server_log.lock().map(|l| l.clone()).unwrap_or_default();
        steps.push(check(
            "search everything the server has logged for the mnemonic",
            if leaked(&log) {
                "the mnemonic IS in the server log".to_string()
            } else {
                format!("not present in {} bytes of log", log.len())
            },
            !leaked(&log),
        ));
        let deleted = tool(&mut client, "wallet_delete", json!({ "wallet": address })).await;
        client.close().await;
        deleted.map(|_| ())
    }
    .await;
    if let Err(e) = outcome {
        steps.push(check("run the check", format!("failed: {e}"), false));
    }
    advisory_report(
        "abel-002",
        "ABEL-002: secrets in output",
        "Abelian's wallet printed root seed material to stdout when a wallet was created. Look for this server's wallet secret anywhere it should not be.",
        "wallet_create returns public keys only. The mnemonic leaves the server through one tool, and only with confirm=true. Nothing secret is logged.",
        format!("live server at {} (pq)", state.pq_addr),
        started,
        steps,
    )
}

/// ABEL-003: Abelian's GetWork RPC had no authentication and no bind
/// restriction. Here: where do the listeners bind, and do they answer a
/// caller that is not local?
async fn advisory_rpc(state: &AppState) -> attacks::Report {
    let started = Instant::now();
    let mut steps = Vec::new();
    let loopback = |addr: &str| {
        addr.parse::<std::net::SocketAddr>()
            .map(|a| a.ip().is_loopback())
            .unwrap_or(false)
    };
    // Judge the addresses the server was told to listen on, not the loopback
    // addresses this backend uses to reach it.
    for (what, addr) in [
        ("HTTP", state.mcp_binds[0].as_str()),
        ("PQ channel", state.mcp_binds[1].as_str()),
    ] {
        steps.push(check(
            format!("where does the {what} listener bind?"),
            if loopback(addr) {
                format!("{addr}: loopback only")
            } else {
                format!("{addr}: reachable from other machines, with no authentication")
            },
            loopback(addr),
        ));
    }
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "advisory-check", "version": "0" } } });
    let http = reqwest::Client::new();
    for (attempt, header_name, value, want_refused) in [
        (
            "control: call the MCP endpoint as a local client",
            "X-Check",
            "local",
            false,
        ),
        (
            "call it with Host: evil.example (DNS rebinding)",
            "Host",
            "evil.example",
            true,
        ),
        (
            "call it from a web page of another site (Origin: http://evil.example)",
            "Origin",
            "http://evil.example",
            true,
        ),
    ] {
        let sent = http
            .post(&state.http_url)
            .header("Accept", "application/json, text/event-stream")
            .header(header_name, value)
            .json(&init)
            .send()
            .await;
        steps.push(match sent {
            Ok(response) => {
                let status = response.status();
                let refused = status == StatusCode::FORBIDDEN;
                check(
                    attempt,
                    if refused {
                        "refused with 403".to_string()
                    } else if status.is_success() {
                        format!("answered with {}", status.as_u16())
                    } else {
                        format!("status {}", status.as_u16())
                    },
                    if want_refused {
                        refused
                    } else {
                        status.is_success()
                    },
                )
            }
            Err(e) => check(attempt, format!("request failed: {e}"), false),
        });
    }
    advisory_report(
        "abel-003",
        "ABEL-003: unauthenticated RPC",
        "Abelian's GetWork RPC had no authentication and no bind restriction. Try to reach this server's RPC as someone who is not a local client.",
        "Listeners bind to loopback by default, and HTTP refuses a foreign Host or Origin. A bearer token (--token) and a client allowlist on the PQ channel (--allow-client) exist but are off here: any local process can call the tools.",
        format!("live server at {}", state.http_url),
        started,
        steps,
    )
}

/// The four findings of Abelian advisory ASA-2026-001, each tried against
/// the running server.
async fn advisory(State(state): State<Arc<AppState>>) -> Json<Value> {
    let fingerprint = match state.fingerprint_bytes() {
        Ok(f) => f,
        Err(e) => return Json(json!({ "ok": false, "error": e })),
    };
    let target = attacks::Target::Tcp {
        addr: state.pq_addr.clone(),
        fingerprint,
    };
    let mut reports = Vec::new();
    for id in ["canonical", "oversize"] {
        match attacks::run(id, &target).await {
            Ok(r) => reports.push(r),
            Err(e) => return Json(json!({ "ok": false, "error": e })),
        }
    }
    // Advisory order: 001 encoding, 002 secrets, 003 RPC, 004 oversize.
    let oversize = reports.pop();
    reports.push(advisory_secrets(&state).await);
    reports.push(advisory_rpc(&state).await);
    reports.extend(oversize);
    let defended = reports.iter().filter(|r| r.defended).count();
    Json(json!({
        "ok": true,
        "advisory": "ASA-2026-001",
        "executed": reports.len(),
        "defended": defended,
        "all_defended": defended == reports.len(),
        "summary": format!("{defended} of {} findings do not reproduce here", reports.len()),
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
async fn local_only(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    if is_local(request.headers(), &state.allow_hosts) {
        next.run(request).await
    } else {
        (StatusCode::FORBIDDEN, "pq-web only serves local pages\n").into_response()
    }
}

fn is_local(headers: &axum::http::HeaderMap, extra_hosts: &[String]) -> bool {
    let get = |name: header::HeaderName| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let host = get(header::HOST);
    let hostname = host.rsplit_once(':').map_or(host, |(h, _)| h);
    let origin = get(header::ORIGIN);
    (matches!(hostname, "localhost" | "127.0.0.1" | "[::1]")
        || extra_hosts.iter().any(|h| h == hostname))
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
        .route("/api/advisory", post(advisory))
        .route("/api/autotest", post(autotest_report))
        .with_state(state.clone())
        .fallback_service(files)
        .layer(middleware::from_fn_with_state(state, local_only))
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
    let (backend, http_url, pq_addr, fingerprint, server_log) = start_mcp_server(
        &server_bin,
        &data_dir,
        &cli.mcp_http_addr,
        &cli.mcp_pq_addr,
        &cli.allow_hosts,
    )?;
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
        mcp_binds: [cli.mcp_http_addr.clone(), cli.mcp_pq_addr.clone()],
        allow_hosts: cli.allow_hosts.clone(),
        server_log,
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
