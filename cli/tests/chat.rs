//! `pq-cli chat` against scripted stand-ins for the model APIs, with the
//! real `pq-mcp` behind it. Checks the two wire formats (Claude Messages and
//! OpenAI-style Chat Completions), the tool loop, and the guard rails.

use std::{
    process::Command,
    sync::{Arc, Mutex},
};

use axum::{extract::State, http::HeaderMap, routing::post, Json, Router};
use serde_json::{json, Value};

/// A fake model API: answers request N with `replies[N]` and records what
/// it was sent.
#[derive(Clone, Default)]
struct Fake {
    replies: Arc<Mutex<Vec<(u16, Value)>>>,
    seen: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
}

async fn handle(
    State(fake): State<Fake>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (axum::http::StatusCode, Json<Value>) {
    fake.seen.lock().unwrap().push((headers, body));
    let mut replies = fake.replies.lock().unwrap();
    let (status, reply) = if replies.is_empty() {
        (500, json!({ "error": { "message": "script exhausted" } }))
    } else {
        replies.remove(0)
    };
    (
        axum::http::StatusCode::from_u16(status).unwrap(),
        Json(reply),
    )
}

async fn fake_api(replies: Vec<(u16, Value)>) -> (Fake, String) {
    let fake = Fake {
        replies: Arc::new(Mutex::new(replies)),
        ..Default::default()
    };
    let app = Router::new()
        .route("/v1/messages", post(handle))
        .route("/chat/completions", post(handle))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (fake, url)
}

struct Run {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// Run `pq-cli chat` with only the given provider variables set.
async fn chat(dir: &std::path::Path, env: &[(&str, &str)], args: &[&str]) -> Run {
    static BUILD: std::sync::Once = std::sync::Once::new();
    BUILD.call_once(|| {
        let status = Command::new(env!("CARGO"))
            .args(["build", "-p", "pq-mcp", "--bin", "pq-mcp"])
            .status()
            .expect("cargo build");
        assert!(status.success());
    });
    let mut command = Command::new(env!("CARGO_BIN_EXE_pq-cli"));
    command.arg("--data-dir").arg(dir).arg("chat").args(args);
    for name in ["XAI", "ANTHROPIC", "OPENAI", "MUSE"] {
        command.env_remove(format!("{name}_API_KEY"));
        command.env_remove(format!("{name}_BASE_URL"));
    }
    command.envs(env.iter().copied());
    command.stdin(std::process::Stdio::null());
    let out = tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap();
    Run {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into(),
        stderr: String::from_utf8_lossy(&out.stderr).into(),
    }
}

fn wallets(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir.join("wallets")).map_or(0, |d| d.count())
}

fn completion(message: Value) -> (u16, Value) {
    (200, json!({ "choices": [{ "message": message }] }))
}

fn tool_call(id: &str, name: &str, arguments: &str) -> Value {
    json!({ "role": "assistant", "content": null, "tool_calls": [
        { "id": id, "type": "function", "function": { "name": name, "arguments": arguments } }
    ]})
}

#[tokio::test]
async fn claude_messages_api_tool_loop() {
    let dir = tempfile::tempdir().unwrap();
    let thinking = json!({ "type": "thinking", "thinking": "", "signature": "sig-1" });
    let tool_use = json!({ "type": "tool_use", "id": "toolu_1", "name": "wallet_create", "input": { "label": "from-claude" } });
    let (fake, url) = fake_api(vec![
        (200, json!({ "stop_reason": "tool_use", "content": [thinking, tool_use] })),
        (200, json!({ "stop_reason": "end_turn", "content": [{ "type": "text", "text": "Created from-claude." }] })),
    ])
    .await;
    let run = chat(
        dir.path(),
        &[
            ("ANTHROPIC_API_KEY", "test-key"),
            ("ANTHROPIC_BASE_URL", &url),
        ],
        &["make a wallet called from-claude"],
    )
    .await;
    assert!(run.ok, "{}", run.stderr);
    assert_eq!(run.stdout.trim(), "Created from-claude.");
    assert!(run.stderr.contains("-> wallet_create"), "{}", run.stderr);
    assert_eq!(
        wallets(dir.path()),
        1,
        "the tool really ran on the MCP server"
    );

    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let (headers, first) = &seen[0];
    assert_eq!(headers["x-api-key"], "test-key");
    assert_eq!(headers["anthropic-version"], "2026-10-21");
    assert_eq!(first["model"], "claude-opus-5-5");
    assert_eq!(first["thinking"]["type"], "adaptive");
    assert!(first["system"].as_str().unwrap().contains("pq-mcp"));
    assert_eq!(
        first["messages"],
        json!([{ "role": "user", "content": "make a wallet called from-claude" }])
    );
    let names: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"sign_message") && names.contains(&"crack_run"));
    assert!(first["tools"][0]["input_schema"].is_object());
    // Mnemonic tools never reach the model.
    assert!(!names.contains(&"wallet_export_mnemonic") && !names.contains(&"wallet_import"));

    // Second request: the assistant turn is replayed unchanged (thinking
    // block and all), followed by one user message holding the tool result.
    let second = &seen[1].1["messages"];
    assert_eq!(
        second[1],
        json!({ "role": "assistant", "content": [thinking, tool_use] })
    );
    let result = &second[2]["content"][0];
    assert_eq!(
        (second[2]["role"].as_str(), result["type"].as_str()),
        (Some("user"), Some("tool_result"))
    );
    assert_eq!(result["tool_use_id"], "toolu_1");
    assert_eq!(result["is_error"], false);
    let payload: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    assert_eq!(payload["label"], "from-claude");
    assert!(payload.get("mnemonic").is_none());
}

#[tokio::test]
async fn claude_refusal_and_api_errors_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = fake_api(vec![
        (200, json!({ "stop_reason": "refusal", "stop_details": { "type": "refusal", "category": "cyber" }, "content": [] })),
        (401, json!({ "type": "error", "error": { "type": "authentication_error", "message": "invalid x-api-key" } })),
    ])
    .await;
    let env = [
        ("ANTHROPIC_API_KEY", "k"),
        ("ANTHROPIC_BASE_URL", url.as_str()),
    ];
    let run = chat(dir.path(), &env, &["hi"]).await;
    assert!(!run.ok);
    assert!(
        run.stderr.contains("declined this request (cyber)"),
        "{}",
        run.stderr
    );
    let run = chat(dir.path(), &env, &["hi"]).await;
    assert!(!run.ok);
    assert!(
        run.stderr
            .contains("anthropic API error 401: invalid x-api-key"),
        "{}",
        run.stderr
    );
}

#[tokio::test]
async fn chat_completions_tool_loop_for_each_compatible_provider() {
    for (provider, model) in [
        ("XAI", "grok-4.7"),
        ("OPENAI", "gpt-5.5"),
        ("MUSE", "muse-spark-1.3"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (fake, url) = fake_api(vec![
            completion(tool_call("call_1", "wallet_create", r#"{"label":"w"}"#)),
            completion(json!({ "role": "assistant", "content": "done" })),
        ])
        .await;
        let key = format!("{provider}_API_KEY");
        let base = format!("{provider}_BASE_URL");
        let run = chat(
            dir.path(),
            &[(&key, "secret"), (&base, &url)],
            &["make", "a", "wallet"],
        )
        .await;
        assert!(run.ok, "{provider}: {}", run.stderr);
        assert_eq!(run.stdout.trim(), "done");
        assert_eq!(wallets(dir.path()), 1);

        let seen = fake.seen.lock().unwrap();
        let (headers, first) = &seen[0];
        assert_eq!(headers["authorization"], "Bearer secret");
        assert_eq!(first["model"], model, "{provider}");
        assert_eq!(first["messages"][0]["role"], "system");
        assert_eq!(
            first["messages"][1],
            json!({ "role": "user", "content": "make a wallet" })
        );
        assert_eq!(first["tools"][0]["type"], "function");
        assert!(first["tools"][0]["function"]["parameters"].is_object());
        let second = &seen[1].1["messages"];
        assert_eq!(second[2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(
            (
                second[3]["role"].as_str(),
                second[3]["tool_call_id"].as_str()
            ),
            (Some("tool"), Some("call_1"))
        );
        assert!(second[3]["content"].as_str().unwrap().contains("ML-DSA-87"));
    }
}

#[tokio::test]
async fn guard_rails() {
    let dir = tempfile::tempdir().unwrap();
    let script = || {
        vec![
            completion(tool_call("c1", "wallet_create", r#"{"label":"victim"}"#)),
            // A mnemonic tool the model was never offered, a destructive
            // tool, and arguments that are not JSON.
            completion(
                json!({ "role": "assistant", "content": null, "tool_calls": [
                    { "id": "c2", "type": "function", "function": { "name": "wallet_export_mnemonic", "arguments": r#"{"wallet":"victim","confirm":true}"# } },
                    { "id": "c3", "type": "function", "function": { "name": "wallet_delete", "arguments": r#"{"wallet":"victim"}"# } },
                    { "id": "c4", "type": "function", "function": { "name": "wallet_list", "arguments": "{not json" } },
                ]}),
            ),
            completion(json!({ "role": "assistant", "content": "ok" })),
        ]
    };
    let (fake, url) = fake_api(script()).await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    let run = chat(dir.path(), &env, &["go"]).await;
    assert!(run.ok, "{}", run.stderr);
    let last = fake.seen.lock().unwrap()[2].1["messages"]
        .as_array()
        .unwrap()
        .clone();
    let result = |id: &str| {
        last.iter().find(|m| m["tool_call_id"] == id).unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        result("c2"),
        "ERROR: tool wallet_export_mnemonic is not available in this chat"
    );
    assert_eq!(result("c3"), "ERROR: the user declined this tool call");
    assert!(result("c4").starts_with("ERROR: arguments were not valid JSON"));
    assert!(
        !last.iter().any(|m| m.to_string().contains("mnemonic\":")),
        "no mnemonic left the machine"
    );
    assert_eq!(
        wallets(dir.path()),
        1,
        "wallet_delete did not run without --yes"
    );

    // With --yes the destructive call goes through.
    let (_fake, url) = fake_api(script()).await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    let run = chat(dir.path(), &env, &["--yes", "go"]).await;
    assert!(run.ok, "{}", run.stderr);
    // The label is taken, so the second create fails; the delete removes
    // the wallet from the first run.
    assert_eq!(wallets(dir.path()), 0, "wallet_delete ran with --yes");

    // A model that never stops calling tools is stopped.
    let (_fake, url) = fake_api(
        (0..20)
            .map(|_| completion(tool_call("c", "wallet_list", "{}")))
            .collect(),
    )
    .await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    let run = chat(dir.path(), &env, &["go"]).await;
    assert!(
        !run.ok && run.stderr.contains("still calling tools after 12 requests"),
        "{}",
        run.stderr
    );
}

#[tokio::test]
async fn provider_selection() {
    let dir = tempfile::tempdir().unwrap();
    let run = chat(dir.path(), &[], &["hi"]).await;
    assert!(
        !run.ok && run.stderr.contains("no API key found"),
        "{}",
        run.stderr
    );
    let run = chat(dir.path(), &[("XAI_API_KEY", "k")], &["-p", "openai", "hi"]).await;
    assert!(
        !run.ok && run.stderr.contains("OPENAI_API_KEY is not set"),
        "{}",
        run.stderr
    );
    let run = chat(dir.path(), &[("XAI_API_KEY", "k")], &["-p", "bard", "hi"]).await;
    assert!(
        !run.ok && run.stderr.contains("unknown provider"),
        "{}",
        run.stderr
    );

    // Several keys: xai, anthropic, openai, muse in that order; -p and -m override.
    let (fake, url) = fake_api(vec![
        completion(json!({ "role": "assistant", "content": "a" })),
        completion(json!({ "role": "assistant", "content": "b" })),
    ])
    .await;
    let env = [
        ("MUSE_API_KEY", "m"),
        ("MUSE_BASE_URL", url.as_str()),
        ("OPENAI_API_KEY", "o"),
        ("OPENAI_BASE_URL", url.as_str()),
    ];
    assert!(chat(dir.path(), &env, &["hi"]).await.ok);
    assert!(
        chat(
            dir.path(),
            &env,
            &["-p", "muse", "-m", "muse-spark-1.2", "hi"]
        )
        .await
        .ok
    );
    let seen = fake.seen.lock().unwrap();
    assert_eq!(
        (
            seen[0].0["authorization"].to_str().unwrap(),
            seen[0].1["model"].as_str().unwrap()
        ),
        ("Bearer o", "gpt-5.5")
    );
    assert_eq!(
        (
            seen[1].0["authorization"].to_str().unwrap(),
            seen[1].1["model"].as_str().unwrap()
        ),
        ("Bearer m", "muse-spark-1.2")
    );
}
