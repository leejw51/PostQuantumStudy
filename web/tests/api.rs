//! Tests of the web backend's API against the real `pq-web` binary (which
//! starts the real `pq-mcp`). The browser page itself is exercised by
//! `make web-autotest` in headless Chrome.

use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    time::Duration,
};

use serde_json::{json, Value};

struct Web {
    child: Child,
    url: String,
}

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(dir: &std::path::Path) -> Web {
    start_with(dir, &[])
}

/// Start `pq-web` on a free port with extra arguments.
fn start_with(dir: &std::path::Path, args: &[&str]) -> Web {
    start_with_token(dir, args, None)
}

/// `start_with`, with `PQ_MCP_TOKEN` set to `token` (or removed).
fn start_with_token(dir: &std::path::Path, args: &[&str], token: Option<&str>) -> Web {
    // pq-web spawns pq-mcp from the same target directory.
    static BUILD: std::sync::Once = std::sync::Once::new();
    BUILD.call_once(|| {
        let built = Command::new(env!("CARGO"))
            .args(["build", "-p", "pq-mcp", "--bin", "pq-mcp"])
            .status()
            .expect("cargo build");
        assert!(built.success());
    });
    let mut command = Command::new(env!("CARGO_BIN_EXE_pq-web"));
    command
        .arg("--data-dir")
        .arg(dir)
        .args(["--addr", "127.0.0.1:0"]);
    if !args.contains(&"--dist") {
        command.args(["--dist", "does-not-exist"]);
    }
    // The MCP child takes its bearer token from this variable and the
    // backend presents the same one. A token in the developer's shell would
    // change what the advisory checks report, so only a test's own is used.
    command.env_remove("PQ_MCP_TOKEN");
    if let Some(token) = token {
        command.env("PQ_MCP_TOKEN", token);
    }
    let mut child = command
        .args(args)
        .env("PQ_MCP_LOG", "warn")
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pq-web");
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let url = loop {
        let line = lines.next().expect("pq-web exited").unwrap();
        if let Some(rest) = line.strip_prefix("pq-web listening on ") {
            break rest.trim().to_string();
        }
    };
    std::thread::spawn(move || for _ in lines {});
    Web { child, url }
}

async fn post(web: &Web, path: &str, body: Value) -> Value {
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}{path}", web.url))
        .json(&body)
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
        .expect("request");
    assert!(
        response.status().is_success(),
        "{path}: {}",
        response.status()
    );
    response.json().await.expect("json")
}

async fn tool(web: &Web, transport: &str, name: &str, arguments: Value) -> Value {
    let reply = post(
        web,
        "/api/rpc",
        json!({ "transport": transport, "method": "tools/call", "params": { "name": name, "arguments": arguments } }),
    )
    .await;
    assert_eq!(reply["ok"], true, "{transport} {name}: {reply}");
    assert_eq!(
        reply["result"]["isError"], false,
        "{transport} {name}: {reply}"
    );
    reply
}

#[tokio::test]
async fn wallet_flow_over_every_transport() {
    let dir = tempfile::tempdir().unwrap();
    let web = start(dir.path());

    let status: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{}/api/status", web.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["transports"]["pq"]["post_quantum"], true);
    assert_eq!(status["transports"]["http"]["post_quantum"], false);
    let fingerprint = status["transports"]["pq"]["server_fingerprint"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(fingerprint.len(), 64);

    for transport in ["pq", "http", "stdio"] {
        // wallet_create makes the server emit notifications; the reply must
        // still come back (regression: the backend once looped on them).
        let label = format!("web-{transport}");
        let created = tool(&web, transport, "wallet_create", json!({ "label": label })).await;
        let wallet = &created["result"]["structuredContent"];
        assert!(wallet.get("mnemonic").is_none());
        assert_eq!(
            created["server_key"].as_str(),
            (transport == "pq").then_some(fingerprint.as_str())
        );

        let signed = tool(
            &web,
            transport,
            "sign_message",
            json!({ "wallet": label, "message": "hi" }),
        )
        .await;
        let signed = &signed["result"]["structuredContent"];
        let verify = |message: &str| json!({ "public_key": signed["public_key"], "message": message, "signature": signed["signature"], "address": signed["address"] });
        let good = tool(&web, transport, "verify_message", verify("hi")).await;
        assert_eq!(good["result"]["structuredContent"]["valid"], true);
        let bad = tool(&web, transport, "verify_message", verify("ho")).await;
        assert_eq!(bad["result"]["structuredContent"]["valid"], false);
    }
    // All three transports wrote to the same folder.
    let listed = tool(&web, "pq", "wallet_list", json!({})).await;
    assert_eq!(listed["result"]["structuredContent"]["count"], 3);

    // Progress and log notifications are passed through to the page.
    let crack = tool(&web, "pq", "crack_run", json!({ "demo": "all" })).await;
    assert_eq!(crack["result"]["structuredContent"]["all_defended"], true);
    let methods: Vec<&str> = crack["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["method"].as_str())
        .collect();
    assert_eq!(
        methods
            .iter()
            .filter(|m| **m == "notifications/progress")
            .count(),
        pq_mcp::attacks::DEMOS.len(),
        "{methods:?}"
    );

    // Errors come back as data, not as HTTP failures.
    let reply = post(
        &web,
        "/api/rpc",
        json!({ "transport": "pq", "method": "no/such" }),
    )
    .await;
    assert_eq!(
        (reply["ok"].clone(), reply["error"]["code"].clone()),
        (json!(false), json!(-32601))
    );
    let reply = post(
        &web,
        "/api/rpc",
        json!({ "transport": "carrier-pigeon", "method": "ping" }),
    )
    .await;
    assert_eq!(reply["ok"], false);
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("unknown transport \"carrier-pigeon\""),
        "{message}"
    );
}

#[tokio::test]
async fn live_crack_selftest_and_local_only() {
    let dir = tempfile::tempdir().unwrap();
    let web = start(dir.path());

    let web_status: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{}/api/status", web.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let crack = post(&web, "/api/crack", json!({ "demo": "all" })).await;
    assert_eq!(crack["all_defended"], true, "{crack}");
    assert_eq!(
        (crack["executed"].clone(), crack["defended"].clone()),
        (json!(7), json!(7))
    );
    assert!(crack["reports"][0]["target"]
        .as_str()
        .unwrap()
        .starts_with("live server"));
    let one = post(&web, "/api/crack", json!({ "demo": "replay" })).await;
    assert_eq!(one["reports"].as_array().unwrap().len(), 1);
    let unknown = post(&web, "/api/crack", json!({ "demo": "nope" })).await;
    assert_eq!(unknown["ok"], false);
    assert!(
        unknown["error"]
            .as_str()
            .unwrap()
            .contains("unknown demo \"nope\""),
        "{unknown}"
    );

    // "Random mnemonic": 24 words from the OS generator, new every time,
    // stored nowhere, and importable.
    let first = post(&web, "/api/mnemonic", json!({})).await;
    let second = post(&web, "/api/mnemonic", json!({})).await;
    let words = first["mnemonic"].as_str().unwrap();
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(words.split(' ').count(), 24);
    assert_ne!(first["mnemonic"], second["mnemonic"]);
    let before = tool(&web, "pq", "wallet_list", json!({})).await["result"]["structuredContent"]
        ["count"]
        .clone();
    let imported = tool(
        &web,
        "pq",
        "wallet_import",
        json!({ "mnemonic": words, "label": "from-random" }),
    )
    .await;
    assert_eq!(
        imported["result"]["structuredContent"]["label"], "from-random",
        "{imported}"
    );
    let after = tool(&web, "pq", "wallet_list", json!({})).await["result"]["structuredContent"]
        ["count"]
        .clone();
    // Asking for a mnemonic created nothing; importing created one wallet.
    assert_eq!(after.as_u64(), before.as_u64().map(|n| n + 1));
    tool(
        &web,
        "pq",
        "wallet_delete",
        json!({ "wallet": "from-random" }),
    )
    .await;

    // ASA-2026-001: each of the four findings tried against the live server.
    let advisory = post(&web, "/api/advisory", json!({})).await;
    assert_eq!(advisory["all_defended"], true, "{advisory:#}");
    let reports = advisory["reports"].as_array().unwrap();
    let ids: Vec<&str> = reports.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["canonical", "abel-002", "abel-003", "oversize"]);
    for report in reports {
        let steps = report["steps"].as_array().unwrap();
        assert!(steps.len() >= 3, "{report:#}");
        assert!(steps.iter().all(|s| s["ok"] == true), "{report:#}");
    }
    // The check wallet is gone again.
    let listed = tool(&web, "pq", "wallet_list", json!({})).await;
    assert!(!listed.to_string().contains("advisory-check"), "{listed}");

    let selftest = post(&web, "/api/selftest", json!({ "transport": "pq" })).await;
    assert_eq!(selftest["failed"], 0, "{selftest}");
    assert_eq!(
        selftest["checks"].as_array().unwrap().len(),
        pq_cli::selftest::CHECK_COUNT
    );
    let unknown = post(&web, "/api/selftest", json!({ "transport": "smoke" })).await;
    assert_eq!(unknown["ok"], false);
    assert!(
        unknown["error"]
            .as_str()
            .unwrap()
            .contains("unknown transport \"smoke\""),
        "{unknown}"
    );

    // Another site's page, or a rebinding DNS name, gets nothing.
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{}/api/status", web.url);
    let status = |r: reqwest::RequestBuilder| async { r.send().await.unwrap().status() };
    assert_eq!(
        status(client.get(&url).header("Origin", "http://evil.example")).await,
        403
    );
    assert_eq!(
        status(client.get(&url).header("Host", "evil.example")).await,
        403
    );
    assert_eq!(
        status(client.get(&url).header("Origin", &web.url)).await,
        200
    );
    // The autotest hook is off unless asked for.
    let hook = client.post(format!("{}/api/autotest", web.url)).body("x");
    assert_eq!(status(hook).await, 404);

    // The MCP server that pq-web started must not outlive it, even when
    // pq-web is killed outright (regression: it used to be left running).
    let mcp_health = web_status["transports"]["http"]["target"]
        .as_str()
        .unwrap()
        .replace("/mcp", "/health");
    assert_eq!(status(client.get(&mcp_health)).await, 200);
    drop(web);
    let mut gone = false;
    for _ in 0..50 {
        if client.get(&mcp_health).send().await.is_err() {
            gone = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(gone, "pq-mcp child still answering after pq-web was killed");
}

fn advisory_wallets(listed: &Value) -> Vec<String> {
    listed["result"]["structuredContent"]["wallets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["label"].as_str())
        .filter(|label| label.starts_with("advisory-check"))
        .map(str::to_string)
        .collect()
}

/// The ABEL-002 check creates a wallet. It must not trip over itself when
/// two run at once, nor over a wallet that an interrupted run left behind,
/// and it must leave nothing.
#[tokio::test]
async fn advisory_check_cleans_up_after_itself_and_others() {
    let dir = tempfile::tempdir().unwrap();
    let web = start(dir.path());
    let secrets = |advisory: &Value| -> Value {
        advisory["reports"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "abel-002")
            .unwrap()
            .clone()
    };

    let (a, b) = tokio::join!(
        post(&web, "/api/advisory", json!({})),
        post(&web, "/api/advisory", json!({}))
    );
    for advisory in [&a, &b] {
        assert_eq!(advisory["all_defended"], true, "{advisory:#}");
        assert_eq!(secrets(advisory)["defended"], true);
    }
    let listed = tool(&web, "pq", "wallet_list", json!({})).await;
    assert_eq!(advisory_wallets(&listed), Vec::<String>::new());

    // What a run killed between create and delete leaves: a wallet with the
    // check's own label shape (prefix and 16 hex digits). A wallet a person
    // named with the same prefix is NOT the check's and must survive.
    tool(
        &web,
        "stdio",
        "wallet_create",
        json!({ "label": "advisory-check-00000000deadbeef" }),
    )
    .await;
    for label in ["mine", "advisory-check-mine"] {
        tool(&web, "stdio", "wallet_create", json!({ "label": label })).await;
    }
    let advisory = post(&web, "/api/advisory", json!({})).await;
    assert_eq!(advisory["all_defended"], true, "{advisory:#}");
    let report = secrets(&advisory);
    assert!(
        report["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["observed"] == "deleted 1 leftover check wallet(s)"),
        "{report:#}"
    );
    // The log step says how much was searched.
    assert!(
        report["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["observed"]
                .as_str()
                .is_some_and(|o| o.starts_with("not present in the ") && o.contains(" bytes "))),
        "{report:#}"
    );
    let listed = tool(&web, "pq", "wallet_list", json!({})).await;
    // Only the check's own wallet went; both of the person's are still there.
    let mut labels: Vec<&str> = listed["result"]["structuredContent"]["wallets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["label"].as_str())
        .collect();
    labels.sort_unstable();
    assert_eq!(labels, ["advisory-check-mine", "mine"]);
    tool(
        &web,
        "stdio",
        "wallet_delete",
        json!({ "wallet": "advisory-check-mine" }),
    )
    .await;

    // A browser that gives up half way: wherever the check was when the
    // request was dropped, its wallet goes, and the next run is not harmed.
    // The give-up times are aimed at the window in which the check's wallet
    // exists, measured from the run above: the ABEL-001 and ABEL-004 demos
    // run first, then ABEL-002 creates its wallet and finally deletes it.
    let elapsed = |id: &str| {
        advisory["reports"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .and_then(|r| r["elapsed_ms"].as_u64())
            .unwrap()
    };
    let window_start = elapsed("canonical") + elapsed("oversize");
    let window = elapsed("abel-002").max(10);
    for give_up_after in (1..=4).map(|k| window_start + window * k / 5) {
        let abandoned = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("{}/api/advisory", web.url))
            .json(&json!({}))
            .timeout(Duration::from_millis(give_up_after))
            .send()
            .await;
        if let Ok(response) = abandoned {
            // It was quicker than the timeout; nothing was abandoned.
            assert!(response.status().is_success());
        }
    }
    // The abandoned runs clean up after themselves, in their own task. Look
    // before the next run: that run would sweep any leftover itself and
    // hide a run that did not.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let listed = tool(&web, "pq", "wallet_list", json!({})).await;
        if advisory_wallets(&listed).is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "an abandoned run left its wallet behind: {:?}",
            advisory_wallets(&listed)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let advisory = post(&web, "/api/advisory", json!({})).await;
    assert_eq!(advisory["all_defended"], true, "{advisory:#}");
    let listed = tool(&web, "pq", "wallet_list", json!({})).await;
    assert_eq!(advisory_wallets(&listed), Vec::<String>::new());
    assert_eq!(listed["result"]["structuredContent"]["count"], 1);
}

/// ABEL-003 must say so when the MCP listeners are open to other machines,
/// and the backend must still reach them (over loopback).
#[tokio::test]
async fn advisory_reports_listeners_bound_to_every_interface() {
    let dir = tempfile::tempdir().unwrap();
    let web = start_with(
        dir.path(),
        &["--mcp-http-addr", "0.0.0.0:0", "--mcp-pq-addr", "0.0.0.0:0"],
    );
    let status: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{}/api/status", web.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let http_target = status["transports"]["http"]["target"].as_str().unwrap();
    let pq_target = status["transports"]["pq"]["target"].as_str().unwrap();
    assert!(
        http_target.starts_with("http://127.0.0.1:"),
        "{http_target}"
    );
    assert!(pq_target.starts_with("127.0.0.1:"), "{pq_target}");

    let advisory = post(&web, "/api/advisory", json!({})).await;
    assert_eq!(advisory["ok"], true, "{advisory:#}");
    assert_eq!(advisory["all_defended"], false, "{advisory:#}");
    assert_eq!(advisory["defended"], 3, "only ABEL-003 reproduces");
    let rpc = advisory["reports"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "abel-003")
        .unwrap();
    assert_eq!(rpc["defended"], false, "{rpc:#}");
    let steps = rpc["steps"].as_array().unwrap();
    for (step, listener) in steps.iter().zip(["HTTP", "PQ channel"]) {
        assert!(step["attempt"].as_str().unwrap().contains(listener));
        assert_eq!(step["ok"], false, "{step}");
        let observed = step["observed"].as_str().unwrap();
        assert!(
            observed.starts_with("0.0.0.0:") && observed.contains("reachable from other machines"),
            "{observed}"
        );
    }
    // The Host and Origin checks hold all the same.
    assert_eq!(steps.len(), 6, "{rpc:#}");
    assert!(steps[2..5].iter().all(|s| s["ok"] == true), "{rpc:#}");
    // No token, every interface: nothing stops a caller from elsewhere.
    assert_eq!(steps[5]["ok"], false, "{rpc:#}");
    assert!(
        steps[5]["observed"].as_str().unwrap().contains("ANYONE"),
        "{rpc:#}"
    );

    for transport in ["http", "pq", "stdio"] {
        let info = tool(&web, transport, "pq_info", json!({})).await;
        assert_eq!(
            info["result"]["structuredContent"]["server"]["name"], "pq-mcp",
            "{transport}"
        );
    }
}

/// The same over IPv6: `[::]` is reached at `[::1]`, and the MCP server
/// answers the backend's `Host: [::1]:port`.
#[tokio::test]
async fn listeners_bound_to_every_ipv6_interface_are_reached_over_loopback() {
    if std::net::TcpListener::bind("[::1]:0").is_err() {
        eprintln!("skipped: this machine has no IPv6 loopback");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let web = start_with(
        dir.path(),
        &["--mcp-http-addr", "[::]:0", "--mcp-pq-addr", "[::]:0"],
    );
    let status: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{}/api/status", web.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let http_target = status["transports"]["http"]["target"].as_str().unwrap();
    let pq_target = status["transports"]["pq"]["target"].as_str().unwrap();
    assert!(http_target.starts_with("http://[::1]:"), "{http_target}");
    assert!(pq_target.starts_with("[::1]:"), "{pq_target}");
    for transport in ["http", "pq"] {
        let info = tool(&web, transport, "pq_info", json!({})).await;
        assert_eq!(
            info["result"]["structuredContent"]["server"]["name"], "pq-mcp",
            "{transport}"
        );
    }
    let advisory = post(&web, "/api/advisory", json!({})).await;
    let rpc = advisory["reports"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "abel-003")
        .unwrap();
    assert_eq!(rpc["defended"], false, "{rpc:#}");
    assert!(
        rpc["steps"][0]["observed"]
            .as_str()
            .unwrap()
            .starts_with("[::]:"),
        "{rpc:#}"
    );
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;

/// `--allow-host NAME` makes the UI answer to that name, and the MCP server
/// that pq-web starts answers to it too.
#[tokio::test]
async fn allow_host_applies_to_the_ui_and_to_the_mcp_child() {
    let dir = tempfile::tempdir().unwrap();
    let web = start_with(
        dir.path(),
        &["--allow-host", "box.test", "--allow-host", "fe80::1"],
    );
    let port = web.url.rsplit_once(':').unwrap().1;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let status_url = format!("{}/api/status", web.url);
    let ui = |host: String, origin: Option<String>| {
        let mut request = client.get(&status_url).header("Host", host);
        if let Some(origin) = origin {
            request = request.header("Origin", origin);
        }
        async { request.send().await.unwrap().status().as_u16() }
    };
    assert_eq!(ui(format!("box.test:{port}"), None).await, 200);
    assert_eq!(
        ui(
            format!("box.test:{port}"),
            Some(format!("http://box.test:{port}"))
        )
        .await,
        200
    );
    // Allowed host, but the page is someone else's.
    assert_eq!(
        ui(
            format!("box.test:{port}"),
            Some("http://evil.example".to_string())
        )
        .await,
        403
    );
    assert_eq!(ui(format!("other.test:{port}"), None).await, 403);

    let status: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(&status_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mcp_url = status["transports"]["http"]["target"].as_str().unwrap();
    let mcp_port = mcp_url.trim_end_matches("/mcp").rsplit_once(':').unwrap().1;
    let mcp = |host: String| {
        let request = client
            .post(mcp_url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("Host", host)
            .body(INIT);
        async { request.send().await.unwrap().status().as_u16() }
    };
    assert_eq!(mcp(format!("box.test:{mcp_port}")).await, 200);
    assert_eq!(mcp(format!("other.test:{mcp_port}")).await, 403);
    // An IPv6 address is given bare and arrives in brackets.
    assert_eq!(mcp(format!("[fe80::1]:{mcp_port}")).await, 200);
    assert_eq!(ui(format!("[fe80::1]:{port}"), None).await, 200);

    // Without the flag neither answers to that name.
    let plain_dir = tempfile::tempdir().unwrap();
    let plain = start(plain_dir.path());
    let port = plain.url.rsplit_once(':').unwrap().1;
    let refused = client
        .get(format!("{}/api/status", plain.url))
        .header("Host", format!("box.test:{port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 403);
}

/// The built frontend is served from `--dist`; a path that is no file gets
/// index.html (the page does its own routing).
#[tokio::test]
async fn static_files_and_the_index_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let dist = tempfile::tempdir().unwrap();
    let index = "<!doctype html><title>pq-web test</title><p>index of the test dist</p>";
    std::fs::write(dist.path().join("index.html"), index).unwrap();
    std::fs::create_dir(dist.path().join("assets")).unwrap();
    std::fs::write(dist.path().join("assets/app.js"), "console.log('app');").unwrap();
    let web = start_with(dir.path(), &["--dist", dist.path().to_str().unwrap()]);

    let get = |path: &'static str| {
        let url = format!("{}{path}", web.url);
        async move {
            let response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(url)
                .send()
                .await
                .unwrap();
            let kind = response.headers()["content-type"]
                .to_str()
                .unwrap()
                .to_string();
            (
                response.status().as_u16(),
                kind,
                response.text().await.unwrap(),
            )
        }
    };
    for path in ["/", "/index.html", "/no/such/page", "/assets/missing.js"] {
        let (status, kind, body) = get(path).await;
        assert_eq!((status, body.as_str()), (200, index), "{path}");
        assert!(kind.starts_with("text/html"), "{path}: {kind}");
    }
    let (status, kind, body) = get("/assets/app.js").await;
    assert_eq!((status, body.as_str()), (200, "console.log('app');"));
    assert!(kind.contains("javascript"), "{kind}");
    // The API is not shadowed by the files, and files are local-only too.
    let (status, kind, _) = get("/api/status").await;
    assert_eq!(status, 200);
    assert!(kind.starts_with("application/json"), "{kind}");
    let foreign = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{}/index.html", web.url))
        .header("Host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
}

/// `--autotest-report FILE` turns on the hook the headless-browser run uses
/// to hand back its result, and tells the page so.
#[tokio::test]
async fn autotest_hook_writes_the_report_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("report.json");
    let web = start_with(dir.path(), &["--autotest-report", report.to_str().unwrap()]);
    let status = |web: &Web| {
        let url = format!("{}/api/status", web.url);
        async move {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(url)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    assert_eq!(status(&web).await["autotest"], true);
    assert!(!report.exists());
    let body = r#"{"passed":3,"failed":0,"note":"양자"}"#;
    let posted = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}/api/autotest", web.url))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(posted.status(), 204);
    assert_eq!(std::fs::read_to_string(&report).unwrap(), body);

    let plain_dir = tempfile::tempdir().unwrap();
    let plain = start(plain_dir.path());
    assert_eq!(status(&plain).await["autotest"], false);
    let posted = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}/api/autotest", plain.url))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(posted.status(), 404);
}

/// `make stop` sends SIGTERM: pq-web exits cleanly and takes its MCP server
/// with it.
#[cfg(unix)]
#[tokio::test]
async fn sigterm_stops_pq_web_and_its_mcp_server() {
    let dir = tempfile::tempdir().unwrap();
    let mut web = start(dir.path());
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let status: Value = client
        .get(format!("{}/api/status", web.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mcp_health = status["transports"]["http"]["target"]
        .as_str()
        .unwrap()
        .replace("/mcp", "/health");
    assert_eq!(client.get(&mcp_health).send().await.unwrap().status(), 200);
    // A session in use, so that there is something to shut down.
    tool(&web, "http", "wallet_list", json!({})).await;

    let sent = Command::new("kill")
        .args(["-TERM", &web.child.id().to_string()])
        .status()
        .expect("run kill");
    assert!(sent.success());
    let mut exit = None;
    for _ in 0..100 {
        exit = web.child.try_wait().unwrap();
        if exit.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let exit = exit.expect("pq-web still running 10 s after SIGTERM");
    assert_eq!(exit.code(), Some(0), "a clean exit, not death by signal");

    let mut gone = false;
    for _ in 0..50 {
        if client.get(&mcp_health).send().await.is_err() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(gone, "pq-mcp child still answering after pq-web stopped");
    assert!(
        client
            .get(format!("{}/api/status", web.url))
            .send()
            .await
            .is_err(),
        "pq-web still answering"
    );
}

/// With `PQ_MCP_TOKEN` set, the backend presents the token (tools work) and
/// the ABEL-003 check finds that a request without it is refused.
#[tokio::test]
async fn advisory_checks_the_bearer_token_when_one_is_set() {
    let dir = tempfile::tempdir().unwrap();
    let web = start_with_token(dir.path(), &[], Some("test-token-31337"));
    let info = tool(&web, "http", "pq_info", json!({})).await;
    assert_eq!(
        info["result"]["structuredContent"]["server"]["name"], "pq-mcp",
        "{info:#}"
    );
    let advisory = post(&web, "/api/advisory", json!({})).await;
    let rpc = advisory["reports"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "abel-003")
        .unwrap();
    assert_eq!(rpc["defended"], true, "{rpc:#}");
    let last = rpc["steps"].as_array().unwrap().last().unwrap();
    assert!(
        last["observed"]
            .as_str()
            .unwrap()
            .contains("refused with 401"),
        "{rpc:#}"
    );
    assert!(rpc["lesson"]
        .as_str()
        .unwrap()
        .contains("without the bearer token"));
}
