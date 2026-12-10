//! `pqmcp install`: put this program in a stable place, register it with
//! Claude Code as a stdio MCP server, and print how to use it.
//!
//! Registration goes through Claude Code's own `claude mcp add`, so its
//! configuration files are never edited here.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Environment variable naming the Claude Code program (default `claude`).
pub const ENV_CLAUDE: &str = "PQ_MCP_CLAUDE";

pub struct Options {
    /// Name the server is registered under.
    pub name: String,
    /// Claude Code scope: `local` (this project, private), `user` (all your
    /// projects) or `project` (shared through `.mcp.json`).
    pub scope: String,
    /// Only show what would be done.
    pub print: bool,
    /// Data directory given on the command line, if any.
    pub explicit_data_dir: Option<PathBuf>,
    /// Data directory in effect.
    pub data_dir: PathBuf,
}

fn claude_program() -> String {
    std::env::var(ENV_CLAUDE)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "claude".into())
}

/// Where the installed copy lives.
pub fn installed_path(data_dir: &Path) -> PathBuf {
    data_dir.join("bin").join("pqmcp")
}

/// Arguments Claude Code starts the server with.
pub fn server_args(explicit_data_dir: Option<&Path>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(dir) = explicit_data_dir {
        args.push("--data-dir".into());
        args.push(dir.display().to_string());
    }
    args.push("stdio".into());
    args
}

/// Arguments for `claude mcp add`.
pub fn add_args(name: &str, scope: &str, program: &Path, server_args: &[String]) -> Vec<String> {
    let mut args: Vec<String> = ["mcp", "add", "--scope", scope, name, "--"]
        .map(String::from)
        .into();
    args.push(program.display().to_string());
    args.extend(server_args.iter().cloned());
    args
}

/// The same registration as an `.mcp.json` entry, for doing it by hand.
pub fn manual_json(name: &str, program: &Path, server_args: &[String]) -> String {
    let entry = serde_json::json!({
        "mcpServers": { name: { "command": program, "args": server_args } }
    });
    serde_json::to_string_pretty(&entry).unwrap_or_default()
}

/// Copy the running program to `dest` (through a temporary file, so a copy
/// that Claude Code is running right now is replaced, not overwritten).
fn copy_self(dest: &Path) -> anyhow::Result<()> {
    let current = std::env::current_exe()?;
    if fs::canonicalize(&current).ok() == fs::canonicalize(dest).ok() {
        return Ok(());
    }
    let dir = dest
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent directory for {}", dest.display()))?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".pqmcp.{}.tmp", std::process::id()));
    fs::copy(&current, &tmp)?;
    fs::rename(&tmp, dest).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    Ok(())
}

fn shell_line(program: &str, args: &[String]) -> String {
    std::iter::once(program.to_string())
        .chain(args.iter().map(|a| {
            if a.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./=:".contains(c))
            {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\\''"))
            }
        }))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn install(opts: &Options) -> anyhow::Result<()> {
    if !["local", "user", "project"].contains(&opts.scope.as_str()) {
        anyhow::bail!("scope must be local, user or project");
    }
    let dest = installed_path(&opts.data_dir);
    let server_args = server_args(opts.explicit_data_dir.as_deref());
    let claude = claude_program();
    let add = add_args(&opts.name, &opts.scope, &dest, &server_args);

    if opts.print {
        println!("Would copy this program to {}", dest.display());
        println!("Would run: {}", shell_line(&claude, &add));
        println!(
            "\nOr add this to .mcp.json by hand:\n{}",
            manual_json(&opts.name, &dest, &server_args)
        );
        return Ok(());
    }

    copy_self(&dest)?;
    println!("1. Installed  {}", dest.display());

    // Replace an earlier registration of the same name in the same scope.
    let _ = Command::new(&claude)
        .args(["mcp", "remove", "--scope", &opts.scope, &opts.name])
        .output();
    match Command::new(&claude).args(&add).output() {
        Ok(out) if out.status.success() => {
            println!(
                "2. Registered with Claude Code as \"{}\" (scope: {})",
                opts.name, opts.scope
            );
        }
        Ok(out) => {
            anyhow::bail!(
                "`{}` failed: {}{}\nThe program is installed. Register it by hand:\n  {}",
                shell_line(&claude, &add[..2]),
                String::from_utf8_lossy(&out.stderr).trim(),
                String::from_utf8_lossy(&out.stdout).trim(),
                shell_line(&claude, &add)
            );
        }
        Err(_) => {
            println!(
                "2. Claude Code (`{claude}`) was not found, so nothing was registered.\n   \
                 After installing it, run:\n     {}\n   or add this to .mcp.json:\n{}",
                shell_line(&claude, &add),
                manual_json(&opts.name, &dest, &server_args)
            );
        }
    }
    println!("3. Data       {}\n", opts.data_dir.display());
    print!("{}", guide(&opts.name));
    Ok(())
}

pub fn uninstall(opts: &Options) -> anyhow::Result<()> {
    let claude = claude_program();
    match Command::new(&claude)
        .args(["mcp", "remove", "--scope", &opts.scope, &opts.name])
        .output()
    {
        Ok(out) if out.status.success() => println!(
            "Removed \"{}\" from Claude Code (scope: {})",
            opts.name, opts.scope
        ),
        Ok(out) => println!(
            "Claude Code did not remove \"{}\": {}",
            opts.name,
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(_) => println!("Claude Code (`{claude}`) was not found; nothing to unregister."),
    }
    let dest = installed_path(&opts.data_dir);
    if dest.exists() {
        fs::remove_file(&dest)?;
        println!("Deleted {}", dest.display());
    }
    println!("Wallets and keys in {} were kept.", opts.data_dir.display());
    Ok(())
}

/// How to use the server from Claude Code, with prompts to paste.
pub fn guide(name: &str) -> String {
    format!(
        r#"HOW TO USE IT
  Start Claude Code (`claude`) in this folder, or restart it if it is open.
  Type /mcp to check that "{name}" is connected. Then ask in plain words.

SAMPLE PROMPTS
  Wallet
    > Create a post-quantum wallet called alice and show me its address.
    > List my wallets.

  Sign
    > Sign the message "I approve transfer 42" with the alice wallet.

  Verify
    > Verify that signature against the message and alice's public key.
    > Change one word of the message and verify again. It should fail.

  Encrypt to a wallet (hybrid X25519 + ML-KEM envelope)
    > Seal the text "meet at noon" for alice with context "notes", then open it.

  Break the security assumptions
    > Run all the crack demos and tell me which assumption each one tests.
    > Run the canonical demo and explain what it has to do with ABEL-001.

  Learn
    > Use pq_info: which algorithms and key sizes does this server use?
    > Which layer 1 signatures does a quantum computer break, and what replaces them?
    > Read the pq://security/assumptions resource and summarise the ten assumptions.

TOOLS
  wallet_create  wallet_list  wallet_get  wallet_delete  wallet_import
  wallet_export_mnemonic  sign_message  verify_message  pq_sign  pq_verify
  envelope_seal  envelope_open  crack_run  pq_info  chain_note

GOOD TO KNOW
  - Signatures are ML-DSA-87 (4627 bytes). Claude passes them between tools
    for you; ask for "the first 32 hex characters" if you only want a look.
  - Claude Code talks to this server over a local pipe (stdio): plaintext,
    safe only as far as this computer is. The post-quantum channel is for
    remote use: `pqmcp pq`.
  - What Claude reads from a tool goes to the model provider. Do not ask it
    to export a mnemonic you care about.
  - Remove it again with: pqmcp uninstall
  - Show this text again with: pqmcp guide
  - Every command: pqmcp help
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_arguments() {
        let program = Path::new("/home/u/.postquantumstudy/bin/pqmcp");
        assert_eq!(server_args(None), ["stdio"]);
        let with_dir = server_args(Some(Path::new("/tmp/my data")));
        assert_eq!(with_dir, ["--data-dir", "/tmp/my data", "stdio"]);
        let add = add_args("pqmcp", "local", program, &with_dir);
        assert_eq!(
            add,
            [
                "mcp",
                "add",
                "--scope",
                "local",
                "pqmcp",
                "--",
                "/home/u/.postquantumstudy/bin/pqmcp",
                "--data-dir",
                "/tmp/my data",
                "stdio"
            ]
        );
        assert!(shell_line("claude", &add).contains("'/tmp/my data'"));
        let json: serde_json::Value =
            serde_json::from_str(&manual_json("pqmcp", program, &with_dir)).unwrap();
        assert_eq!(json["mcpServers"]["pqmcp"]["args"][2], "stdio");
    }

    /// The guide must not name a tool the server does not have.
    #[test]
    fn guide_lists_exactly_the_servers_tools() {
        let text = guide("pqmcp");
        let section = text
            .split("TOOLS")
            .nth(1)
            .unwrap()
            .split("GOOD TO KNOW")
            .next()
            .unwrap();
        let mut listed: Vec<&str> = section.split_whitespace().collect();
        listed.sort_unstable();
        let mut real: Vec<String> = crate::server::all_tools()
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        real.sort_unstable();
        assert_eq!(listed, real);
    }
}
