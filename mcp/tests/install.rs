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

/// A fake `claude` that records its arguments like [`fake_claude`], and
/// whose exit code depends on the subcommand (`$2`: `remove` or `add`).
fn fake_claude_per_command(dir: &Path, remove_exit: i32, add_exit: i32) -> std::path::PathBuf {
    let path = dir.join("claude-per-command");
    let log = dir.join("calls.log");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\nprintf '%s|' \"$@\" >> '{log}'\necho >> '{log}'\n\
             case \"$2\" in\n  remove) exit {remove_exit} ;;\n  add) echo 'add refused' >&2; exit {add_exit} ;;\nesac\nexit 0\n",
            log = log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Run without `--data-dir`, in a made-up home folder: the data directory
/// comes from `$PQSTUDY_HOME` if given, else from `$HOME`. The real home
/// folder is never used.
fn run_in_home(
    home: &Path,
    pqstudy_home: Option<&Path>,
    claude: &Path,
    args: &[&str],
) -> (bool, String) {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .env("HOME", home)
        .env("PQ_MCP_CLAUDE", claude)
        .env_remove("PQSTUDY_HOME");
    if let Some(dir) = pqstudy_home {
        command.env("PQSTUDY_HOME", dir);
    }
    let out = command.output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr),
    )
}

fn calls(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("calls.log"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

/// Claude Code starts the server without this shell's environment. A data
/// directory that came from `$PQSTUDY_HOME` must therefore be written into
/// the registered command line, or the server would use another folder.
#[test]
fn data_dir_from_the_environment_is_registered() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let custom = tmp.path().join("custom data");
    fs::create_dir_all(&home).unwrap();
    let claude = fake_claude(tmp.path(), 0);

    let (ok, text) = run_in_home(&home, Some(&custom), &claude, &["install"]);
    assert!(ok, "{text}");
    let installed = custom.join("bin/pqmcp");
    assert!(installed.exists());
    assert!(
        !home.join(".postquantumstudy").exists(),
        "nothing is put in the default folder"
    );
    assert_eq!(
        calls(tmp.path())[1],
        format!(
            "mcp|add|--scope|local|pqmcp|--|{}|--data-dir|{}|stdio|",
            installed.display(),
            custom.display()
        )
    );
    // The same in --print, where the user copies the line by hand.
    let (ok, text) = run_in_home(&home, Some(&custom), &claude, &["install", "--print"]);
    assert!(ok && text.contains("--data-dir"), "{text}");
    assert!(text.contains(&custom.display().to_string()), "{text}");

    // The default folder (from $HOME alone) needs no argument: the server
    // finds it the same way.
    fs::remove_file(tmp.path().join("calls.log")).unwrap();
    let (ok, text) = run_in_home(&home, None, &claude, &["install"]);
    assert!(ok, "{text}");
    let default = home.join(".postquantumstudy");
    assert_eq!(
        calls(tmp.path())[1],
        format!(
            "mcp|add|--scope|local|pqmcp|--|{}|stdio|",
            default.join("bin/pqmcp").display()
        )
    );
    // An empty variable counts as not set.
    fs::remove_file(tmp.path().join("calls.log")).unwrap();
    let (ok, text) = run_in_home(&home, Some(Path::new("")), &claude, &["install"]);
    assert!(ok, "{text}");
    assert!(!calls(tmp.path())[1].contains("--data-dir"));

    // --data-dir is registered even when it names the default folder.
    fs::remove_file(tmp.path().join("calls.log")).unwrap();
    let (ok, text) = run_in_home(
        &home,
        None,
        &claude,
        &["--data-dir", default.to_str().unwrap(), "install"],
    );
    assert!(ok, "{text}");
    assert!(
        calls(tmp.path())[1].contains(&format!("|--data-dir|{}|stdio|", default.display())),
        "{:?}",
        calls(tmp.path())
    );
}

#[test]
fn name_and_scope_reach_claude_on_install_and_uninstall() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let claude = fake_claude(tmp.path(), 0);

    let (ok, text) = run(
        &data,
        &claude,
        &["install", "--name", "vault", "--scope", "project"],
    );
    assert!(ok, "{text}");
    assert!(
        text.contains("Registered with Claude Code as \"vault\" (scope: project)"),
        "{text}"
    );
    // The guide names the server as it was registered.
    assert!(text.contains("check that \"vault\" is connected"), "{text}");
    let installed = data.join("bin/pqmcp");
    assert_eq!(
        calls(tmp.path()),
        [
            "mcp|remove|--scope|project|vault|".to_string(),
            format!(
                "mcp|add|--scope|project|vault|--|{}|--data-dir|{}|stdio|",
                installed.display(),
                data.display()
            ),
        ]
    );

    fs::remove_file(tmp.path().join("calls.log")).unwrap();
    let (ok, text) = run(
        &data,
        &claude,
        &["uninstall", "--name", "vault", "--scope", "project"],
    );
    assert!(ok, "{text}");
    assert!(
        text.contains("Removed \"vault\" from Claude Code (scope: project)"),
        "{text}"
    );
    assert_eq!(calls(tmp.path()), ["mcp|remove|--scope|project|vault|"]);
    assert!(!installed.exists());

    // The defaults, for comparison.
    fs::remove_file(tmp.path().join("calls.log")).unwrap();
    let (ok, text) = run(&data, &claude, &["uninstall"]);
    assert!(ok, "{text}");
    assert_eq!(calls(tmp.path()), ["mcp|remove|--scope|local|pqmcp|"]);

    // Claude Code refusing to remove is reported, and is not fatal.
    let refusing = fake_claude_per_command(tmp.path(), 1, 0);
    let (ok, text) = run(&data, &refusing, &["uninstall", "--scope", "user"]);
    assert!(ok && text.contains("did not remove"), "{text}");
}

/// `claude mcp remove` runs before `claude mcp add`. If the add then fails,
/// the earlier registration is gone, and the error must say so.
#[test]
fn a_failed_add_after_a_successful_remove_is_spelled_out() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");

    let lost = "was removed and no new one was added";
    let claude = fake_claude_per_command(tmp.path(), 0, 1);
    let (ok, text) = run(&data, &claude, &["install", "--name", "vault"]);
    assert!(!ok, "{text}");
    assert!(text.contains(lost) && text.contains("\"vault\""), "{text}");
    assert!(
        text.contains("add refused"),
        "Claude Code's own words: {text}"
    );
    assert!(text.contains("Register it by hand"), "{text}");
    assert_eq!(calls(tmp.path()).len(), 2);

    // Nothing was registered before (remove fails): nothing was lost, and
    // the message must not claim otherwise.
    let claude = fake_claude_per_command(tmp.path(), 1, 1);
    let (ok, text) = run(&data, &claude, &["install", "--name", "vault"]);
    assert!(!ok && text.contains("Register it by hand"), "{text}");
    assert!(!text.contains(lost), "{text}");
}

/// "Not found" is one thing; a `claude` that exists and cannot be run is an
/// error, not a reason to say "install Claude Code".
#[test]
fn a_claude_that_cannot_be_run_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let not_a_program = tmp.path().join("claude-not-executable");
    fs::write(&not_a_program, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&not_a_program, fs::Permissions::from_mode(0o644)).unwrap();

    let (ok, text) = run(&data, &not_a_program, &["install"]);
    assert!(!ok, "{text}");
    assert!(text.contains("could not run Claude Code"), "{text}");
    assert!(!text.contains("was not found"), "{text}");
    assert!(!text.contains("Registered"), "{text}");
    assert!(text.contains("Register it by hand"), "{text}");
    assert!(data.join("bin/pqmcp").exists(), "the copy was made");

    let (ok, text) = run(&data, &not_a_program, &["uninstall"]);
    assert!(!ok, "{text}");
    assert!(
        text.contains("could not run Claude Code") && text.contains("may still be registered"),
        "{text}"
    );
    assert!(!text.contains("was not found"), "{text}");
    assert!(
        !data.join("bin/pqmcp").exists(),
        "the copy is still deleted"
    );

    // Not installed at all stays a notice, with exit code 0.
    let (ok, text) = run(&data, Path::new("/no/such/claude"), &["uninstall"]);
    assert!(ok && text.contains("was not found"), "{text}");
}
