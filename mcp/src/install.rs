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
    /// Data directory to write into the registered command line; `None`
    /// when the server finds the same folder on its own. See
    /// [`registered_data_dir`].
    pub registered_data_dir: Option<PathBuf>,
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

/// The directory the registered command line must name, if any.
///
/// Claude Code starts the server later, from another place and without the
/// environment of this shell. A folder that came from `--data-dir` or from
/// `$PQSTUDY_HOME` is therefore written into the registration; only the
/// default (`~/.postquantumstudy`, which the server finds from `$HOME`) is
/// left out. `in_effect` and `default` are absolute paths.
pub fn registered_data_dir(
    given_on_command_line: bool,
    in_effect: &Path,
    default: Option<&Path>,
) -> Option<PathBuf> {
    (given_on_command_line || default != Some(in_effect)).then(|| in_effect.to_path_buf())
}

/// Arguments Claude Code starts the server with.
pub fn server_args(registered_data_dir: Option<&Path>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(dir) = registered_data_dir {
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

/// Copy the running program to `dest`.
fn copy_self(dest: &Path) -> anyhow::Result<()> {
    let current = std::env::current_exe()?;
    if fs::canonicalize(&current).ok() == fs::canonicalize(dest).ok() {
        return Ok(());
    }
    copy_program(&current, dest)
}

/// Copy `source` to `dest` through a temporary file, so a copy that Claude
/// Code is running right now is replaced, not overwritten. Whatever fails,
/// the temporary file does not stay behind.
fn copy_program(source: &Path, dest: &Path) -> anyhow::Result<()> {
    let dir = dest
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent directory for {}", dest.display()))?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".pqmcp.{}.tmp", std::process::id()));
    let copied = fs::copy(source, &tmp).and_then(|_| fs::rename(&tmp, dest));
    if let Err(e) = copied {
        // A copy that stopped half way (disk full, source unreadable) may
        // have created the file already.
        let _ = fs::remove_file(&tmp);
        anyhow::bail!("copy {} to {}: {e}", source.display(), dest.display());
    }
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
    let server_args = server_args(opts.registered_data_dir.as_deref());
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

    // `claude mcp add` refuses a name that is taken, so an earlier
    // registration of this name in this scope is dropped first. Whether that
    // removed something is remembered: if the add then fails, the user has
    // lost a registration and must be told.
    let removed = match Command::new(&claude)
        .args(["mcp", "remove", "--scope", &opts.scope, &opts.name])
        .output()
    {
        Ok(out) => out.status.success(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!(
                "2. Claude Code (`{claude}`) was not found, so nothing was registered.\n   \
                 After installing it, run:\n     {}\n   or add this to .mcp.json:\n{}",
                shell_line(&claude, &add),
                manual_json(&opts.name, &dest, &server_args)
            );
            println!("3. Data       {}\n", opts.data_dir.display());
            print!("{}", guide(&opts.name));
            return Ok(());
        }
        // Found but not runnable (no permission, not a program, ...): the
        // user asked for a registration and did not get one.
        Err(e) => anyhow::bail!(
            "could not run Claude Code (`{claude}`): {e}\n\
             The program is installed. Register it by hand:\n  {}",
            shell_line(&claude, &add)
        ),
    };
    let lost = if removed {
        format!(
            "\nThe earlier registration of \"{}\" (scope: {}) was removed and no new one was added: \
             Claude Code has no \"{}\" server now.",
            opts.name, opts.scope, opts.name
        )
    } else {
        String::new()
    };
    match Command::new(&claude).args(&add).output() {
        Ok(out) if out.status.success() => {
            println!(
                "2. Registered with Claude Code as \"{}\" (scope: {})",
                opts.name, opts.scope
            );
        }
        Ok(out) => {
            anyhow::bail!(
                "`{}` failed: {}{}{lost}\nThe program is installed. Register it by hand:\n  {}",
                shell_line(&claude, &add[..2]),
                String::from_utf8_lossy(&out.stderr).trim(),
                String::from_utf8_lossy(&out.stdout).trim(),
                shell_line(&claude, &add)
            );
        }
        Err(e) => anyhow::bail!(
            "could not run Claude Code (`{claude}`): {e}{lost}\n\
             The program is installed. Register it by hand:\n  {}",
            shell_line(&claude, &add)
        ),
    }
    println!("3. Data       {}\n", opts.data_dir.display());
    print!("{}", guide(&opts.name));
    Ok(())
}

pub fn uninstall(opts: &Options) -> anyhow::Result<()> {
    let claude = claude_program();
    // The installed copy is deleted whatever Claude Code says; a failure to
    // even run Claude Code is reported at the end, as an error.
    let failed = match Command::new(&claude)
        .args(["mcp", "remove", "--scope", &opts.scope, &opts.name])
        .output()
    {
        Ok(out) if out.status.success() => {
            println!(
                "Removed \"{}\" from Claude Code (scope: {})",
                opts.name, opts.scope
            );
            None
        }
        Ok(out) => {
            println!(
                "Claude Code did not remove \"{}\": {}",
                opts.name,
                String::from_utf8_lossy(&out.stderr).trim()
            );
            None
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("Claude Code (`{claude}`) was not found; nothing to unregister.");
            None
        }
        Err(e) => Some(e),
    };
    let dest = installed_path(&opts.data_dir);
    if dest.exists() {
        fs::remove_file(&dest)?;
        println!("Deleted {}", dest.display());
    }
    println!("Wallets and keys in {} were kept.", opts.data_dir.display());
    if let Some(e) = failed {
        anyhow::bail!(
            "could not run Claude Code (`{claude}`): {e}\n\"{}\" may still be registered. Remove it by hand:\n  {}",
            opts.name,
            shell_line(
                &claude,
                &["mcp", "remove", "--scope", &opts.scope, &opts.name].map(String::from)
            )
        );
    }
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

  Encrypt to a wallet (hybrid secp256k1 ECDH + ML-KEM-1024 envelope)
    > Seal the text "meet at noon" for alice with context "notes", then open it.

  Test the security assumptions
    > Run every demo of the channel self-test and tell me which security assumption each one tests.
    > Run the canonical-encoding demo of the channel self-test and explain what it has to do with ABEL-001.
    (Some model providers refuse a request that says "crack" or "attack",
    so these prompts say "self-test". The tool is crack_run.)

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

    #[test]
    fn data_dir_is_registered_unless_it_is_the_default() {
        let default = Path::new("/home/u/.postquantumstudy");
        let other = Path::new("/srv/pq");
        // The default folder, found from $HOME: nothing to write down.
        assert_eq!(registered_data_dir(false, default, Some(default)), None);
        // From $PQSTUDY_HOME: Claude Code will not have that variable.
        assert_eq!(
            registered_data_dir(false, other, Some(default)).as_deref(),
            Some(other)
        );
        // From --data-dir, even when it names the default folder.
        assert_eq!(
            registered_data_dir(true, default, Some(default)).as_deref(),
            Some(default)
        );
        assert_eq!(
            registered_data_dir(true, other, Some(default)).as_deref(),
            Some(other)
        );
        // No $HOME: there is no default to rely on.
        assert_eq!(
            registered_data_dir(false, other, None).as_deref(),
            Some(other)
        );
    }

    /// A copy that fails leaves no `.pqmcp.<pid>.tmp` in the bin folder.
    #[test]
    fn failed_copy_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        let leftovers = || -> Vec<String> {
            fs::read_dir(&bin)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".tmp"))
                .collect()
        };
        let source = tmp.path().join("program");
        fs::write(&source, b"#!/bin/sh\n").unwrap();

        // The copy works, the rename cannot: the target is a folder with
        // something in it.
        let dest = bin.join("pqmcp");
        fs::create_dir_all(dest.join("in-the-way")).unwrap();
        assert!(copy_program(&source, &dest).is_err());
        assert!(leftovers().is_empty(), "{:?}", leftovers());

        // The copy itself fails: there is no source.
        fs::remove_dir_all(&dest).unwrap();
        assert!(copy_program(&tmp.path().join("missing"), &dest).is_err());
        assert!(leftovers().is_empty(), "{:?}", leftovers());
        assert!(!dest.exists());

        // And a good copy replaces an existing file.
        fs::write(&dest, b"old").unwrap();
        copy_program(&source, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"#!/bin/sh\n");
        assert!(leftovers().is_empty());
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
