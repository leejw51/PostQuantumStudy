//! pq-web: web UI backend for testing pq-mcp.
//!
//! The browser never talks to the MCP server. It calls this backend, which
//! is an MCP client (the same wire-level client as `pq-cli`) and reaches the
//! server over the transport the user picks: stdio, HTTP or the PQ channel.
#![forbid(unsafe_code)]

use std::{
    io::{BufRead, BufReader},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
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
    /// Addresses the MCP server reports it listens on (HTTP, PQ; may be
    /// 0.0.0.0), as opposed to `http_url` / `pq_addr`, which are how this
    /// backend reaches it.
    mcp_binds: [String; 2],
    /// Host names accepted besides loopback.
    allow_hosts: Vec<String>,
    /// The newest part of what the server child has logged, for the leak check.
    server_log: ServerLog,
    /// Held for the length of one ABEL-002 check. Each run first removes
    /// wallets an interrupted run left behind, which would also remove the
    /// wallet of a run still in progress.
    advisory_turn: tokio::sync::Mutex<()>,
    _backend: Backend,
}

type ServerLog = Arc<Mutex<LogTail>>;

/// Most of the child's log that is kept, in bytes.
const LOG_TAIL_BYTES: usize = 1 << 20;

/// The newest lines of a log, up to a size. Old lines go, new ones are
/// always taken: a check that searches the log for a secret has to see what
/// was logged last, not only what was logged first.
#[derive(Default)]
struct LogTail {
    text: String,
    /// Bytes dropped from the front so far.
    discarded: u64,
}

impl LogTail {
    /// Append a line, then drop whole lines from the front down to `limit`
    /// bytes. The newest line stays even if it alone is longer.
    fn push(&mut self, line: &str, limit: usize) {
        let newest = self.text.len();
        self.text.push_str(line);
        self.text.push('\n');
        let excess = self.text.len().saturating_sub(limit);
        if excess == 0 {
            return;
        }
        // The first line end at or after `excess`, but not past the newest line.
        let cut = self.text.as_bytes()[..newest]
            .iter()
            .skip(excess.saturating_sub(1))
            .position(|b| *b == b'\n')
            .map_or(newest, |at| excess.saturating_sub(1) + at + 1);
        self.text.drain(..cut);
        self.discarded += cut as u64;
    }
}

/// The socket address in what the server printed: `127.0.0.1:8788` or
/// `http://127.0.0.1:8787/mcp`.
fn printed_socket(printed: &str) -> Option<SocketAddr> {
    let bare = printed.strip_prefix("http://").unwrap_or(printed);
    bare.split('/').next()?.parse().ok()
}

/// How this backend reaches a listener bound to `bind`: a listener on every
/// interface (0.0.0.0, [::]) is reached over loopback, any other at the
/// address it has.
fn reach(bind: SocketAddr) -> SocketAddr {
    let ip = match bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, bind.port())
}

/// The `Host` this backend's own requests to the MCP server will carry when
/// the server is told to listen on `bind`, if the server would refuse it.
///
/// The server answers loopback names only, plus what `--allow-host` adds. A
/// listener on a specific non-loopback address (a LAN address, say) is
/// reached at that address, so the address has to be allowed, or the backend
/// is locked out of its own server with 403.
fn own_host(bind: &str) -> Option<String> {
    match bind.parse::<SocketAddr>() {
        Ok(addr) if addr.ip().is_loopback() || addr.ip().is_unspecified() => None,
        Ok(addr) => Some(addr.ip().to_string()),
        // Not an IP: a host name and a port.
        Err(_) => bind
            .rsplit_once(':')
            .map(|(host, _)| host)
            .filter(|host| !host.is_empty() && !host.eq_ignore_ascii_case("localhost"))
            .map(str::to_string),
    }
}

/// ABEL-003: can only this machine connect to a listener bound to `bind`?
/// True for a loopback IP alone. Anything that is not an IP address and a
/// port counts as reachable: the check must not pass on what it cannot read.
fn bind_is_local(bind: &str) -> bool {
    printed_socket(bind).is_some_and(|addr| addr.ip().is_loopback())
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
                // The MCP child inherits PQ_MCP_TOKEN and then demands it,
                // so this backend has to present the same token.
                token: mcp_token(),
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

/// A started `pq-mcp serve` child.
struct McpServer {
    backend: Backend,
    /// How this backend reaches the two listeners.
    http_url: String,
    pq_addr: String,
    fingerprint: String,
    log: ServerLog,
    /// The addresses the listeners are bound to, as the child printed them.
    binds: [String; 2],
}

/// Start `pq-mcp serve` (by default on free loopback ports) and read its
/// addresses.
fn start_mcp_server(
    bin: &PathBuf,
    data_dir: &PathBuf,
    http_addr: &str,
    pq_addr: &str,
    allow_hosts: &[String],
) -> anyhow::Result<McpServer> {
    // Besides what the user allowed: the address this backend itself will
    // use, when the server would not answer to it otherwise.
    let mut allow_hosts = allow_hosts.to_vec();
    if let Some(host) = own_host(http_addr).filter(|host| !allow_hosts.contains(host)) {
        allow_hosts.push(host);
    }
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
                    log.push(&line, LOG_TAIL_BYTES);
                }
            }
        }
    });
    let (http, pq) = (http.unwrap_or_default(), pq.unwrap_or_default());
    // An address that cannot be read is used as printed.
    let http_url = printed_socket(&http).map_or_else(
        || http.clone(),
        |bind| format!("http://{}/mcp", reach(bind)),
    );
    let pq_addr = printed_socket(&pq).map_or_else(|| pq.clone(), |bind| reach(bind).to_string());
    Ok(McpServer {
        backend,
        http_url,
        pq_addr,
        fingerprint: fingerprint.unwrap_or_default(),
        log,
        binds: [
            http.trim_start_matches("http://")
                .trim_end_matches("/mcp")
                .to_string(),
            pq,
        ],
    })
}

/// The bearer token the MCP server child was started with, if any.
fn mcp_token() -> Option<String> {
    std::env::var("PQ_MCP_TOKEN").ok().filter(|t| !t.is_empty())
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
        // The backend's own server has no --allow-client list.
        identity: None,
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

/// Label prefix of the wallet the ABEL-002 check creates and deletes.
const ADVISORY_LABEL_PREFIX: &str = "advisory-check-";

/// Exactly the labels this check creates: the prefix and 16 hex digits. A
/// wallet a person happened to name `advisory-check-mine` is not ours, and
/// sweeping it up would destroy its key.
fn is_advisory_label(label: &str) -> bool {
    label
        .strip_prefix(ADVISORY_LABEL_PREFIX)
        .is_some_and(|rest| {
            rest.len() == 16 && rest.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
        })
}

/// A number nobody can predict, without a dependency: the standard library
/// seeds every `RandomState` from the operating system.
fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

async fn call(client: &mut McpClient, name: &str, args: Value) -> Result<Value, String> {
    client.tool(name, args).await.map_err(|e| e.to_string())
}

/// ABEL-002: the Abelian wallet printed its root seed when a wallet was
/// created. Here: create a wallet through the server, then look for its
/// mnemonic in every tool output and in the server's log.
///
/// Runs as its own task (see `advisory`), one run at a time, and removes the
/// wallet it created whatever happens in between.
async fn advisory_secrets(state: Arc<AppState>) -> attacks::Report {
    let started = Instant::now();
    let _turn = state.advisory_turn.lock().await;
    let mut steps = Vec::new();
    if let Err(e) = secrets_check(&state, &mut steps).await {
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

/// Connect, clear leftovers, create the check wallet, examine it, delete it.
async fn secrets_check(state: &AppState, steps: &mut Vec<attacks::Step>) -> Result<(), String> {
    let mut client = McpClient::connect(state.endpoint("pq")?)
        .await
        .map_err(|e| e.to_string())?;
    let outcome = async {
        // A run that was killed between create and delete (the process, not
        // the request) left its wallet. It holds no value; remove it.
        let listed = call(&mut client, "wallet_list", json!({})).await?;
        let mut leftovers = 0;
        for wallet in listed["wallets"].as_array().into_iter().flatten() {
            if wallet["label"].as_str().is_some_and(is_advisory_label) {
                call(
                    &mut client,
                    "wallet_delete",
                    json!({ "wallet": wallet["address"] }),
                )
                .await?;
                leftovers += 1;
            }
        }
        if leftovers > 0 {
            steps.push(check(
                "remove what an interrupted earlier run of this check left behind",
                format!("deleted {leftovers} leftover check wallet(s)"),
                true,
            ));
        }
        // A new label every run: a fixed one made a leftover wallet fail
        // every later run with "label already used".
        let label = format!("{ADVISORY_LABEL_PREFIX}{:016x}", random_u64());
        let created = call(&mut client, "wallet_create", json!({ "label": label })).await?;
        let address = created["address"].as_str().unwrap_or_default().to_string();
        let examined = secrets_steps(state, &mut client, &address, &created, steps).await;
        // No early return between the create above and this delete.
        let deleted = match call(&mut client, "wallet_delete", json!({ "wallet": address })).await {
            Ok(_) => Ok(()),
            // The session may be what failed. Try once more on a new one.
            Err(_) => delete_on_new_session(state, &address).await,
        };
        examined
            .and(deleted.map_err(|e| format!("the check wallet {address} was not deleted: {e}")))
    }
    .await;
    client.close().await;
    outcome
}

async fn delete_on_new_session(state: &AppState, address: &str) -> Result<(), String> {
    let mut client = McpClient::connect(state.endpoint("pq")?)
        .await
        .map_err(|e| e.to_string())?;
    let deleted = call(&mut client, "wallet_delete", json!({ "wallet": address })).await;
    client.close().await;
    deleted.map(|_| ())
}

/// The steps of ABEL-002 on the wallet at `address`.
async fn secrets_steps(
    state: &AppState,
    client: &mut McpClient,
    address: &str,
    created: &Value,
    steps: &mut Vec<attacks::Step>,
) -> Result<(), String> {
    let mut outputs = created.to_string();
    for (name, args) in [
        ("wallet_get", json!({ "wallet": address })),
        ("wallet_list", json!({})),
        (
            "sign_message",
            json!({ "wallet": address, "message": "advisory check" }),
        ),
    ] {
        outputs += &call(client, name, args).await?.to_string();
    }
    let refused = call(
        client,
        "wallet_export_mnemonic",
        json!({ "wallet": address }),
    )
    .await;
    steps.push(check(
        "ask for the mnemonic without confirm=true",
        match &refused {
            Ok(_) => "the server RETURNED it".to_string(),
            Err(e) => format!("refused: {e}"),
        },
        refused.is_err(),
    ));
    // The one deliberate way out, used here only to know what to look for.
    let exported = call(
        client,
        "wallet_export_mnemonic",
        json!({ "wallet": address, "confirm": true }),
    )
    .await?;
    let mnemonic = exported["mnemonic"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    // The server also sends log notifications (`notifications/message`)
    // with its replies: they are output too, so they are searched as well.
    let mut notifications = 0;
    while let Some(n) = client
        .next_notification(std::time::Duration::from_millis(100))
        .await
    {
        outputs += &n.to_string();
        notifications += 1;
        if notifications >= 500 {
            break;
        }
    }
    let words: Vec<&str> = mnemonic.split(' ').collect();
    let leaked =
        |text: &str| words.len() != 24 || words.windows(4).any(|w| text.contains(&w.join(" ")));
    steps.push(check(
        "create a wallet, read it back, list wallets, sign: search every output for the mnemonic",
        if leaked(&outputs) {
            "the mnemonic IS in a tool output or a log notification".to_string()
        } else {
            format!(
                "not present in {} bytes of tool output and {notifications} log notification(s)",
                outputs.len()
            )
        },
        !leaked(&outputs) && !outputs.contains("\"mnemonic\""),
    ));
    // The server's log reaches this process through a pipe and a reader
    // thread: give a line written during the export a moment to arrive.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let (log, discarded) = state
        .server_log
        .lock()
        .map(|log| (log.text.clone(), log.discarded))
        .unwrap_or_default();
    steps.push(check(
        "search what the server has logged for the mnemonic",
        if leaked(&log) {
            "the mnemonic IS in the server log".to_string()
        } else if discarded == 0 {
            format!(
                "not present in the {} bytes the server has logged",
                log.len()
            )
        } else {
            // Say what was searched: the buffer keeps the newest part only.
            format!(
                "not present in the newest {} bytes of the server's log ({discarded} older bytes are no longer kept)",
                log.len()
            )
        },
        !leaked(&log),
    ));
    Ok(())
}

/// ABEL-003: Abelian's GetWork RPC had no authentication and no bind
/// restriction. Here: where do the listeners bind, and do they answer a
/// caller that is not local?
async fn advisory_rpc(state: &AppState) -> attacks::Report {
    let started = Instant::now();
    let mut steps = Vec::new();
    // Judge the addresses the server says it listens on, not the loopback
    // addresses this backend uses to reach it.
    for (what, addr) in [
        ("HTTP", state.mcp_binds[0].as_str()),
        ("PQ channel", state.mcp_binds[1].as_str()),
    ] {
        steps.push(check(
            format!("where does the {what} listener bind?"),
            if bind_is_local(addr) {
                format!("{addr}: loopback only")
            } else {
                format!("{addr}: reachable from other machines, with no authentication")
            },
            bind_is_local(addr),
        ));
    }
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "advisory-check", "version": "0" } } });
    // Loopback only: a proxy from the environment must not be in the way.
    let http = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_default();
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
            .header(
                "Authorization",
                format!("Bearer {}", mcp_token().unwrap_or_default()),
            )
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
    // Authentication: call with no bearer token at all.
    let token = mcp_token();
    let attempt = "call it without a bearer token";
    let sent = http
        .post(&state.http_url)
        .header("Accept", "application/json, text/event-stream")
        .json(&init)
        .send()
        .await;
    steps.push(match (sent, &token) {
        (Ok(response), Some(_)) => {
            let status = response.status();
            check(
                attempt,
                if status == StatusCode::UNAUTHORIZED {
                    "refused with 401: the token is required".to_string()
                } else {
                    format!("ANSWERED with {} although a token is set", status.as_u16())
                },
                status == StatusCode::UNAUTHORIZED,
            )
        }
        // No token is configured: the loopback bind checked above is then
        // the only guard, and the step is judged by it.
        (Ok(response), None) => {
            let binds_local = state.mcp_binds.iter().all(|a| bind_is_local(a));
            check(
                attempt,
                format!(
                    "answered with {}: no authentication is configured, so {}",
                    response.status().as_u16(),
                    if binds_local {
                        "only the loopback bind keeps other machines out"
                    } else {
                        "ANYONE who can reach the port can call every tool"
                    }
                ),
                binds_local,
            )
        }
        (Err(e), _) => check(attempt, format!("request failed: {e}"), false),
    });
    advisory_report(
        "abel-003",
        "ABEL-003: unauthenticated RPC",
        "Abelian's GetWork RPC had no authentication and no bind restriction. Try to reach this server's RPC as someone who is not a local client.",
        if token.is_some() {
            "HTTP refuses a foreign Host or Origin and a request without the bearer token. The PQ channel's client allowlist (--allow-client) is a separate setting."
        } else {
            "Listeners bind to loopback by default, and HTTP refuses a foreign Host or Origin. A bearer token (--token) and a client allowlist on the PQ channel (--allow-client) exist but are off here: any local process can call the tools."
        },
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
        // The backend's own server has no --allow-client list.
        identity: None,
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
    // In a task of its own: if the browser gives up and this handler is
    // dropped, the check still runs to its end and deletes its wallet.
    let secrets = tokio::spawn(advisory_secrets(state.clone()));
    match secrets.await {
        Ok(report) => reports.push(report),
        Err(e) => {
            return Json(
                json!({ "ok": false, "error": format!("the ABEL-002 check stopped: {e}") }),
            )
        }
    }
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

/// A fresh 24-word mnemonic for the import form's "Random mnemonic" button.
///
/// It is made here, from the operating system's random generator, rather
/// than in the page. Nothing is stored: the words only become a wallet if
/// the user then presses Import.
async fn random_mnemonic() -> Json<Value> {
    match pq_mcp::wallet::random_mnemonic() {
        Ok(phrase) => Json(json!({
            "ok": true,
            "mnemonic": phrase.as_str(),
            "words": 24,
            "source": "operating system random generator (getrandom), 256 bits",
        })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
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

/// The host name in a `Host` header, without the port and without the
/// brackets of an IPv6 address. `None` if it is not `name`, `name:port`,
/// `[v6]` or `[v6]:port`.
fn host_name(host: &str) -> Option<&str> {
    let port_ok = |port: &str| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    let (name, port) = match host.strip_prefix('[') {
        // The colons inside the brackets belong to the address.
        Some(rest) => {
            let (name, after) = rest.split_once(']')?;
            match after.strip_prefix(':') {
                Some(port) => (name, Some(port)),
                None if after.is_empty() => (name, None),
                None => return None,
            }
        }
        None => match host.rsplit_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (host, None),
        },
    };
    (!name.is_empty() && port.is_none_or(port_ok)).then_some(name)
}

/// Whether a request comes from one of this server's own pages.
///
/// `Host` must name this machine (loopback) or a host given with
/// `--allow-host`; a request without a usable `Host` is refused. `Origin`,
/// which browsers add to requests a page makes, must then be exactly
/// `http://<Host>`: the page was loaded from this server.
///
/// An `https://` origin is refused even for the same host. pq-web speaks
/// plain HTTP only, so it never served a page with an https origin; such a
/// page comes from something else on that name (the scheme is part of an
/// origin). Whoever puts a TLS proxy in front has to make the proxy do this
/// check.
fn is_local(headers: &axum::http::HeaderMap, extra_hosts: &[String]) -> bool {
    let get = |name: header::HeaderName| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let host = get(header::HOST);
    let Some(name) = host_name(host) else {
        return false;
    };
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let known = ["localhost", "127.0.0.1", "::1"]
        .iter()
        .any(|local| same(local, name))
        || extra_hosts
            .iter()
            .any(|extra| same(extra.trim_start_matches('[').trim_end_matches(']'), name));
    let origin = get(header::ORIGIN);
    known && (origin.is_empty() || same(origin, &format!("http://{host}")))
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
        .route("/api/mnemonic", post(random_mnemonic))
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
    let mcp = start_mcp_server(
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
        http_url: mcp.http_url,
        pq_addr: mcp.pq_addr,
        fingerprint: mcp.fingerprint,
        autotest_report: cli.autotest_report,
        mcp_binds: mcp.binds,
        allow_hosts: cli.allow_hosts.clone(),
        server_log: mcp.log,
        advisory_turn: tokio::sync::Mutex::new(()),
        _backend: mcp.backend,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_labels_this_check_made_are_swept() {
        assert!(is_advisory_label("advisory-check-0123456789abcdef"));
        for not_ours in [
            "advisory-check-mine",
            "advisory-check-",
            "advisory-check-0123456789ABCDEF",
            "advisory-check-0123456789abcdef0",
            "alice",
        ] {
            assert!(!is_advisory_label(not_ours), "{not_ours}");
        }
    }

    #[test]
    fn only_a_loopback_bind_is_local() {
        for (bind, local) in [
            ("127.0.0.1:8787", true),
            ("[::1]:1", true),
            ("http://127.0.0.1:8787/mcp", true),
            ("0.0.0.0:8787", false),
            ("[::]:1", false),
            ("192.168.1.5:1", false),
            ("http://0.0.0.0:8787/mcp", false),
            // Not an address and a port: never reported as safe.
            ("", false),
            ("garbage", false),
            ("localhost:8787", false),
            ("127.0.0.1", false),
            ("0.0.0.0.127.0.0.1:1", false),
        ] {
            assert_eq!(bind_is_local(bind), local, "{bind:?}");
        }
    }

    #[test]
    fn a_listener_on_every_interface_is_reached_over_loopback() {
        for (printed, reached) in [
            ("0.0.0.0:8788", "127.0.0.1:8788"),
            ("[::]:8788", "[::1]:8788"),
            ("127.0.0.1:1", "127.0.0.1:1"),
            ("[::1]:1", "[::1]:1"),
            // A specific address is used as it is, not rewritten in part:
            // 10.0.0.0 contains "0.0.0.0".
            ("192.168.1.5:8788", "192.168.1.5:8788"),
            ("10.0.0.0:8788", "10.0.0.0:8788"),
            ("http://0.0.0.0:8787/mcp", "127.0.0.1:8787"),
            ("http://[::]:8787/mcp", "[::1]:8787"),
        ] {
            let bind = printed_socket(printed).unwrap_or_else(|| panic!("{printed}"));
            assert_eq!(reach(bind).to_string(), reached, "{printed}");
        }
        assert_eq!(printed_socket("pq-mcp"), None);
    }

    #[test]
    fn the_backend_allows_its_own_host_only_when_the_server_would_refuse_it() {
        for (bind, host) in [
            ("127.0.0.1:0", None),
            ("[::1]:0", None),
            ("localhost:0", None),
            // Reached over loopback.
            ("0.0.0.0:0", None),
            ("[::]:0", None),
            ("192.168.1.5:8787", Some("192.168.1.5")),
            ("[fe80::1]:8787", Some("fe80::1")),
            ("box.test:8787", Some("box.test")),
        ] {
            assert_eq!(own_host(bind).as_deref(), host, "{bind}");
        }
    }

    #[test]
    fn log_tail_keeps_the_newest_lines() {
        let mut log = LogTail::default();
        for n in 0..10 {
            log.push(&format!("line {n}"), 24);
        }
        // Whole lines, newest last, within the limit.
        assert_eq!(log.text, "line 7\nline 8\nline 9\n");
        assert_eq!(log.discarded, 7 * 7);
        // A line longer than the limit is still kept (alone): the newest
        // line is the one a leak check most needs.
        let long = "x".repeat(100);
        log.push(&long, 24);
        assert_eq!(log.text, format!("{long}\n"));
        log.push("after", 24);
        assert_eq!(log.text, "after\n");
        assert_eq!(log.discarded, 7 * 10 + 101);
        // Multi-byte text is cut at line ends, never inside a character.
        let mut log = LogTail::default();
        for _ in 0..5 {
            log.push("양자내성", 30);
        }
        assert_eq!(log.text, "양자내성\n양자내성\n");
    }

    #[test]
    fn host_and_origin_check() {
        let allowed = ["box.test".to_string(), "fe80::1".to_string()];
        // (Host, Origin, accepted)
        let table: &[(Option<&str>, Option<&str>, bool)] = &[
            // Loopback names, with and without a port.
            (Some("localhost"), None, true),
            (Some("localhost:8080"), None, true),
            (Some("LOCALHOST:8080"), None, true),
            (Some("127.0.0.1"), None, true),
            (Some("127.0.0.1:8080"), None, true),
            (Some("[::1]"), None, true),
            (Some("[::1]:8080"), None, true),
            // The page's own requests carry its origin.
            (Some("localhost:8080"), Some("http://localhost:8080"), true),
            (Some("[::1]:8080"), Some("http://[::1]:8080"), true),
            // DNS rebinding: a foreign name that resolves to this machine.
            (Some("evil.example"), None, false),
            (Some("evil.example:8080"), None, false),
            (Some("localhost.evil.example"), None, false),
            (Some("127.0.0.1.evil.example:8080"), None, false),
            // Another site's page calling this server.
            (Some("localhost:8080"), Some("http://evil.example"), false),
            (Some("localhost:8080"), Some("http://localhost:9999"), false),
            (Some("localhost:8080"), Some("http://localhost"), false),
            (Some("localhost:8080"), Some("null"), false),
            // --allow-host: that host, with its own origin only.
            (Some("box.test"), None, true),
            (Some("box.test:8080"), None, true),
            (Some("box.test:8080"), Some("http://box.test:8080"), true),
            (Some("box.test:8080"), Some("http://evil.example"), false),
            (Some("box.test:8080"), Some("http://localhost:8080"), false),
            (Some("[fe80::1]:8080"), None, true),
            (Some("other.test:8080"), None, false),
            (Some("sub.box.test:8080"), None, false),
            // https: this server never served that page (see `is_local`).
            (
                Some("localhost:8080"),
                Some("https://localhost:8080"),
                false,
            ),
            (Some("box.test:8080"), Some("https://box.test:8080"), false),
            // No Host, or one that is not a host and a port.
            (None, None, false),
            (None, Some("http://localhost:8080"), false),
            (Some(""), None, false),
            (Some(":8080"), None, false),
            (Some("localhost:"), None, false),
            (Some("localhost:80a"), None, false),
            (Some("[::1"), None, false),
            (Some("[::1]8080"), None, false),
            (Some("localhost:8080@evil.example"), None, false),
        ];
        for (host, origin, accepted) in table {
            let mut headers = axum::http::HeaderMap::new();
            if let Some(host) = host {
                headers.insert(header::HOST, host.parse().unwrap());
            }
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            assert_eq!(
                is_local(&headers, &allowed),
                *accepted,
                "Host {host:?} Origin {origin:?}"
            );
        }
        // Without --allow-host only loopback is answered.
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::HOST, "box.test:8080".parse().unwrap());
        assert!(!is_local(&headers, &[]));
    }
}
