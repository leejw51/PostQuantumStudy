//! `pqmcp install` end to end, with a stand-in for Claude Code that records
//! how it was called. The real `claude` is never touched.
#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const BIN: &str = env!("CARGO_BIN_EXE_pqmcp");

/// A fake `claude` that appends its arguments to `calls.log`.
fn fake_claude(dir: &Path, exit: i32) -> std::path::PathBuf {
    let path = dir.join("claude");
    let log = dir.join("calls.log");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\nprintf '%s|' \"$@\" >> '{}'\necho >> '{}'\nexit {exit}\n",
            log.display(),
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn run(data: &Path, claude: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(BIN)
        .arg("--data-dir")
        .arg(data)
        .args(args)
        .env("PQ_MCP_CLAUDE", claude)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr),
    )
}

#[test]
fn install_registers_a_working_server_and_uninstall_removes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let claude = fake_claude(tmp.path(), 0);

    let (ok, text) = run(&data, &claude, &["install", "--print"]);
    assert!(ok && text.contains("Would run:"), "{text}");
    assert!(!data.join("bin/pqmcp").exists(), "--print changes nothing");
    assert!(!tmp.path().join("calls.log").exists());

    let (ok, text) = run(&data, &claude, &["install"]);
    assert!(ok, "{text}");
    for want in [
        "Installed",
        "Registered",
        "SAMPLE PROMPTS",
        "Sign the message",
    ] {
        assert!(text.contains(want), "missing {want:?} in:\n{text}");
    }
    let installed = data.join("bin/pqmcp");
    assert!(installed.exists());

    // Claude Code was asked to drop any old entry, then to add this one.
    let calls = fs::read_to_string(tmp.path().join("calls.log")).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines[0], "mcp|remove|--scope|local|pqmcp|");
    assert_eq!(
        lines[1],
        format!(
            "mcp|add|--scope|local|pqmcp|--|{}|--data-dir|{}|stdio|",
            installed.display(),
            data.display()
        )
    );

    // The registered command line really is an MCP server.
    let registered: Vec<&str> = lines[1]
        .split('|')
        .skip(6)
        .filter(|s| !s.is_empty())
        .collect();
    let mut child = Command::new(registered[0])
        .args(&registered[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    use std::io::{BufRead, BufReader, Write};
    let mut stdin = child.stdin.take().unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"t","version":"0"}}}}}}"#
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("\"serverInfo\""), "{line}");
    drop(stdin);
    let _ = child.wait();

    // Installing again over the existing copy works.
    assert!(run(&data, &claude, &["install", "--scope", "user"]).0);

    let (ok, text) = run(&data, &claude, &["uninstall"]);
    assert!(ok && text.contains("were kept"), "{text}");
    assert!(!installed.exists());
    assert!(data.join("wallets").exists(), "wallets are kept");
}

#[test]
fn failures_are_reported_with_a_way_forward() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");

    // Claude Code refuses: non-zero exit, and the manual command is shown.
    let refusing = fake_claude(tmp.path(), 1);
    let (ok, text) = run(&data, &refusing, &["install"]);
    assert!(!ok && text.contains("Register it by hand"), "{text}");

    // Claude Code is not installed: the program is still installed.
    let (ok, text) = run(&data, Path::new("/no/such/claude"), &["install"]);
    assert!(
        ok && text.contains("was not found") && text.contains("mcpServers"),
        "{text}"
    );
    assert!(data.join("bin/pqmcp").exists());

    let (ok, text) = run(&data, &refusing, &["install", "--scope", "everyone"]);
    assert!(!ok && text.contains("scope must be"), "{text}");

    let (ok, text) = run(&data, &refusing, &["guide"]);
    assert!(ok && text.contains("verify again"), "{text}");
}
