//! Secrets stay inside: no tool output and no log line carries a mnemonic,
//! except the one tool whose job is to export it (ABEL-002 class: the
//! Abelian wallet printed its root seed on creation).

use std::{
    io::{BufRead, BufReader, Write},
    process::{ChildStdin, ChildStdout, Command, Stdio},
};

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_pqmcp");

struct Session {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    /// Every answer line received, verbatim.
    seen: String,
}

impl Session {
    /// Send a request and return the raw line that answers it.
    fn request(&mut self, method: &str, params: Value) -> String {
        self.next_id += 1;
        let message =
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params });
        writeln!(self.stdin, "{message}").unwrap();
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "server closed"
            );
            self.seen += &line;
            let value: Value = serde_json::from_str(&line).unwrap();
            if value["id"] == self.next_id {
                return line;
            }
        }
    }

    /// Call a tool and check that it succeeded or failed as expected.
    fn call(&mut self, name: &str, args: Value, should_work: bool) -> Value {
        let line = self.request("tools/call", json!({ "name": name, "arguments": args }));
        let value: Value = serde_json::from_str(&line).unwrap();
        let worked = value["error"].is_null() && value["result"]["isError"] != true;
        assert_eq!(worked, should_work, "{name}: {line}");
        value["result"]["structuredContent"].clone()
    }
}

#[test]
fn no_secret_in_tool_output_or_logs() {
    // Every way of asking for the MCP library's message dumps must fail.
    for log in [
        "trace",
        "rmcp=trace",
        "rmcp::service=trace",
        "warn,rmcp::service=trace,rmcp=trace",
        // a span filter has no target and used to get through
        "[serve_inner]=trace",
        "warn,[serve_inner]=trace",
        "RMCP=trace",
    ] {
        no_secret_with_log_setting(log);
    }
}

fn no_secret_with_log_setting(log_setting: &str) {
    let tmp = tempfile::tempdir().unwrap();
    // Create the server's channel identity, so its seed can be searched for.
    let made = Command::new(BIN)
        .arg("--data-dir")
        .arg(tmp.path())
        .arg("identity")
        .output()
        .unwrap();
    assert!(made.status.success());
    // The log goes to a file: a pipe nobody reads would fill up and stall
    // the server.
    let log_path = tmp.path().join("server.log");
    let mut child = Command::new(BIN)
        .arg("--data-dir")
        .arg(tmp.path())
        .env("PQ_MCP_LOG", log_setting)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(std::fs::File::create(&log_path).unwrap())
        .spawn()
        .unwrap();
    let mut s = Session {
        stdin: child.stdin.take().unwrap(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        next_id: 0,
        seen: String::new(),
    };
    let hello = s.request(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "secrets-test", "version": "0" } }),
    );
    assert!(hello.contains("serverInfo"), "{hello}");
    writeln!(
        s.stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();

    let created = s.call("wallet_create", json!({ "label": "alice" }), true);
    let address = created["address"].as_str().unwrap().to_string();
    s.call("wallet_list", json!({}), true);
    s.call("wallet_get", json!({ "wallet": "alice" }), true);
    s.call(
        "sign_message",
        json!({ "wallet": "alice", "message": "hi" }),
        true,
    );
    s.call(
        "pq_sign",
        json!({ "wallet": "alice", "message": "hi" }),
        true,
    );
    s.call("pq_info", json!({}), true);
    let sealed = s.call(
        "envelope_seal",
        json!({ "recipient": address, "context": "c", "plaintext": "note" }),
        true,
    );
    s.call(
        "envelope_open",
        json!({ "wallet": "alice", "context": "c", "envelope": sealed["envelope"] }),
        true,
    );
    // Export needs an explicit yes.
    s.call(
        "wallet_export_mnemonic",
        json!({ "wallet": "alice" }),
        false,
    );
    // Everything up to here must be free of secrets.
    let before_export = s.seen.clone();

    // The one place the secret may appear.
    let exported = s.call(
        "wallet_export_mnemonic",
        json!({ "wallet": "alice", "confirm": true }),
        true,
    );
    let mnemonic = exported["mnemonic"].as_str().unwrap().to_string();
    let words: Vec<&str> = mnemonic.split(' ').collect();
    assert_eq!(words.len(), 24);

    // Refused imports must not echo the phrase back in the error.
    let export_end = s.seen.len();
    s.call(
        "wallet_import",
        json!({ "mnemonic": format!("{mnemonic} extra") }),
        false,
    );
    s.call("wallet_import", json!({ "mnemonic": mnemonic }), false); // already exists
    let after_export = s.seen[export_end..].to_string();

    drop(s);
    child.wait().unwrap();
    let log = std::fs::read_to_string(&log_path).unwrap();

    let identity = std::fs::read_to_string(tmp.path().join("server_identity.json")).unwrap();
    let seed = serde_json::from_str::<Value>(&identity).unwrap()["seed"]
        .as_str()
        .unwrap()
        .to_string();
    for (place, text) in [
        ("tool output before export", &before_export),
        ("import errors", &after_export),
        ("log", &log),
    ] {
        // Any four words in a row of the phrase count as a leak.
        for window in words.windows(4) {
            assert!(
                !text.contains(&window.join(" ")),
                "mnemonic words in {place}"
            );
        }
        assert!(!text.contains(&seed), "identity seed in {place}");
    }
    // With a plain `trace` the log must really be busy, or finding nothing
    // in it would prove nothing. Settings that are dropped whole (a span
    // filter) legitimately leave it quiet.
    if log_setting.split(',').any(|d| d.trim() == "trace") {
        assert!(
            log.len() > 200,
            "trace logging was on, yet the log is: {log}"
        );
    }
}

/// A signature can be checked against a saved wallet by name, so a caller
/// (a model, say) does not have to send the 2,592-byte public key back.
#[test]
fn verify_against_a_saved_wallet() {
    let tmp = tempfile::tempdir().unwrap();
    let mut child = Command::new(BIN)
        .arg("--data-dir")
        .arg(tmp.path())
        .env_remove("PQ_MCP_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut s = Session {
        stdin: child.stdin.take().unwrap(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        next_id: 0,
        seen: String::new(),
    };
    s.request(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "verify-test", "version": "0" } }),
    );
    writeln!(
        s.stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();

    s.call("wallet_create", json!({ "label": "alice" }), true);
    s.call("wallet_create", json!({ "label": "bob" }), true);
    let signed = s.call(
        "sign_message",
        json!({ "wallet": "alice", "message": "hi" }),
        true,
    );
    let signature = signed["signature"].clone();

    // By wallet: the key and the address both come from the saved wallet.
    let ok = s.call(
        "verify_message",
        json!({ "wallet": "alice", "message": "hi", "signature": signature }),
        true,
    );
    assert_eq!(ok["valid"], true, "{ok}");
    assert_eq!(ok["address_matches"], true);
    assert_eq!(ok["claimed_address"], signed["address"]);
    // The same answer as with the key spelled out.
    let spelled = s.call(
        "verify_message",
        json!({ "public_key": signed["public_key"], "address": signed["address"],
                "message": "hi", "signature": signature }),
        true,
    );
    assert_eq!(spelled["valid"], true);
    // Another message, and another wallet, are both refused.
    let changed = s.call(
        "verify_message",
        json!({ "wallet": "alice", "message": "ho", "signature": signature }),
        true,
    );
    assert_eq!(changed["signature_valid"], false, "{changed}");
    let other = s.call(
        "verify_message",
        json!({ "wallet": "bob", "message": "hi", "signature": signature }),
        true,
    );
    assert_eq!(other["valid"], false, "{other}");
    // Neither key nor wallet, both at once, and an unknown wallet are errors.
    s.call(
        "verify_message",
        json!({ "message": "hi", "signature": signature }),
        false,
    );
    s.call(
        "verify_message",
        json!({ "wallet": "alice", "public_key": signed["public_key"],
                "message": "hi", "signature": signature }),
        false,
    );
    s.call(
        "verify_message",
        json!({ "wallet": "nobody", "message": "hi", "signature": signature }),
        false,
    );
    drop(s);
    child.wait().unwrap();
}
