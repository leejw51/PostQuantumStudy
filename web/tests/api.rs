//! Tests of the web backend's API against the real `pq-web` binary (which
//! starts the real `pq-mcp`). The browser page itself is exercised by
//! `make web-autotest` in headless Chrome.

use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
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
    // pq-web spawns pq-mcp from the same target directory.
    let built = Command::new(env!("CARGO"))
        .args(["build", "-p", "pq-mcp", "--bin", "pq-mcp"])
        .status()
        .expect("cargo build");
    assert!(built.success());
    let mut child = Command::new(env!("CARGO_BIN_EXE_pq-web"))
        .arg("--data-dir")
        .arg(dir)
        .args(["--addr", "127.0.0.1:0", "--dist", "does-not-exist"])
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
    let response = reqwest::Client::new()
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

    let status: Value = reqwest::get(format!("{}/api/status", web.url))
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
}

#[tokio::test]
async fn live_crack_selftest_and_local_only() {
    let dir = tempfile::tempdir().unwrap();
    let web = start(dir.path());

    let web_status: Value = reqwest::get(format!("{}/api/status", web.url))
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
    assert_eq!(
        post(&web, "/api/crack", json!({ "demo": "nope" })).await["ok"],
        false
    );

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
    assert!(selftest["checks"].as_array().unwrap().len() >= 45);

    // Another site's page, or a rebinding DNS name, gets nothing.
    let client = reqwest::Client::new();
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
