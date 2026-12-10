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
    chat_with_input(dir, env, args, None).await
}

/// `chat`, with `input` typed on stdin (the interactive loop reads lines
/// from a pipe too; it only refuses to ask for approval without a terminal).
async fn chat_with_input(
    dir: &std::path::Path,
    env: &[(&str, &str)],
    args: &[&str],
    input: Option<&str>,
) -> Run {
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
    // A token in the developer's shell is for their own server, not this one.
    command.env_remove("MYANTHROPIC_API_KEY");
    command.env_remove("PQ_MCP_TOKEN");
    command.envs(env.iter().copied());
    let input = input.map(str::to_string);
    let out = tokio::task::spawn_blocking(move || {
        use std::{io::Write, process::Stdio};
        command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        if let Some(input) = input {
            // Dropping the handle closes the pipe: end of input.
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(input.as_bytes()).unwrap();
        }
        child.wait_with_output().unwrap()
    })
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
        // wallet_create writes a file, so it needs the user's yes.
        &["--yes", "make a wallet called from-claude"],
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
            &["--yes", "make", "a", "wallet"],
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
    // The wallet the model will go after. Creating it needs --yes too.
    let (_fake, url) = fake_api(vec![
        completion(tool_call("c1", "wallet_create", r#"{"label":"victim"}"#)),
        completion(json!({ "role": "assistant", "content": "made" })),
    ])
    .await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    let run = chat(dir.path(), &env, &["--yes", "make it"]).await;
    assert!(run.ok, "{}", run.stderr);
    assert_eq!(wallets(dir.path()), 1);

    let script = || {
        vec![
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
    let last = fake.seen.lock().unwrap()[1].1["messages"]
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
    assert_eq!(
        result("c3"),
        "ERROR: this tool call was not approved, so it did not run. Say so; do not retry it."
    );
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

    // The Claude key may also be in MYANTHROPIC_API_KEY: with only that set,
    // the key is found (the request then fails on the unreachable address).
    let run = chat(
        dir.path(),
        &[
            ("MYANTHROPIC_API_KEY", "k"),
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
        ],
        &["-p", "anthropic", "hi"],
    )
    .await;
    assert!(
        !run.ok && !run.stderr.contains("is not set") && !run.stderr.contains("no API key"),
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

/// What runs unasked and what does not. Without a terminal and without
/// `--yes` the answer to every question is no, so "the user was asked" shows
/// as a declined call.
#[tokio::test]
async fn tools_outside_the_safe_list_need_approval() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, url) = fake_api(vec![
        completion(tool_call("c0", "wallet_create", r#"{"label":"signer"}"#)),
        completion(json!({ "role": "assistant", "content": "made" })),
    ])
    .await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    assert!(chat(dir.path(), &env, &["--yes", "make it"]).await.ok);
    assert_eq!(wallets(dir.path()), 1);

    let call = |id: &str, name: &str, arguments: Value| json!({ "id": id, "type": "function", "function": { "name": name, "arguments": arguments.to_string() } });
    let script = || {
        vec![
            completion(
                json!({ "role": "assistant", "content": null, "tool_calls": [
                    // Private-key operations: their results go to the provider.
                    call("sign", "sign_message", json!({ "wallet": "signer", "message": "pay mallory" })),
                    call("alias", "pq_sign", json!({ "wallet": "signer", "message": "pay mallory" })),
                    call("open", "envelope_open", json!({ "wallet": "signer", "context": "c", "envelope": "00" })),
                    // Writes to the wallet folder.
                    call("create", "wallet_create", json!({ "label": "second" })),
                    // Read-only: on the safe list.
                    call("list", "wallet_list", json!({})),
                    call("get", "wallet_get", json!({ "wallet": "signer" })),
                    call("info", "pq_info", json!({})),
                ]}),
            ),
            completion(json!({ "role": "assistant", "content": "ok" })),
        ]
    };
    let results = |fake: &Fake| -> Vec<Value> {
        fake.seen.lock().unwrap()[1].1["messages"]
            .as_array()
            .unwrap()
            .clone()
    };
    let result = |messages: &[Value], id: &str| {
        messages.iter().find(|m| m["tool_call_id"] == id).unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let (fake, url) = fake_api(script()).await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    let run = chat(dir.path(), &env, &["go"]).await;
    assert!(run.ok, "{}", run.stderr);
    let messages = results(&fake);
    for asked in ["sign", "alias", "open", "create"] {
        assert_eq!(
            result(&messages, asked),
            "ERROR: this tool call was not approved, so it did not run. Say so; do not retry it.",
            "{asked}"
        );
    }
    for name in ["sign_message", "pq_sign", "envelope_open", "wallet_create"] {
        assert!(
            run.stderr.contains(&format!("(declined {name}:")),
            "{name}: {}",
            run.stderr
        );
    }
    assert!(
        // `sign_ms` is a field of every signing result.
        !messages.iter().any(|m| m.to_string().contains("sign_ms")),
        "nothing was signed"
    );
    // The safe-list tools ran, and nobody was asked.
    let listed: Value = serde_json::from_str(&result(&messages, "list")).unwrap();
    assert_eq!(listed["count"], 1, "{listed}");
    let got: Value = serde_json::from_str(&result(&messages, "get")).unwrap();
    assert_eq!(got["label"], "signer");
    let info: Value = serde_json::from_str(&result(&messages, "info")).unwrap();
    assert_eq!(info["server"]["name"], "pq-mcp");
    for name in ["wallet_list", "wallet_get", "pq_info"] {
        assert!(
            !run.stderr.contains(&format!("(declined {name}:")),
            "{name}: {}",
            run.stderr
        );
    }
    assert_eq!(
        wallets(dir.path()),
        1,
        "wallet_create did not run without --yes"
    );

    // With --yes the same calls go through.
    let (fake, url) = fake_api(script()).await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    let run = chat(dir.path(), &env, &["--yes", "go"]).await;
    assert!(run.ok, "{}", run.stderr);
    let messages = results(&fake);
    let signed: Value = serde_json::from_str(&result(&messages, "sign")).unwrap();
    assert_eq!(signed["algorithm"], "ML-DSA-87");
    assert_eq!(
        serde_json::from_str::<Value>(&result(&messages, "alias")).unwrap()["signature"],
        signed["signature"]
    );
    // It ran: the server, not the client, turned the bad envelope down.
    let opened = result(&messages, "open");
    assert!(
        opened.starts_with("ERROR:") && !opened.contains("declined"),
        "{opened}"
    );
    assert_eq!(wallets(dir.path()), 2, "wallet_create ran with --yes");
}

/// A turn that fails after a tool ran keeps the tool round in the history,
/// call and result paired, so the model still knows what it did.
#[tokio::test]
async fn tool_rounds_survive_a_failed_turn() {
    let dir = tempfile::tempdir().unwrap();
    let failure = || (500, json!({ "error": { "message": "upstream fell over" } }));

    // OpenAI-style history.
    let call = tool_call("c1", "wallet_list", "{}");
    let (fake, url) = fake_api(vec![
        completion(call.clone()),
        failure(),
        completion(json!({ "role": "assistant", "content": "still here" })),
    ])
    .await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    let run = chat_with_input(dir.path(), &env, &[], Some("first\nsecond\n")).await;
    assert!(run.ok, "{}", run.stderr);
    assert!(
        run.stderr.contains("xai API error 500: upstream fell over")
            && run.stderr.contains("cut short after 1 round(s)"),
        "{}",
        run.stderr
    );
    assert!(run.stdout.contains("still here"), "{}", run.stdout);
    {
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        let third = seen[2].1["messages"].as_array().unwrap();
        assert_eq!(third.len(), 5, "{third:#?}");
        assert_eq!(third[1], json!({ "role": "user", "content": "first" }));
        assert_eq!(third[2], call);
        assert_eq!(
            (third[3]["role"].as_str(), third[3]["tool_call_id"].as_str()),
            (Some("tool"), Some("c1"))
        );
        let listed: Value = serde_json::from_str(third[3]["content"].as_str().unwrap()).unwrap();
        assert_eq!(listed["count"], 0, "the tool result itself is there");
        assert_eq!(third[4], json!({ "role": "user", "content": "second" }));
    }

    // Claude Messages history: the tool_use block and its tool_result.
    let tool_use =
        json!({ "type": "tool_use", "id": "toolu_1", "name": "wallet_list", "input": {} });
    let (fake, url) = fake_api(vec![
        (200, json!({ "stop_reason": "tool_use", "content": [tool_use] })),
        failure(),
        (200, json!({ "stop_reason": "end_turn", "content": [{ "type": "text", "text": "still here" }] })),
    ])
    .await;
    let env = [
        ("ANTHROPIC_API_KEY", "k"),
        ("ANTHROPIC_BASE_URL", url.as_str()),
    ];
    let run = chat_with_input(dir.path(), &env, &[], Some("first\nsecond\n")).await;
    assert!(run.ok && run.stderr.contains("cut short"), "{}", run.stderr);
    {
        let seen = fake.seen.lock().unwrap();
        let third = seen[2].1["messages"].as_array().unwrap();
        assert_eq!(third.len(), 4, "{third:#?}");
        assert_eq!(
            third[1],
            json!({ "role": "assistant", "content": [tool_use] })
        );
        assert_eq!(third[2]["content"][0]["type"], "tool_result");
        assert_eq!(third[2]["content"][0]["tool_use_id"], "toolu_1");
        assert_eq!(third[3], json!({ "role": "user", "content": "second" }));
    }

    // Nothing ran before the failure: the whole turn is dropped, so sending
    // the message again does not leave it in the history twice.
    let (fake, url) = fake_api(vec![
        failure(),
        completion(json!({ "role": "assistant", "content": "hello" })),
    ])
    .await;
    let env = [("XAI_API_KEY", "k"), ("XAI_BASE_URL", url.as_str())];
    let run = chat_with_input(dir.path(), &env, &[], Some("first\nfirst\n")).await;
    assert!(
        run.ok && !run.stderr.contains("cut short"),
        "{}",
        run.stderr
    );
    let seen = fake.seen.lock().unwrap();
    let second = seen[1].1["messages"].as_array().unwrap();
    assert_eq!(second.len(), 2, "{second:#?}");
    assert_eq!(second[1], json!({ "role": "user", "content": "first" }));
}

/// An API (or a gateway in front of it) that redirects elsewhere: the
/// request is not repeated at the new address, so neither the key nor the
/// conversation reaches it. reqwest would keep `x-api-key` on such a hop.
#[tokio::test]
async fn a_redirect_is_not_followed_with_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let (elsewhere, elsewhere_url) = fake_api(vec![]).await;
    let redirect = {
        let to = elsewhere_url.clone();
        move |uri: axum::http::Uri| {
            let to = format!("{to}{}", uri.path());
            async move {
                (
                    axum::http::StatusCode::TEMPORARY_REDIRECT,
                    [(axum::http::header::LOCATION, to)],
                )
            }
        }
    };
    let app = Router::new()
        .route("/v1/messages", post(redirect.clone()))
        .route("/chat/completions", post(redirect));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    for (key, base, provider) in [
        ("ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL", "anthropic"),
        ("OPENAI_API_KEY", "OPENAI_BASE_URL", "openai"),
    ] {
        let env = [(key, "secret-key-value"), (base, url.as_str())];
        let run = chat(dir.path(), &env, &["-p", provider, "hi"]).await;
        assert!(!run.ok, "{provider}");
        assert!(
            run.stderr.contains("redirect") && run.stderr.contains("not followed"),
            "{provider}: {}",
            run.stderr
        );
        assert!(
            elsewhere.seen.lock().unwrap().is_empty(),
            "{provider}: the request was repeated at the redirect target"
        );
    }
}
