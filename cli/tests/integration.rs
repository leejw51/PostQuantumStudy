//! End-to-end tests against the real `pq-mcp` and `pq-cli` binaries, over
//! stdio, HTTP and the post-quantum channel. Every test gets its own data
//! directory; nothing touches `~/.postquantumstudy`.

use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Once,
    time::Duration,
};

use pq_cli::{client::Endpoint, selftest, ClientError, McpClient};
use pq_mcp::{
    channel::{self, ChannelConfig, ClientPolicy, Identity, ServerPin},
    store::Store,
};
use serde_json::{json, Value};

fn server_bin() -> PathBuf {
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        // `cargo test -p pq-cli` does not build the server binary by itself.
        let status = Command::new(env!("CARGO"))
            .args(["build", "-p", "pq-mcp", "--bin", "pq-mcp"])
            .status()
            .expect("run cargo build");
        assert!(status.success(), "building pq-mcp failed");
    });
    // Looked up after the build: on a fresh checkout it does not exist before.
    let path = pq_cli::sibling_server_binary();
    assert!(
        path.is_file(),
        "server binary not found at {}",
        path.display()
    );
    path
}

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_pq-cli")
}

/// A running `pq-mcp` listener, killed on drop.
struct Server {
    child: Child,
    http_url: Option<String>,
    pq_addr: Option<String>,
    fingerprint: Option<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Start `pq-mcp --data-dir DIR <global...> <mode> <args...>` on free ports.
    fn start(dir: &Path, global: &[&str], mode: &str, args: &[&str]) -> Self {
        Self::start_with_env(dir, global, mode, args, &[])
    }

    /// `start`, with extra environment variables for the server.
    fn start_with_env(
        dir: &Path,
        global: &[&str],
        mode: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Self {
        let mut cmd = Command::new(server_bin());
        cmd.arg("--data-dir")
            .arg(dir)
            .args(global)
            .arg(mode)
            .args(args);
        if matches!(mode, "http" | "serve") {
            cmd.args(["--http-addr", "127.0.0.1:0"]);
        }
        if matches!(mode, "pq" | "serve") {
            cmd.args(["--pq-addr", "127.0.0.1:0"]);
        }
        let mut child = cmd
            .env("PQ_MCP_LOG", "warn")
            // The server takes its bearer token from this variable. One set
            // in the developer's shell would lock every test out.
            .env_remove("PQ_MCP_TOKEN")
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn pq-mcp");
        let stderr = BufReader::new(child.stderr.take().expect("stderr"));
        let (want_http, want_pq) = (mode != "pq", mode != "http");
        let mut server = Server {
            child,
            http_url: None,
            pq_addr: None,
            fingerprint: None,
        };
        let mut lines = stderr.lines();
        while (want_http && server.http_url.is_none()) || (want_pq && server.pq_addr.is_none()) {
            let line = lines
                .next()
                .expect("server exited before listening")
                .expect("read stderr");
            if let Some(rest) = line.strip_prefix("pq-mcp http listening on ") {
                server.http_url = Some(rest.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("pq-mcp pq listening on ") {
                let mut parts = rest.split_whitespace();
                server.pq_addr = parts.next().map(str::to_string);
                server.fingerprint = parts.nth(1).map(str::to_string);
            }
        }
        // Keep draining stderr so the server never blocks on a full pipe.
        std::thread::spawn(move || for _ in lines {});
        server
    }

    fn http(&self) -> Endpoint {
        Endpoint::Http {
            url: self.http_url.clone().expect("http"),
            token: None,
        }
    }

    fn pin(&self) -> ServerPin {
        let fp: [u8; 32] = hex::decode(self.fingerprint.as_deref().expect("fingerprint"))
            .unwrap()
            .try_into()
            .unwrap();
        ServerPin::Fingerprint(fp)
    }

    fn pq(&self) -> Endpoint {
        Endpoint::Pq {
            addr: self.pq_addr.clone().expect("pq"),
            pin: self.pin(),
            identity: None,
        }
    }
}

fn stdio(dir: &Path, global: &[&str]) -> Endpoint {
    let mut args = vec!["--data-dir".to_string(), dir.display().to_string()];
    args.extend(global.iter().map(|s| s.to_string()));
    args.push("stdio".into());
    Endpoint::Stdio {
        program: server_bin(),
        args,
    }
}

async fn assert_selftest(endpoint: Endpoint) {
    let mut client = McpClient::connect(endpoint).await.expect("connect");
    let checks = selftest::run(&mut client).await;
    let transport = client.transport_name;
    client.close().await;
    let failed: Vec<_> = checks.iter().filter(|c| !c.pass).collect();
    assert!(failed.is_empty(), "{transport}: failed checks: {failed:#?}");
    assert_eq!(
        checks.len(),
        selftest::CHECK_COUNT,
        "{transport}: a check was added or no longer runs"
    );
}

// ------------------------------------------------- conformance, 3 ways --

#[tokio::test]
async fn selftest_over_stdio() {
    let dir = tempfile::tempdir().unwrap();
    assert_selftest(stdio(dir.path(), &[])).await;
}

/// Page size 3 forces tools, resources and prompts through pagination.
#[tokio::test]
async fn selftest_over_stdio_with_small_pages() {
    let dir = tempfile::tempdir().unwrap();
    let mut client = McpClient::connect(stdio(dir.path(), &["--page-size", "3"]))
        .await
        .unwrap();
    let (tools, pages) = client.list_all("tools/list", "tools").await.unwrap();
    assert_eq!((tools.len(), pages), (15, 5));
    let first = client.request("tools/list", json!({})).await.unwrap();
    assert_eq!(first["tools"].as_array().unwrap().len(), 3);
    assert!(first["nextCursor"].is_string());
    client.close().await;
    assert_selftest(stdio(dir.path(), &["--page-size", "3"])).await;
}

#[tokio::test]
async fn selftest_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "http", &[]);
    assert_selftest(server.http()).await;
}

#[tokio::test]
async fn selftest_over_pq_channel() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &["--page-size", "4"], "pq", &[]);
    assert_selftest(server.pq()).await;
}

// ------------------------------------------------------- persistence --

#[tokio::test]
async fn wallets_survive_a_restart_and_are_shared_across_transports() {
    let dir = tempfile::tempdir().unwrap();
    let message = "persist me";

    // Process 1 (stdio): create and sign.
    let mut a = McpClient::connect(stdio(dir.path(), &[])).await.unwrap();
    let wallet = a
        .tool("wallet_create", json!({ "label": "keeper" }))
        .await
        .unwrap();
    let sig = a
        .tool(
            "sign_message",
            json!({ "wallet": "keeper", "message": message }),
        )
        .await
        .unwrap();
    a.close().await;

    // The wallet file exists, is private, and holds the mnemonic.
    let address = wallet["address"].as_str().unwrap();
    let file = dir.path().join("wallets").join(format!("{address}.json"));
    let on_disk: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(on_disk["mnemonic"].as_str().unwrap().split(' ').count(), 24);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    // Process 2 (stdio again): same wallet, same deterministic signature.
    let mut b = McpClient::connect(stdio(dir.path(), &[])).await.unwrap();
    let again = b
        .tool(
            "sign_message",
            json!({ "wallet": address, "message": message }),
        )
        .await
        .unwrap();
    assert_eq!(again["signature"], sig["signature"]);
    b.close().await;

    // Process 3 (HTTP + PQ listener on the same folder).
    let server = Server::start(dir.path(), &[], "serve", &[]);
    for endpoint in [server.http(), server.pq()] {
        let mut c = McpClient::connect(endpoint).await.unwrap();
        let listed = c.tool("wallet_list", json!({})).await.unwrap();
        assert_eq!(listed["count"], 1);
        assert_eq!(listed["wallets"][0]["label"], "keeper");
        let verified = c
            .tool(
                "verify_message",
                json!({ "public_key": wallet["public_key"], "message": message, "signature": sig["signature"], "address": address }),
            )
            .await
            .unwrap();
        assert_eq!(verified["valid"], true);
        c.close().await;
    }

    // The server identity persists too: same fingerprint after a restart.
    let fingerprint = server.fingerprint.clone();
    drop(server);
    let restarted = Server::start(dir.path(), &[], "pq", &[]);
    assert_eq!(restarted.fingerprint, fingerprint);
}

/// A wallet created by another session shows up as a notification for a
/// subscriber on a different connection.
#[tokio::test]
async fn subscription_crosses_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "pq", &[]);
    let mut watcher = McpClient::connect(server.pq()).await.unwrap();
    watcher
        .request("resources/subscribe", json!({ "uri": "pq://wallets" }))
        .await
        .unwrap();
    let mut actor = McpClient::connect(server.pq()).await.unwrap();
    actor.tool("wallet_create", json!({})).await.unwrap();

    let mut methods = Vec::new();
    while let Some(n) = watcher.next_notification(Duration::from_secs(3)).await {
        methods.push(n["method"].as_str().unwrap_or_default().to_string());
        if methods.len() == 2 {
            break;
        }
    }
    assert!(
        methods.contains(&"notifications/resources/updated".to_string()),
        "{methods:?}"
    );
    assert!(
        methods.contains(&"notifications/resources/list_changed".to_string()),
        "{methods:?}"
    );
    watcher.close().await;
    actor.close().await;
}

/// After `resources/unsubscribe` the session gets no more
/// `resources/updated`. (`list_changed` is not a subscription: every session
/// gets it, before and after.)
#[tokio::test]
async fn unsubscribe_stops_resource_updates() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "pq", &[]);
    let mut watcher = McpClient::connect(server.pq()).await.unwrap();
    let mut actor = McpClient::connect(server.pq()).await.unwrap();
    let subscription = json!({ "uri": "pq://wallets" });
    watcher
        .request("resources/subscribe", subscription.clone())
        .await
        .unwrap();

    // What the watcher is told about one new wallet. The server notifies
    // before it answers the actor, and frames arrive in order, so the
    // watcher's ping is answered after everything about that wallet; a short
    // bounded wait on top covers a late straggler.
    async fn told(watcher: &mut McpClient, actor: &mut McpClient) -> Vec<String> {
        watcher.notifications.clear();
        actor.tool("wallet_create", json!({})).await.unwrap();
        watcher.request("ping", Value::Null).await.unwrap();
        let mut methods = Vec::new();
        while let Some(n) = watcher.next_notification(Duration::from_millis(300)).await {
            methods.push(n["method"].as_str().unwrap_or_default().to_string());
        }
        methods
    }
    let (updated, list_changed) = (
        "notifications/resources/updated".to_string(),
        "notifications/resources/list_changed".to_string(),
    );

    let subscribed = told(&mut watcher, &mut actor).await;
    assert!(
        subscribed.contains(&updated) && subscribed.contains(&list_changed),
        "{subscribed:?}"
    );

    watcher
        .request("resources/unsubscribe", subscription)
        .await
        .unwrap();
    let unsubscribed = told(&mut watcher, &mut actor).await;
    assert!(!unsubscribed.contains(&updated), "{unsubscribed:?}");
    // The session still hears from the server, so the silence above is the
    // unsubscribe and not a dead connection.
    assert!(unsubscribed.contains(&list_changed), "{unsubscribed:?}");
    watcher.close().await;
    actor.close().await;
}

// ------------------------------------------------------- client plumbing --

/// A wait that runs out while a frame is half read must not lose the half:
/// the PQ record layer cannot find the next frame again. Also: a response
/// nobody asked for is kept, not dropped, while waiting for notifications.
#[tokio::test]
async fn pq_client_survives_a_wait_that_ends_mid_frame() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let identity = Identity::generate().unwrap();
    let pin = ServerPin::Fingerprint(identity.public().fingerprint());
    let (resume, resumed) = tokio::sync::oneshot::channel::<()>();

    // A scripted server on the real channel.
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (mut reader, mut writer, _) = channel::accept(
            stream,
            &identity,
            &ClientPolicy::AllowAny,
            ChannelConfig::default(),
        )
        .await
        .unwrap();
        let next =
            |frame: Option<Vec<u8>>| -> Value { serde_json::from_slice(&frame.unwrap()).unwrap() };
        let initialize = next(reader.recv().await.unwrap());
        assert_eq!(initialize["method"], "initialize");
        let reply = json!({ "jsonrpc": "2.0", "id": initialize["id"], "result": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "serverInfo": { "name": "scripted", "version": "0" } } });
        writer.send(reply.to_string().as_bytes()).await.unwrap();
        let initialized = next(reader.recv().await.unwrap());
        assert_eq!(initialized["method"], "notifications/initialized");

        // Half a frame, a pause longer than the client's wait, the rest.
        let text = "한국어 廣東話 ".repeat(200);
        let first = json!({ "jsonrpc": "2.0", "method": "notifications/message", "params": { "level": "info", "data": text } });
        let frame = writer.seal_only(first.to_string().as_bytes()).unwrap();
        let cut = frame.len() / 2;
        writer.send_raw(&frame[..cut]).await.unwrap();
        resumed.await.unwrap();
        writer.send_raw(&frame[cut..]).await.unwrap();
        // A response to a request the client is not waiting for, then
        // another notification.
        for message in [
            json!({ "jsonrpc": "2.0", "id": 999, "result": { "late": true } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }),
        ] {
            writer.send(message.to_string().as_bytes()).await.unwrap();
        }
        let ping = next(reader.recv().await.unwrap());
        assert_eq!(ping["method"], "ping");
        let pong = json!({ "jsonrpc": "2.0", "id": ping["id"], "result": {} });
        writer.send(pong.to_string().as_bytes()).await.unwrap();
        text
    });

    let mut client = McpClient::connect(Endpoint::Pq {
        addr,
        pin,
        identity: None,
    })
    .await
    .unwrap();
    assert_eq!(client.server["serverInfo"]["name"], "scripted");
    // Runs out with half a frame on the wire.
    assert_eq!(
        client.next_notification(Duration::from_millis(300)).await,
        None
    );
    resume.send(()).unwrap();
    let first = client
        .next_notification(Duration::from_secs(5))
        .await
        .expect("the frame that was half sent arrives whole");
    let second = client
        .next_notification(Duration::from_secs(5))
        .await
        .expect("the next frame is still in step");
    assert_eq!(second["method"], "notifications/tools/list_changed");
    assert_eq!(
        client.unclaimed,
        [json!({ "jsonrpc": "2.0", "id": 999, "result": { "late": true } })],
        "the stray response was kept"
    );
    assert_eq!(client.request("ping", Value::Null).await, Ok(json!({})));
    let text = server.await.unwrap();
    assert_eq!(first["params"]["data"], text.as_str());
    client.close().await;
}

/// A client that is dropped without `close()` (a cancelled web request)
/// must not leave its HTTP session behind on the server.
#[tokio::test]
async fn dropping_an_http_client_ends_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "http", &[]);
    let url = server.http_url.clone().unwrap();
    let mut client = McpClient::connect(server.http()).await.unwrap();
    let session = client.session_id().expect("a session id").to_string();
    let ping = || {
        post(&url)
            .header("Mcp-Session-Id", &session)
            .header("MCP-Protocol-Version", "2025-11-25")
            .body(r#"{"jsonrpc":"2.0","id":77,"method":"ping"}"#)
    };
    assert_eq!(client.request("ping", Value::Null).await, Ok(json!({})));
    assert_eq!(ping().send().await.unwrap().status(), 200);

    drop(client);
    let mut status = 200;
    for _ in 0..50 {
        status = ping().send().await.unwrap().status().as_u16();
        if status == 404 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(status, 404, "the session outlived its client");
}

// ------------------------------------------------------- payloads, errors --

/// About 100 kB of Korean and Chinese text through an envelope, opened over
/// every transport. HTTP delivers it as server-sent events in network-sized
/// chunks that split multi-byte characters (this once corrupted the text).
#[tokio::test]
async fn large_non_ascii_payload_is_identical_over_every_transport() {
    let dir = tempfile::tempdir().unwrap();
    let plaintext =
        "양자내성 암호는 격자 문제에 기반한다. 後量子密碼學以格問題為基礎。✓ ".repeat(1100);
    assert!((90_000..150_000).contains(&plaintext.len()));

    let mut local = McpClient::connect(stdio(dir.path(), &[])).await.unwrap();
    local
        .tool("wallet_create", json!({ "label": "reader" }))
        .await
        .unwrap();
    let sealed = local
        .tool(
            "envelope_seal",
            json!({ "recipient": "reader", "context": "big", "plaintext": plaintext }),
        )
        .await
        .unwrap();
    let open = json!({ "wallet": "reader", "context": "big", "envelope": sealed["envelope"] });
    let over_stdio = local.tool("envelope_open", open.clone()).await.unwrap();
    local.close().await;
    assert_eq!(over_stdio["plaintext"], plaintext.as_str());

    let server = Server::start(dir.path(), &[], "serve", &[]);
    for endpoint in [server.http(), server.pq()] {
        let mut c = McpClient::connect(endpoint).await.unwrap();
        let transport = c.transport_name;
        let opened = c.tool("envelope_open", open.clone()).await.unwrap();
        c.close().await;
        let (got, want) = (
            opened["plaintext"].as_str().expect("text"),
            over_stdio["plaintext"].as_str().unwrap(),
        );
        // Compared as bytes: a replacement character is the same length in
        // characters but not the same bytes.
        assert!(
            got.as_bytes() == want.as_bytes(),
            "{transport}: {} bytes, expected {}",
            got.len(),
            want.len()
        );
    }
}

/// Wrong arguments are answered with a message that says what is wrong.
#[tokio::test]
async fn argument_errors_say_what_is_wrong() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = McpClient::connect(stdio(dir.path(), &[])).await.unwrap();
    let wallet = c
        .tool("wallet_create", json!({ "label": "alice" }))
        .await
        .unwrap();

    // Tool errors: an `isError` result whose text names the problem.
    let tool_errors: [(&str, Value, &[&str]); 9] = [
        (
            "sign_message",
            json!({ "wallet": 7, "message": "m" }),
            &["\"wallet\"", "must be a string"],
        ),
        (
            "sign_message",
            json!({ "wallet": "alice", "message": ["m"] }),
            &["\"message\"", "must be a string"],
        ),
        (
            "wallet_create",
            json!({ "label": true }),
            &["\"label\"", "must be a string"],
        ),
        (
            "wallet_create",
            json!({ "from": "alice", "index": "1" }),
            &["\"index\"", "whole number"],
        ),
        (
            "wallet_create",
            json!({ "from": "alice", "index": -1 }),
            &["\"index\"", "whole number"],
        ),
        (
            "verify_message",
            json!({ "public_key": 1, "message": "m", "signature": "00" }),
            &["\"public_key\"", "must be a string"],
        ),
        (
            "crack_run",
            json!({ "demo": 3 }),
            &["\"demo\"", "must be a string"],
        ),
        (
            "envelope_seal",
            json!({ "recipient": "garbage", "context": "c", "plaintext": "p" }),
            &["garbage", "hex encryption key"],
        ),
        (
            "envelope_open",
            json!({ "wallet": "alice", "context": "c", "envelope": "not hex" }),
            &["\"envelope\"", "not valid hex"],
        ),
    ];
    for (tool, arguments, expected) in tool_errors {
        let outcome = c.call_tool(tool, arguments.clone()).await.unwrap();
        assert!(outcome.is_error, "{tool} {arguments}: {}", outcome.text);
        for part in expected {
            assert!(
                outcome.text.contains(part),
                "{tool} {arguments}: {:?} lacks {part:?}",
                outcome.text
            );
        }
    }

    // A key or signature of the wrong length is not an error: the answer is
    // "not valid", with each problem listed.
    let genuine = c
        .tool("sign_message", json!({ "wallet": "alice", "message": "m" }))
        .await
        .unwrap();
    let (key, signature) = (
        wallet["public_key"].as_str().unwrap(),
        genuine["signature"].as_str().unwrap(),
    );
    let verify = |key: &str, signature: &str| json!({ "public_key": key, "message": "m", "signature": signature });
    let problems = |v: &Value| -> Vec<String> {
        v["problems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_string())
            .collect()
    };
    let good = c
        .tool("verify_message", verify(key, signature))
        .await
        .unwrap();
    assert_eq!(
        (good["valid"].clone(), problems(&good).len()),
        (json!(true), 0)
    );
    let short_key = c
        .tool("verify_message", verify(&key[..key.len() - 2], signature))
        .await
        .unwrap();
    assert_eq!(short_key["valid"], false);
    assert_eq!(
        problems(&short_key),
        ["public key is 2591 bytes, expected 2592"]
    );
    let short_signature = c
        .tool("verify_message", verify(key, &signature[2..]))
        .await
        .unwrap();
    assert_eq!(short_signature["valid"], false);
    assert_eq!(
        problems(&short_signature),
        ["signature is 4626 bytes, expected 4627"]
    );
    let both = c
        .tool("verify_message", verify("00", "0000"))
        .await
        .unwrap();
    assert_eq!(both["valid"], false);
    assert_eq!(
        problems(&both),
        [
            "public key is 1 bytes, expected 2592",
            "signature is 2 bytes, expected 4627"
        ]
    );

    // Protocol errors: a JSON-RPC error with the right code and a message.
    let protocol_errors = [
        (
            "resources/subscribe",
            json!({ "uri": "pq://no-such-thing" }),
            -32002,
            "unknown resource pq://no-such-thing",
        ),
        (
            "prompts/get",
            json!({ "name": "no_such_prompt", "arguments": {} }),
            -32602,
            "unknown prompt \"no_such_prompt\"",
        ),
        (
            "prompts/get",
            json!({ "name": "crack_assumptions", "arguments": { "demo": "everything" } }),
            -32602,
            "unknown demo \"everything\"",
        ),
    ];
    for (method, params, code, text) in protocol_errors {
        match c.request(method, params.clone()).await {
            Err(ClientError::Rpc {
                code: got, message, ..
            }) => {
                assert_eq!(got, code, "{method} {params}: {message}");
                assert!(message.contains(text), "{method} {params}: {message}");
            }
            other => panic!("{method} {params}: {other:?}"),
        }
    }

    // Completion for the `demo` argument of the crack_assumptions prompt.
    let mut complete = async |typed: &str| -> Vec<String> {
        let result = c
            .request(
                "completion/complete",
                json!({
                    "ref": { "type": "ref/prompt", "name": "crack_assumptions" },
                    "argument": { "name": "demo", "value": typed },
                }),
            )
            .await
            .unwrap();
        result["completion"]["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(complete("re").await, ["replay", "reorder"]);
    assert_eq!(complete("ALL").await, ["all"]);
    assert_eq!(complete("zz").await, Vec::<String>::new());
    let every: Vec<String> = pq_mcp::attacks::DEMOS
        .iter()
        .map(|d| d.to_string())
        .chain(["all".to_string()])
        .collect();
    assert_eq!(complete("").await, every);
    c.close().await;
}

// ------------------------------------------------------ authorization --

/// A9: `--allow-tool` hides and refuses everything else, on any transport.
#[tokio::test]
async fn allow_tool_restricts_listing_and_calls() {
    let dir = tempfile::tempdir().unwrap();
    let global = ["--allow-tool", "pq_info", "--allow-tool", "wallet_list"];
    let mut c = McpClient::connect(stdio(dir.path(), &global))
        .await
        .unwrap();
    let (tools, _) = c.list_all("tools/list", "tools").await.unwrap();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names, ["pq_info", "wallet_list"]);
    assert!(c.tool("wallet_list", json!({})).await.is_ok());
    let refused = c
        .request(
            "tools/call",
            json!({ "name": "wallet_create", "arguments": {} }),
        )
        .await;
    assert_eq!(refused.unwrap_err().code(), Some(-32602));
    assert_eq!(c.tool("wallet_list", json!({})).await.unwrap()["count"], 0);
    c.close().await;
}

/// A9: `--allow-client` admits only a client that signs with a listed key.
#[tokio::test]
async fn allow_client_requires_a_listed_signature() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("client")).unwrap();
    let good = store.load_or_create_identity("client").unwrap();
    let fingerprint = good.public().fingerprint_hex();
    let server = Server::start(
        &dir.path().join("server"),
        &[],
        "pq",
        &["--allow-client", &fingerprint],
    );
    let endpoint = |identity: Option<Identity>| Endpoint::Pq {
        addr: server.pq_addr.clone().unwrap(),
        pin: server.pin(),
        identity,
    };

    let mut ok = McpClient::connect(endpoint(Some(good)))
        .await
        .expect("listed client");
    assert!(ok.tool("pq_info", json!({})).await.is_ok());
    ok.close().await;

    for (who, identity) in [
        ("anonymous", None),
        ("unlisted", Some(Identity::generate().unwrap())),
    ] {
        // The server checks the client only after its own part of the
        // handshake, and says nothing: it drops the socket. So the client
        // gets through the handshake and then finds the connection gone
        // (closed, or reset when its `initialize` was still unread).
        match McpClient::connect(endpoint(identity)).await {
            Err(ClientError::Transport(e)) => {
                let gone = ["closed", "reset", "Broken pipe", "eof"]
                    .iter()
                    .any(|sign| e.contains(sign));
                assert!(
                    gone && !e.contains("timed out") && !e.contains("handshake failed"),
                    "{who}: {e}"
                );
            }
            Err(other) => panic!("{who}: unexpected error {other}"),
            Ok(_) => panic!("{who} client was admitted"),
        }
    }
}

#[tokio::test]
async fn http_bearer_token() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "http", &["--token", "s3cret"]);
    let url = server.http_url.clone().unwrap();
    for bad in [None, Some("wrong".to_string())] {
        let r = McpClient::connect(Endpoint::Http {
            url: url.clone(),
            token: bad.clone(),
        })
        .await;
        match r {
            Err(ClientError::Transport(e)) => {
                assert!(
                    e.contains("401") && e.contains("bearer token"),
                    "{bad:?}: {e}"
                )
            }
            Err(other) => panic!("{bad:?}: unexpected error {other}"),
            Ok(_) => panic!("{bad:?}: connected without the right token"),
        }
    }
    let mut c = McpClient::connect(Endpoint::Http {
        url: url.clone(),
        token: Some("s3cret".into()),
    })
    .await
    .unwrap();
    assert!(c.tool("pq_info", json!({})).await.is_ok());
    c.close().await;
    let status = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(&url)
        .body("{}")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, 401);
}

/// The token can come from the environment instead of `--token` (which is
/// why the other tests start their servers without that variable).
#[tokio::test]
async fn http_bearer_token_from_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start_with_env(
        dir.path(),
        &[],
        "http",
        &[],
        &[("PQ_MCP_TOKEN", "from-env")],
    );
    let url = server.http_url.clone().unwrap();
    let status = post(&url).body(INIT).send().await.unwrap().status();
    assert_eq!(status, 401);
    match McpClient::connect(server.http()).await {
        Err(ClientError::Transport(e)) => assert!(e.contains("401"), "{e}"),
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("connected without the token"),
    }
    let mut c = McpClient::connect(Endpoint::Http {
        url,
        token: Some("from-env".into()),
    })
    .await
    .expect("the token from the environment is accepted");
    assert_eq!(c.request("ping", Value::Null).await, Ok(json!({})));
    c.close().await;
}

// ------------------------------------------------ attacks on a live server --

/// MITM: a client pinned to another key refuses the server.
#[tokio::test]
async fn pq_client_refuses_a_server_with_the_wrong_key() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "pq", &[]);
    let r = McpClient::connect(Endpoint::Pq {
        addr: server.pq_addr.clone().unwrap(),
        pin: ServerPin::Fingerprint([0x42; 32]),
        identity: None,
    })
    .await;
    match r {
        Err(ClientError::Transport(e)) => {
            assert!(e.contains("does not match the pinned fingerprint"), "{e}")
        }
        _ => panic!("client accepted a server with the wrong key"),
    }
}

/// The crack demos against the real listener: every executed attack refused,
/// and the server is still serving afterwards.
#[tokio::test]
async fn crack_demos_against_the_live_pq_listener() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "pq", &[]);
    let ServerPin::Fingerprint(fingerprint) = server.pin() else {
        unreachable!()
    };
    let target = pq_mcp::attacks::Target::Tcp {
        addr: server.pq_addr.clone().unwrap(),
        fingerprint,
        identity: None,
    };
    let reports = pq_mcp::attacks::run_all(&target).await;
    assert_eq!(reports.len(), pq_mcp::attacks::DEMOS.len());
    for r in &reports {
        assert!(r.target.starts_with("live server"));
        if r.executed {
            assert!(r.defended, "{}: {:#?}", r.id, r.steps);
        }
    }
    assert_eq!(reports.iter().filter(|r| r.executed).count(), 7);
    let mut c = McpClient::connect(server.pq())
        .await
        .expect("server survived the attacks");
    assert!(c.request("ping", Value::Null).await.is_ok());
    c.close().await;
}

/// `crack --live` against a server with an `--allow-client` list. Without
/// `--auth` the server drops every attacker session after the handshake, so
/// the record demos cannot run and must not report a defence. With `--auth`
/// (the listed client key) they run, and every attack is refused.
#[tokio::test]
async fn crack_live_against_an_allowlisted_server() {
    let dir = tempfile::tempdir().unwrap();
    let client_dir = dir.path().join("client");
    let listed = Store::open(&client_dir)
        .unwrap()
        .load_or_create_identity("client")
        .unwrap()
        .public()
        .fingerprint_hex();
    let server = Server::start(
        &dir.path().join("server"),
        &[],
        "pq",
        &["--allow-client", &listed],
    );
    let crack = |auth: bool| {
        let mut cmd = Command::new(cli_bin());
        cmd.arg("--data-dir")
            .arg(&client_dir)
            .args(["crack", "--live", "-t", "pq", "--json", "--addr"])
            .arg(server.pq_addr.as_deref().unwrap())
            .arg("--server-key")
            .arg(server.fingerprint.as_deref().unwrap());
        if auth {
            cmd.arg("--auth");
        }
        cmd.output().unwrap()
    };
    let defended = |out: &std::process::Output| -> Vec<(String, bool)> {
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text
            .lines()
            .find(|l| l.starts_with('['))
            .expect("json report");
        serde_json::from_str::<Vec<Value>>(line)
            .unwrap()
            .iter()
            .filter(|r| r["executed"] == true)
            .map(|r| (r["id"].as_str().unwrap().to_string(), r["defended"] == true))
            .collect()
    };

    let anonymous = crack(false);
    assert!(!anonymous.status.success());
    for (id, ok) in defended(&anonymous) {
        if ["replay", "tamper", "reorder", "oversize"].contains(&id.as_str()) {
            assert!(!ok, "{id} claimed a defence without a session");
        }
    }
    let signed = crack(true);
    assert!(
        signed.status.success(),
        "{}",
        String::from_utf8_lossy(&signed.stderr)
    );
    for (id, ok) in defended(&signed) {
        assert!(ok, "{id} with a listed key");
    }
}

/// A listener that accepts TCP and then never answers: the client gives up
/// with a clear error instead of waiting for ever.
#[tokio::test]
async fn pq_handshake_with_a_silent_listener_times_out() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((s, _)) = listener.accept().await {
            open.push(s);
        }
    });
    let started = std::time::Instant::now();
    let r = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        McpClient::connect(Endpoint::Pq {
            addr,
            pin: ServerPin::Fingerprint([0; 32]),
            identity: None,
        }),
    )
    .await
    .expect("the client must give up on its own");
    match r {
        Err(ClientError::Transport(e)) => assert!(e.contains("timed out"), "{e}"),
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("connected to a silent listener"),
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    held.abort();
}

/// `--help` names the variable a token can come from, never its value.
#[test]
fn help_does_not_print_the_token() {
    for (program, args) in [
        (cli_bin().into(), vec!["--help"]),
        (server_bin(), vec!["http", "--help"]),
        (server_bin(), vec!["serve", "--help"]),
    ] {
        let out = Command::new(&program)
            .args(&args)
            .env("PQ_MCP_TOKEN", "canary-token-4711")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("PQ_MCP_TOKEN"),
            "{program:?} {args:?}: {text}"
        );
        assert!(
            !text.contains("canary-token-4711"),
            "{program:?} {args:?}: {text}"
        );
    }
}

/// Plaintext on the PQ port gets nothing back: no banner, no error text.
#[tokio::test]
async fn pq_port_gives_nothing_to_a_plaintext_client() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "pq", &[]);
    let mut s = tokio::net::TcpStream::connect(server.pq_addr.as_deref().unwrap())
        .await
        .unwrap();
    s.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n")
        .await
        .unwrap();
    let mut reply = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut reply)).await;
    assert!(read.is_ok(), "server kept the connection open");
    assert!(
        reply.is_empty(),
        "server answered a plaintext client: {reply:?}"
    );
}

// -------------------------------------------------------- HTTP details --

fn post(url: &str) -> reqwest::RequestBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;

#[tokio::test]
async fn http_rejects_foreign_origin_and_host() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "http", &[]);
    let url = server.http_url.clone().unwrap();
    let r = post(&url)
        .header("Origin", "http://evil.example")
        .body(INIT)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "foreign Origin");
    let r = post(&url)
        .header("Host", "evil.example")
        .body(INIT)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "foreign Host (DNS rebinding)");
    let r = post(&url)
        .header("Origin", "http://localhost:5173")
        .body(INIT)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "local Origin");
    let health: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(url.replace("/mcp", "/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);
}

#[tokio::test]
async fn http_session_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "http", &[]);
    let url = server.http_url.clone().unwrap();
    let init = post(&url).body(INIT).send().await.unwrap();
    assert_eq!(init.status(), 200);
    let session = init.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_string();
    let body = init.text().await.unwrap();
    assert!(body.contains(r#""protocolVersion":"2025-11-25""#), "{body}");

    let with_session = |b: &'static str| {
        post(&url)
            .header("Mcp-Session-Id", &session)
            .header("MCP-Protocol-Version", "2025-11-25")
            .body(b)
    };
    let r = with_session(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 202);
    let r = with_session(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert!(r.text().await.unwrap().contains(r#""id":2,"result":{}"#));

    // Malformed JSON: -32700.
    let r = with_session("{not json").send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.text().await.unwrap().contains("-32700"));

    // Unknown session, then a deleted one.
    let r = post(&url)
        .header("Mcp-Session-Id", "no-such-session")
        .body(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let del = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .delete(&url)
        .header("Mcp-Session-Id", &session)
        .send()
        .await
        .unwrap();
    assert!(del.status().is_success());
    let r = with_session(r#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

/// MCP 2026-07-28: no initialize, no session; version and client info travel
/// in `_meta` and headers.
#[tokio::test]
async fn http_stateless_2026_07_28() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "http", &[]);
    let url = server.http_url.clone().unwrap();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "t", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let call = |method: &str, name: Option<&str>, mut params: Value| {
        params["_meta"] = meta.clone();
        let mut req = post(&url)
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", method);
        if let Some(name) = name {
            req = req.header("Mcp-Name", name);
        }
        req.body(
            json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string(),
        )
    };
    let sse = |body: String| -> Value {
        let data = body
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .find(|d| d.starts_with('{'))
            .unwrap_or(&body)
            .to_string();
        serde_json::from_str(&data).unwrap_or_else(|e| panic!("{e}: {body}"))
    };

    let r = call("server/discover", None, json!({}))
        .send()
        .await
        .unwrap();
    assert!(r.headers().get("mcp-session-id").is_none());
    let v = sse(r.text().await.unwrap());
    let versions = v["result"]["supportedVersions"].as_array().unwrap();
    assert!(versions.contains(&json!("2026-07-28")) && versions.contains(&json!("2025-11-25")));
    assert_eq!(
        v["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "pq-mcp"
    );

    let r = call(
        "tools/call",
        Some("wallet_create"),
        json!({ "name": "wallet_create", "arguments": { "label": "stateless" } }),
    )
    .send()
    .await
    .unwrap();
    assert!(r.headers().get("mcp-session-id").is_none());
    let v = sse(r.text().await.unwrap());
    assert_eq!(v["result"]["resultType"], "complete");
    assert_eq!(v["result"]["structuredContent"]["label"], "stateless");

    let r = call("tools/list", None, json!({})).send().await.unwrap();
    let v = sse(r.text().await.unwrap());
    assert_eq!(v["result"]["tools"].as_array().unwrap().len(), 15);
}

// ------------------------------------------------------------ the CLI --

fn cli(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(cli_bin())
        // pq-cli reads its `--token` from this variable too.
        .env_remove("PQ_MCP_TOKEN")
        .arg("--data-dir")
        .arg(dir)
        .arg("--server")
        .arg(server_bin())
        .args(args)
        .output()
        .expect("run pq-cli");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn cli_wallet_sign_verify_over_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, out, err) = cli(dir.path(), &["--json", "create", "alice"]);
    assert!(ok, "{err}");
    let wallet: Value = serde_json::from_str(&out).unwrap();
    assert!(!out.contains("mnemonic\":"));

    let (ok, out, err) = cli(dir.path(), &["sign", "alice", "hello cli"]);
    assert!(ok, "{err}");
    let signed: Value = serde_json::from_str(&out).unwrap();
    let (pk, sig) = (
        wallet["public_key"].as_str().unwrap(),
        signed["signature"].as_str().unwrap(),
    );

    let (ok, out, _) = cli(
        dir.path(),
        &[
            "--json",
            "verify",
            pk,
            "hello cli",
            sig,
            "--address",
            wallet["address"].as_str().unwrap(),
        ],
    );
    assert!(ok && out.contains(r#""valid":true"#), "{out}");
    // A tampered message makes the command fail.
    let (ok, out, err) = cli(dir.path(), &["--json", "verify", pk, "hello cli!", sig]);
    assert!(
        !ok && out.contains(r#""valid":false"#) && err.contains("NOT valid"),
        "{out} {err}"
    );

    let (ok, out, _) = cli(dir.path(), &["call", "wallet_get", "wallet=alice"]);
    assert!(ok && out.contains("ML-DSA-87"));
    let (ok, _, err) = cli(
        dir.path(),
        &["call", "wallet_export_mnemonic", "wallet=alice"],
    );
    assert!(!ok && err.contains("pass confirm=true"), "{err}");
    let (ok, out, _) = cli(
        dir.path(),
        &[
            "call",
            "wallet_export_mnemonic",
            "wallet=alice",
            "confirm=true",
        ],
    );
    assert!(ok && out.contains("mnemonic"));
    let (ok, out, _) = cli(dir.path(), &["read", "pq://wallets"]);
    assert!(ok && out.contains("alice"));
    let (ok, out, _) = cli(dir.path(), &["tools"]);
    assert!(ok && out.lines().count() == 15, "{out}");
    let (ok, out, _) = cli(dir.path(), &["raw", "ping"]);
    assert!(ok && out.trim() == "{}", "{out}");
    let (ok, _, err) = cli(dir.path(), &["raw", "no/such"]);
    assert!(!ok && err.contains("-32601"), "{err}");
}

#[test]
fn cli_demo_selftest_and_crack_over_every_transport() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), &[], "serve", &[]);
    let url = server.http_url.clone().unwrap();
    let addr = server.pq_addr.clone().unwrap();
    let key = server.fingerprint.clone().unwrap();
    let transports: [&[&str]; 3] = [
        &["-t", "stdio"],
        &["-t", "http", "--url", &url],
        &["-t", "pq", "--addr", &addr, "--server-key", &key],
    ];
    for t in transports {
        let run = |cmd: &[&str]| cli(dir.path(), &[t, cmd].concat());
        let (ok, out, err) = run(&["demo"]);
        assert!(ok, "{t:?} demo: {out}\n{err}");
        assert!(out.contains("genuine message  : valid = true"), "{out}");
        assert!(out.contains("tampered message : valid = false"), "{out}");
        assert_eq!(out.contains("post-quantum handshake ok"), t[1] == "pq");

        let (ok, out, err) = run(&["selftest"]);
        assert!(
            ok && out.contains("0 failed"),
            "{t:?} selftest: {out}\n{err}"
        );

        let (ok, out, err) = run(&["crack"]);
        assert!(ok, "{t:?} crack: {err}");
        assert!(
            out.contains("7 of 7 executed attacks were refused"),
            "{out}"
        );
        assert!(out.contains("EXPLAINED (not executed)"));
        assert!(!out.contains("NOT DEFENDED"));
    }
    // Live: the attacker is this process, the target the running listener.
    let (ok, out, err) = cli(
        dir.path(),
        &[
            "-t",
            "pq",
            "--addr",
            &addr,
            "--server-key",
            &key,
            "crack",
            "--live",
        ],
    );
    assert!(ok, "{err}");
    assert_eq!(out.matches("] DEFENDED").count(), 7, "{out}");
    assert!(out.contains("live server at"));

    // Trust on first use: warns once, remembers, then pins.
    let tofu = tempfile::tempdir().unwrap();
    let (ok, _, err) = cli(tofu.path(), &["-t", "pq", "--addr", &addr, "raw", "ping"]);
    assert!(
        ok && err.contains("first connection") && err.contains(&key),
        "{err}"
    );
    let (ok, _, err) = cli(tofu.path(), &["-t", "pq", "--addr", &addr, "raw", "ping"]);
    assert!(ok && !err.contains("first connection"), "{err}");
    // A wrong pin is refused.
    let wrong = "00".repeat(32);
    let (ok, _, err) = cli(
        dir.path(),
        &[
            "-t",
            "pq",
            "--addr",
            &addr,
            "--server-key",
            &wrong,
            "raw",
            "ping",
        ],
    );
    assert!(!ok && err.contains("pinned fingerprint"), "{err}");
}
