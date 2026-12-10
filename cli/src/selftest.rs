//! Conformance checklist run against a live server over any transport.
//! Used by `pq-cli selftest`, by the integration tests and by the web UI.

use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::client::{ClientError, McpClient};

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: String,
    pub pass: bool,
    pub detail: String,
}

struct Run {
    checks: Vec<Check>,
}

impl Run {
    fn check(&mut self, name: &str, pass: bool, detail: impl Into<String>) -> bool {
        self.checks.push(Check {
            name: name.to_string(),
            pass,
            detail: detail.into(),
        });
        pass
    }

    /// Record a check from a result: `Ok(detail)` passes.
    fn result(&mut self, name: &str, outcome: Result<String, String>) -> bool {
        match outcome {
            Ok(d) => self.check(name, true, d),
            Err(d) => self.check(name, false, d),
        }
    }
}

fn expect(
    condition: bool,
    ok: impl Into<String>,
    bad: impl Into<String>,
) -> Result<String, String> {
    if condition {
        Ok(ok.into())
    } else {
        Err(bad.into())
    }
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 160 {
        format!("{}...", &s[..160])
    } else {
        s
    }
}

fn err(e: ClientError) -> String {
    e.to_string()
}

const EXPECTED_TOOLS: &[&str] = &[
    "pq_info",
    "chain_note",
    "wallet_create",
    "wallet_import",
    "wallet_list",
    "wallet_get",
    "wallet_export_mnemonic",
    "wallet_delete",
    "sign_message",
    "verify_message",
    "pq_sign",
    "pq_verify",
    "envelope_seal",
    "envelope_open",
    "crack_run",
];

/// Run every check. Creates two wallets with a random label prefix and
/// deletes them again.
pub async fn run(c: &mut McpClient) -> Vec<Check> {
    let mut r = Run { checks: Vec::new() };
    let tag = format!("selftest-{:08x}", std::process::id() ^ rand_u32());
    let transport = c.transport_name;

    // --- lifecycle ------------------------------------------------------
    let caps = &c.server["capabilities"];
    let missing: Vec<&str> = ["tools", "resources", "prompts", "logging", "completions"]
        .into_iter()
        .filter(|k| caps.get(k).is_none())
        .collect();
    r.check(
        "initialize: version, server info, capabilities",
        c.server["protocolVersion"] == crate::client::PROTOCOL_VERSION
            && c.server["serverInfo"]["name"] == "pq-mcp"
            && missing.is_empty(),
        format!(
            "protocol {} server {} missing capabilities {missing:?}",
            c.server["protocolVersion"], c.server["serverInfo"]["name"]
        ),
    );
    let ping = c.request("ping", Value::Null).await;
    r.check("ping", ping == Ok(json!({})), format!("{ping:?}"));

    let unknown = c.request("no/such_method", json!({})).await;
    r.check(
        "unknown method -> -32601",
        unknown.as_ref().err().and_then(ClientError::code) == Some(-32601),
        format!("{unknown:?}"),
    );

    // --- tools ----------------------------------------------------------
    match c.list_all("tools/list", "tools").await {
        Ok((tools, pages)) => {
            let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
            let absent: Vec<&&str> = EXPECTED_TOOLS
                .iter()
                .filter(|t| !names.contains(t))
                .collect();
            let schemas = tools
                .iter()
                .all(|t| t["inputSchema"]["type"] == "object" && t["description"].is_string());
            r.check(
                "tools/list (all pages): expected tools with schemas",
                absent.is_empty() && schemas && names.len() == EXPECTED_TOOLS.len(),
                format!(
                    "{} tools in {pages} page(s), missing {absent:?}",
                    names.len()
                ),
            );
        }
        Err(e) => {
            r.check(
                "tools/list (all pages): expected tools with schemas",
                false,
                err(e),
            );
        }
    }
    let bad_cursor = c.request("tools/list", json!({ "cursor": "bogus" })).await;
    r.check(
        "tools/list with an invalid cursor -> -32602",
        bad_cursor.as_ref().err().and_then(ClientError::code) == Some(-32602),
        format!("{:?}", bad_cursor.map(|v| short(&v))),
    );
    let no_tool = c
        .request(
            "tools/call",
            json!({ "name": "no_such_tool", "arguments": {} }),
        )
        .await;
    r.check(
        "tools/call unknown tool -> -32602",
        no_tool.as_ref().err().and_then(ClientError::code) == Some(-32602),
        format!("{:?}", no_tool.map(|v| short(&v))),
    );

    let info = c.tool("pq_info", json!({})).await;
    r.result(
        "pq_info reports how this session is protected",
        info.map_err(err).and_then(|v| {
            let session = &v["session"];
            let want = match transport {
                "pq" => "pq-channel",
                "http" => "streamable-http",
                other => other,
            };
            expect(
                session["transport"] == want && session["post_quantum"] == (transport == "pq"),
                format!(
                    "transport {} post_quantum {}",
                    session["transport"], session["post_quantum"]
                ),
                format!("expected transport {want}, got {session}"),
            )
        }),
    );
    let note = c.tool("chain_note", json!({})).await;
    r.result(
        "chain_note",
        note.map_err(err).and_then(|v| {
            let text = v["note"].as_str().unwrap_or_default();
            expect(
                text.contains("ML-DSA") && text.contains("ECDSA") && text.contains("SLH-DSA"),
                format!("{} characters", text.len()),
                "note does not mention ECDSA / ML-DSA / SLH-DSA",
            )
        }),
    );

    // --- wallet: create, sign, verify ------------------------------------
    let alice = format!("{tag}-alice");
    let created = c.tool("wallet_create", json!({ "label": alice })).await;
    let wallet = match created {
        Ok(w) => {
            let text = w.to_string();
            r.check(
                "wallet_create: random wallet, no mnemonic in the result",
                w["address"]
                    .as_str()
                    .is_some_and(|a| a.len() == 42 && a.starts_with("0x"))
                    && w["public_key"]
                        .as_str()
                        .is_some_and(|k| k.len() == 2592 * 2)
                    && w.get("mnemonic").is_none()
                    && !text.contains("\"mnemonic\":"),
                format!("address {} label {}", w["address"], w["label"]),
            );
            w
        }
        Err(e) => {
            r.check(
                "wallet_create: random wallet, no mnemonic in the result",
                false,
                err(e),
            );
            return r.checks;
        }
    };
    let address = wallet["address"].as_str().unwrap_or_default().to_string();
    let public_key = wallet["public_key"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    let listed = c.tool("wallet_list", json!({})).await;
    r.result(
        "wallet_list contains the new wallet",
        listed.map_err(err).and_then(|v| {
            let found = v["wallets"]
                .as_array()
                .is_some_and(|ws| ws.iter().any(|w| w["address"] == address.as_str()));
            expect(
                found,
                format!("{} wallet(s)", v["count"]),
                "new wallet not listed",
            )
        }),
    );
    let got = c
        .tool("wallet_get", json!({ "wallet": address.to_lowercase() }))
        .await;
    r.result(
        "wallet_get by lower-case address",
        got.map_err(err).and_then(|v| {
            expect(
                v["label"] == alice.as_str(),
                "found",
                format!("got {}", short(&v)),
            )
        }),
    );

    let message = "Hello, post-quantum world!";
    let signed = c
        .tool(
            "sign_message",
            json!({ "wallet": alice, "message": message }),
        )
        .await;
    let signature = match signed {
        Ok(s) => {
            let sig = s["signature"].as_str().unwrap_or_default().to_string();
            r.check(
                "sign_message: 4627-byte ML-DSA-87 signature",
                sig.len() == 4627 * 2 && s["algorithm"] == "ML-DSA-87",
                format!("{} bytes", sig.len() / 2),
            );
            sig
        }
        Err(e) => {
            r.check("sign_message: 4627-byte ML-DSA-87 signature", false, err(e));
            String::new()
        }
    };
    let verify = |message: &str, signature: &str, address: &str| json!({ "public_key": public_key, "message": message, "signature": signature, "address": address });
    let ok = c
        .tool("verify_message", verify(message, &signature, &address))
        .await;
    r.result(
        "verify_message: genuine signature is valid",
        ok.map_err(err).and_then(|v| {
            expect(
                v["valid"] == true && v["signature_valid"] == true && v["address_matches"] == true,
                "valid",
                short(&v),
            )
        }),
    );
    let bad = c
        .tool(
            "verify_message",
            verify("Hello, post-quantum world?", &signature, &address),
        )
        .await;
    r.result(
        "verify_message: changed message is rejected",
        bad.map_err(err).and_then(|v| {
            expect(
                v["valid"] == false && v["signature_valid"] == false,
                "invalid",
                short(&v),
            )
        }),
    );
    let mut flipped = signature.clone().into_bytes();
    if let Some(b) = flipped.get_mut(100) {
        *b = if *b == b'0' { b'1' } else { b'0' };
    }
    let flipped = String::from_utf8(flipped).unwrap_or_default();
    let bad = c
        .tool("verify_message", verify(message, &flipped, &address))
        .await;
    r.result(
        "verify_message: changed signature is rejected",
        bad.map_err(err)
            .and_then(|v| expect(v["valid"] == false, "invalid", short(&v))),
    );
    let bad = c
        .tool(
            "verify_message",
            verify(
                message,
                &signature,
                "0x000000000000000000000000000000000000dEaD",
            ),
        )
        .await;
    r.result(
        "verify_message: wrong address is rejected although the signature is valid",
        bad.map_err(err).and_then(|v| {
            expect(
                v["valid"] == false
                    && v["signature_valid"] == true
                    && v["address_matches"] == false,
                "signature valid, address mismatch",
                short(&v),
            )
        }),
    );
    let alias = c
        .tool("pq_sign", json!({ "wallet": alice, "message": message }))
        .await;
    r.result(
        "pq_sign alias gives the same deterministic signature",
        alias.map_err(err).and_then(|v| {
            expect(
                v["signature"] == signature.as_str(),
                "identical",
                "signature differs",
            )
        }),
    );
    let alias = c
        .tool("pq_verify", verify(message, &signature, &address))
        .await;
    r.result(
        "pq_verify alias",
        alias
            .map_err(err)
            .and_then(|v| expect(v["valid"] == true, "valid", short(&v))),
    );

    // --- tool errors are tool results, not protocol errors ---------------
    for (name, tool, args) in [
        (
            "missing argument",
            "sign_message",
            json!({ "wallet": alice }),
        ),
        (
            "unknown argument",
            "sign_message",
            json!({ "wallet": alice, "message": "m", "extra": 1 }),
        ),
        (
            "unknown wallet",
            "sign_message",
            json!({ "wallet": "nobody-here", "message": "m" }),
        ),
        (
            "bad hex",
            "verify_message",
            json!({ "public_key": "zz", "message": "m", "signature": "00" }),
        ),
    ] {
        let outcome = c.call_tool(tool, args).await;
        r.result(
            &format!("tool error ({name}) -> isError result"),
            outcome
                .map_err(err)
                .and_then(|o| expect(o.is_error, o.text.clone(), "call succeeded")),
        );
    }

    // --- secrets ---------------------------------------------------------
    let refused = c
        .call_tool(
            "wallet_export_mnemonic",
            json!({ "wallet": alice, "confirm": false }),
        )
        .await;
    r.result(
        "wallet_export_mnemonic without confirm is refused",
        refused
            .map_err(err)
            .and_then(|o| expect(o.is_error, o.text.clone(), "exported")),
    );
    let exported = c
        .tool(
            "wallet_export_mnemonic",
            json!({ "wallet": alice, "confirm": true }),
        )
        .await;
    let mnemonic = exported
        .as_ref()
        .ok()
        .and_then(|v| v["mnemonic"].as_str())
        .unwrap_or_default()
        .to_string();
    r.check(
        "wallet_export_mnemonic with confirm returns 24 words",
        mnemonic.split_whitespace().count() == 24,
        format!("{} words", mnemonic.split_whitespace().count()),
    );
    // Same key under another spelling of the phrase must not create a second wallet.
    let respelled = format!("  {}  ", mnemonic.replace(' ', "   "));
    let dup = c
        .call_tool(
            "wallet_import",
            json!({ "mnemonic": respelled, "label": format!("{tag}-dup") }),
        )
        .await;
    r.result(
        "wallet_import of an existing key (re-spaced phrase) is refused",
        dup.map_err(err)
            .and_then(|o| expect(o.is_error, o.text.clone(), "a duplicate wallet was created")),
    );

    // --- hybrid envelope --------------------------------------------------
    let sealed = c
        .tool(
            "envelope_seal",
            json!({ "recipient": alice, "context": "room-1:7", "plaintext": "room key" }),
        )
        .await;
    let envelope = sealed
        .as_ref()
        .ok()
        .and_then(|v| v["envelope"].as_str())
        .unwrap_or_default()
        .to_string();
    r.check(
        "envelope_seal: 1642 bytes of overhead",
        sealed
            .as_ref()
            .is_ok_and(|v| v["envelope_bytes"] == 1642 + 8),
        format!("{:?}", sealed.map(|v| v["envelope_bytes"].clone())),
    );
    let opened = c
        .tool(
            "envelope_open",
            json!({ "wallet": alice, "context": "room-1:7", "envelope": envelope }),
        )
        .await;
    r.result(
        "envelope_open recovers the plaintext",
        opened
            .map_err(err)
            .and_then(|v| expect(v["plaintext"] == "room key", "room key", short(&v))),
    );
    let wrong = c
        .call_tool(
            "envelope_open",
            json!({ "wallet": alice, "context": "room-1:8", "envelope": envelope }),
        )
        .await;
    r.result(
        "envelope_open with another context fails",
        wrong
            .map_err(err)
            .and_then(|o| expect(o.is_error, o.text.clone(), "opened")),
    );

    // --- resources ---------------------------------------------------------
    let wallet_uri = format!("pq://wallet/{address}");
    match c.list_all("resources/list", "resources").await {
        Ok((resources, pages)) => {
            let uris: Vec<&str> = resources.iter().filter_map(|x| x["uri"].as_str()).collect();
            let need = [
                "pq://info",
                "pq://security/assumptions",
                "pq://spec",
                "pq://worklog",
                "pq://wallets",
                wallet_uri.as_str(),
            ];
            let absent: Vec<&&str> = need.iter().filter(|u| !uris.contains(u)).collect();
            r.check(
                "resources/list (all pages)",
                absent.is_empty(),
                format!(
                    "{} resources in {pages} page(s), missing {absent:?}",
                    uris.len()
                ),
            );
        }
        Err(e) => {
            r.check("resources/list (all pages)", false, err(e));
        }
    }
    let templates = c.request("resources/templates/list", json!({})).await;
    r.result(
        "resources/templates/list",
        templates.map_err(err).and_then(|v| {
            expect(
                v["resourceTemplates"][0]["uriTemplate"] == "pq://wallet/{address}",
                "pq://wallet/{address}",
                short(&v),
            )
        }),
    );
    let security = c.read_resource("pq://security/assumptions").await;
    r.result(
        "resources/read pq://security/assumptions has rows A1..A10",
        security.map_err(err).and_then(|text| {
            expect(
                text.contains("| A1 ")
                    && text.contains("| A10 ")
                    && text.contains("Canonical encoding"),
                format!("{} characters", text.len()),
                "assumptions table or canonical-encoding section missing",
            )
        }),
    );
    let one = c.read_resource(&wallet_uri).await;
    r.result(
        "resources/read wallet resource has no mnemonic",
        one.map_err(err).and_then(|text| {
            expect(
                text.contains(&address) && !text.contains("mnemonic"),
                "public data only",
                "unexpected content",
            )
        }),
    );
    let missing = c
        .request("resources/read", json!({ "uri": "pq://nope" }))
        .await;
    r.check(
        "resources/read unknown uri is an error",
        matches!(
            missing.as_ref().err().and_then(ClientError::code),
            Some(-32002) | Some(-32602)
        ),
        format!("{:?}", missing.map(|v| short(&v))),
    );

    // --- subscriptions -------------------------------------------------------
    c.notifications.clear();
    let subscribed = c
        .request("resources/subscribe", json!({ "uri": "pq://wallets" }))
        .await;
    let bob = format!("{tag}-bob");
    let second = c.tool("wallet_create", json!({ "label": bob })).await;
    let mut seen = Vec::new();
    while let Some(n) = c.next_notification(Duration::from_millis(600)).await {
        seen.push(n["method"].as_str().unwrap_or_default().to_string());
        if seen.iter().any(|m| m == "notifications/resources/updated")
            && seen
                .iter()
                .any(|m| m == "notifications/resources/list_changed")
        {
            break;
        }
    }
    let updated = seen.iter().any(|m| m == "notifications/resources/updated");
    let changed = seen
        .iter()
        .any(|m| m == "notifications/resources/list_changed");
    r.check(
        "resources/subscribe: creating a wallet notifies the subscriber",
        subscribed.is_ok()
            && second.is_ok()
            && (updated || changed)
            && (transport == "http" || (updated && changed)),
        format!(
            "subscribe {:?}; received {seen:?}",
            subscribed.map(|_| "ok")
        ),
    );
    let unsub = c
        .request("resources/unsubscribe", json!({ "uri": "pq://wallets" }))
        .await;
    r.check("resources/unsubscribe", unsub.is_ok(), format!("{unsub:?}"));

    // --- prompts and completion ------------------------------------------------
    match c.list_all("prompts/list", "prompts").await {
        Ok((prompts, pages)) => {
            let names: Vec<&str> = prompts.iter().filter_map(|p| p["name"].as_str()).collect();
            r.check(
                "prompts/list (all pages)",
                [
                    "sign_and_verify",
                    "crack_assumptions",
                    "pq_migration_review",
                ]
                .iter()
                .all(|n| names.contains(n)),
                format!("{names:?} in {pages} page(s)"),
            );
        }
        Err(e) => {
            r.check("prompts/list (all pages)", false, err(e));
        }
    }
    let prompt = c
        .request(
            "prompts/get",
            json!({ "name": "sign_and_verify", "arguments": { "wallet": alice, "message": "hi" } }),
        )
        .await;
    r.result(
        "prompts/get fills in the arguments",
        prompt.map_err(err).and_then(|v| {
            let text = v["messages"][0]["content"]["text"]
                .as_str()
                .unwrap_or_default();
            expect(
                v["messages"][0]["role"] == "user" && text.contains(&alice) && text.contains("hi"),
                format!("{} characters", text.len()),
                short(&v),
            )
        }),
    );
    let prompt = c
        .request(
            "prompts/get",
            json!({ "name": "sign_and_verify", "arguments": {} }),
        )
        .await;
    r.check(
        "prompts/get with a missing argument -> -32602",
        prompt.as_ref().err().and_then(ClientError::code) == Some(-32602),
        format!("{:?}", prompt.map(|v| short(&v))),
    );
    let completion = c
        .request(
            "completion/complete",
            json!({
                "ref": { "type": "ref/prompt", "name": "sign_and_verify" },
                "argument": { "name": "wallet", "value": tag },
            }),
        )
        .await;
    r.result(
        "completion/complete suggests wallet labels",
        completion.map_err(err).and_then(|v| {
            let values = v["completion"]["values"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            expect(
                values.contains(&json!(alice)) && values.contains(&json!(bob)) && values.len() == 2,
                format!("{values:?}"),
                short(&v),
            )
        }),
    );
    let completion = c
        .request(
            "completion/complete",
            json!({
                "ref": { "type": "ref/resource", "uri": "pq://wallet/{address}" },
                "argument": { "name": "address", "value": &address[..6] },
            }),
        )
        .await;
    r.result(
        "completion/complete on the resource template",
        completion.map_err(err).and_then(|v| {
            let values = v["completion"]["values"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            expect(
                values.contains(&json!(address)),
                format!("{} value(s)", values.len()),
                short(&v),
            )
        }),
    );

    // --- logging and progress -----------------------------------------------
    let level = c
        .request("logging/setLevel", json!({ "level": "debug" }))
        .await;
    c.notifications.clear();
    let crack = c.call_tool("crack_run", json!({ "demo": "all" })).await;
    let mut logs = c
        .notifications
        .iter()
        .filter(|n| n["method"] == "notifications/message")
        .count();
    let progress: Vec<f64> = c
        .notifications
        .iter()
        .filter(|n| n["method"] == "notifications/progress")
        .filter_map(|n| n["params"]["progress"].as_f64())
        .collect();
    // The final debug log may arrive just after the response on stream transports.
    while let Some(n) = c.next_notification(Duration::from_millis(200)).await {
        if n["method"] == "notifications/message" {
            logs += 1;
        }
    }
    r.result(
        "crack_run all: every executed attack is refused",
        crack.as_ref().map_err(|e| e.to_string()).and_then(|o| {
            let v = &o.structured;
            expect(
                !o.is_error
                    && v["all_defended"] == true
                    && v["executed"] == 6
                    && v["reports"].as_array().is_some_and(|a| a.len() == 7),
                v["summary"].as_str().unwrap_or_default().to_string(),
                short(v),
            )
        }),
    );
    r.check(
        "progress notifications during crack_run",
        progress.len() == 7 && progress.windows(2).all(|w| w[0] < w[1]),
        format!("progress values {progress:?}"),
    );
    r.check(
        "logging/setLevel debug -> notifications/message",
        level.is_ok() && logs >= 6,
        format!(
            "setLevel {:?}; {logs} log notification(s)",
            level.map(|_| "ok")
        ),
    );
    let quiet = c
        .request("logging/setLevel", json!({ "level": "emergency" }))
        .await;
    c.notifications.clear();
    let _ = c.tool("wallet_list", json!({})).await;
    let mut noisy = c
        .notifications
        .iter()
        .any(|n| n["method"] == "notifications/message");
    while let Some(n) = c.next_notification(Duration::from_millis(150)).await {
        noisy |= n["method"] == "notifications/message";
    }
    r.check(
        "logging/setLevel emergency silences logs",
        quiet.is_ok() && !noisy,
        format!("noisy: {noisy}"),
    );

    // --- malformed input ---------------------------------------------------
    let reply = c.send_raw_line("this is not json").await;
    let (pass, detail) = match (transport, &reply) {
        ("stdio", Ok(None)) => (
            true,
            "ignored, no reply (the SDK skips unparseable lines on stdio)".to_string(),
        ),
        (_, Ok(Some(v))) if v["error"]["code"] == -32700 => {
            (true, "-32700 Parse error".to_string())
        }
        (_, other) => (false, format!("{other:?}")),
    };
    r.check("malformed JSON -> -32700 (stdio: ignored)", pass, detail);
    let ping = c.request("ping", Value::Null).await;
    r.check(
        "session still works after malformed input",
        ping.is_ok(),
        format!("{ping:?}"),
    );

    // --- cleanup -------------------------------------------------------------
    let mut deleted = true;
    for label in [&alice, &bob] {
        deleted &= c
            .tool("wallet_delete", json!({ "wallet": label }))
            .await
            .is_ok();
    }
    let gone = c.call_tool("wallet_get", json!({ "wallet": alice })).await;
    r.check(
        "wallet_delete removes the wallets",
        deleted && gone.is_ok_and(|o| o.is_error),
        "deleted both self-test wallets",
    );
    r.checks
}

fn rand_u32() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0)
}
