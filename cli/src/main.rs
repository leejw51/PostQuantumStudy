//! pq-cli: command-line MCP client for testing pq-mcp over stdio, HTTP and
//! the post-quantum channel.
#![forbid(unsafe_code)]

use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use pq_cli::{
    chat::{Chat, Event, Provider, SAFE_TOOLS, WITHHELD_TOOLS},
    client::Endpoint,
    selftest, McpClient,
};
use pq_mcp::{attacks, channel::ServerPin, store::Store};
use serde_json::{json, Value};

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum Via {
    /// Spawn `pq-mcp stdio` as a child process
    Stdio,
    /// Streamable HTTP
    Http,
    /// Hybrid post-quantum channel over TCP
    Pq,
}

#[derive(Parser)]
#[command(
    name = "pq-cli",
    version,
    about = "MCP client for pq-mcp (stdio, HTTP, post-quantum channel)"
)]
struct Cli {
    /// Transport to the server
    #[arg(long, short = 't', value_enum, default_value = "stdio", global = true)]
    transport: Via,
    /// Server binary for --transport stdio [default: pq-mcp next to this binary]
    #[arg(long, global = true)]
    server: Option<PathBuf>,
    /// URL for --transport http
    #[arg(long, default_value = "http://127.0.0.1:8787/mcp", global = true)]
    url: String,
    /// Bearer token for --transport http
    #[arg(long, env = "PQ_MCP_TOKEN", hide_env_values = true, global = true)]
    token: Option<String>,
    /// Address for --transport pq
    #[arg(long, default_value = "127.0.0.1:8788", global = true)]
    addr: String,
    /// Pinned server fingerprint for --transport pq (hex). Without it the
    /// fingerprint remembered for the address is used, or trust on first use
    #[arg(long, global = true)]
    server_key: Option<String>,
    /// Sign the handshake with this client's identity (for --allow-client servers)
    #[arg(long, global = true)]
    auth: bool,
    /// Data directory [default: $PQSTUDY_HOME or ~/.postquantumstudy]
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// Print raw JSON results
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Server info, capabilities and how this session is protected
    Info,
    /// List tools
    Tools,
    /// Call a tool: `call sign_message wallet=alice message=hi` or `call NAME --args '{...}'`
    Call {
        name: String,
        /// key=value arguments (values are strings; true/false become booleans)
        pairs: Vec<String>,
        /// Arguments as a JSON object
        #[arg(long)]
        args: Option<String>,
    },
    /// List resources and templates
    Resources,
    /// Read a resource
    Read { uri: String },
    /// List prompts
    Prompts,
    /// Get a prompt: `prompt sign_and_verify wallet=alice message=hi`
    Prompt { name: String, pairs: Vec<String> },
    /// Send any JSON-RPC request: `raw tools/list '{}'`
    Raw {
        method: String,
        params: Option<String>,
    },
    /// Create a random wallet
    Create { label: Option<String> },
    /// List wallets
    Wallets,
    /// Sign a message
    Sign { wallet: String, message: String },
    /// Verify a signature (public key and signature in hex)
    Verify {
        public_key: String,
        message: String,
        signature: String,
        #[arg(long)]
        address: Option<String>,
    },
    /// One full run: connect, tools/list, create wallet, sign, verify, tamper
    Demo,
    /// Crack the security assumptions. Default: through the crack_run tool.
    /// With --live: attack the PQ listener at --addr directly from this process
    Crack {
        /// downgrade, mitm, replay, tamper, reorder, canonical, oversize, classical or all
        #[arg(default_value = "all")]
        demo: String,
        #[arg(long)]
        live: bool,
    },
    /// Run the conformance checklist against the server
    Selftest,
    /// Chat with a language model that can call the server's tools.
    /// Needs one of XAI_API_KEY, ANTHROPIC_API_KEY, OPENAI_API_KEY, MUSE_API_KEY
    Chat {
        /// xai (grok), anthropic (claude), openai (gpt) or muse (meta)
        /// [default: the first one whose API key is set, in that order]
        #[arg(long, short = 'p')]
        provider: Option<String>,
        /// Model id [default: the provider's default]
        #[arg(long, short = 'm')]
        model: Option<String>,
        /// Run every tool the model asks for without asking you first. Without
        /// it you are asked before any tool that changes wallets or uses a
        /// private key (create, delete, sign, seal, open); only pq_info,
        /// chain_note, wallet_list, wallet_get, verify_message, pq_verify and
        /// crack_run run unasked. With no terminal to ask on, the answer is no
        #[arg(long)]
        yes: bool,
        /// One message; print the reply and exit. Without it: interactive
        message: Vec<String>,
    },
    /// Print this client's identity fingerprint (for the server's --allow-client)
    Identity,
}

fn data_dir(cli: &Cli) -> Result<PathBuf> {
    Store::resolve_dir(cli.data_dir.clone()).map_err(anyhow::Error::msg)
}

async fn connect(cli: &Cli) -> Result<McpClient> {
    let dir = data_dir(cli)?;
    let endpoint = match cli.transport {
        Via::Stdio => Endpoint::Stdio {
            program: cli
                .server
                .clone()
                .unwrap_or_else(pq_cli::sibling_server_binary),
            args: vec![
                "--data-dir".into(),
                dir.display().to_string(),
                "stdio".into(),
            ],
        },
        Via::Http => Endpoint::Http {
            url: cli.url.clone(),
            token: cli.token.clone(),
        },
        Via::Pq => {
            let pin = pq_cli::resolve_pin(&dir, &cli.addr, cli.server_key.as_deref())
                .map_err(anyhow::Error::msg)?;
            let identity = if cli.auth {
                let store = Store::open(&dir).map_err(anyhow::Error::msg)?;
                Some(
                    store
                        .load_or_create_identity("client")
                        .map_err(anyhow::Error::msg)?,
                )
            } else {
                None
            };
            let first_use = pin == ServerPin::TrustOnFirstUse;
            let client = McpClient::connect(Endpoint::Pq {
                addr: cli.addr.clone(),
                pin,
                identity,
            })
            .await?;
            if let (true, Some(key)) = (first_use, &client.server_key) {
                let fp = key.fingerprint_hex();
                eprintln!(
                    "warning: first connection to {}: trusting server key {fp} and remembering it.\n         \
                     This connection was not protected against a man in the middle; compare the\n         \
                     fingerprint with `pq-mcp identity` on the server.",
                    cli.addr
                );
                pq_cli::remember_server(&dir, &cli.addr, &fp).map_err(anyhow::Error::msg)?;
            }
            return Ok(client);
        }
    };
    Ok(McpClient::connect(endpoint).await?)
}

fn pairs_to_object(pairs: &[String], json_args: Option<&str>) -> Result<Value> {
    let mut object = match json_args {
        Some(text) => match serde_json::from_str::<Value>(text).context("--args is not JSON")? {
            Value::Object(map) => map,
            _ => bail!("--args must be a JSON object"),
        },
        None => serde_json::Map::new(),
    };
    for pair in pairs {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| anyhow!("expected key=value, got {pair:?}"))?;
        let value = match value {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            other => Value::String(other.to_string()),
        };
        object.insert(key.to_string(), value);
    }
    Ok(Value::Object(object))
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// Shorten long hex strings so results stay readable on a terminal.
fn abbreviate(value: &Value) -> Value {
    match value {
        Value::String(s) if s.len() > 96 && s.chars().all(|c| c.is_ascii_hexdigit()) => {
            Value::String(format!(
                "{}...{} ({} bytes)",
                &s[..24],
                &s[s.len() - 8..],
                s.len() / 2
            ))
        }
        Value::Array(a) => Value::Array(a.iter().map(abbreviate).collect()),
        Value::Object(o) => {
            Value::Object(o.iter().map(|(k, v)| (k.clone(), abbreviate(v))).collect())
        }
        other => other.clone(),
    }
}

fn show(cli: &Cli, value: &Value) {
    if cli.json {
        println!("{value}");
    } else {
        println!("{}", pretty(&abbreviate(value)));
    }
}

fn print_notifications(client: &mut McpClient) {
    for n in client.notifications.drain(..) {
        match n["method"].as_str() {
            Some("notifications/progress") => eprintln!(
                "  [progress {}/{}] {}",
                n["params"]["progress"],
                n["params"]["total"],
                n["params"]["message"].as_str().unwrap_or_default()
            ),
            Some("notifications/message") => {
                eprintln!(
                    "  [log {}] {}",
                    n["params"]["level"].as_str().unwrap_or("?"),
                    n["params"]["data"]
                )
            }
            Some(other) => eprintln!("  [{other}]"),
            None => eprintln!("  [message] {n}"),
        }
    }
}

async fn call(cli: &Cli, client: &mut McpClient, name: &str, args: Value) -> Result<Value> {
    let outcome = client.call_tool(name, args).await?;
    print_notifications(client);
    if outcome.is_error {
        bail!("tool {name} failed: {}", outcome.text);
    }
    show(cli, &outcome.structured);
    Ok(outcome.structured)
}

fn print_reports(value: &Value) -> bool {
    let reports = match value.get("reports").and_then(Value::as_array) {
        Some(r) => r.clone(),
        None => value.as_array().cloned().unwrap_or_default(),
    };
    let mut all = true;
    for r in &reports {
        let executed = r["executed"] == true;
        let defended = r["defended"] == true;
        let verdict = match (executed, defended) {
            (false, _) => "EXPLAINED (not executed)",
            (true, true) => "DEFENDED",
            (true, false) => "NOT DEFENDED",
        };
        all &= !executed || defended;
        println!(
            "\n== {} [{}] {verdict}",
            r["title"].as_str().unwrap_or_default(),
            r["assumptions"]
                .as_array()
                .map(|a| a
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "))
                .unwrap_or_default()
        );
        println!("   target : {}", r["target"].as_str().unwrap_or_default());
        println!("   attack : {}", r["attack"].as_str().unwrap_or_default());
        for s in r["steps"].as_array().into_iter().flatten() {
            let mark = if !executed {
                "-"
            } else if s["ok"] == true {
                "ok"
            } else {
                "!!"
            };
            println!("   [{mark}] {}", s["attempt"].as_str().unwrap_or_default());
            println!("        -> {}", s["observed"].as_str().unwrap_or_default());
        }
        println!("   lesson : {}", r["lesson"].as_str().unwrap_or_default());
    }
    all
}

async fn demo(cli: &Cli, client: &mut McpClient) -> Result<()> {
    println!("== connected over {} ==", client.transport_name);
    if let Some(key) = &client.server_key {
        println!(
            "post-quantum handshake ok: X25519+ML-KEM-768, server key {}",
            key.fingerprint_hex()
        );
    }
    println!(
        "server: {} {} (MCP {})",
        client.server["serverInfo"]["name"]
            .as_str()
            .unwrap_or_default(),
        client.server["serverInfo"]["version"]
            .as_str()
            .unwrap_or_default(),
        client.server["protocolVersion"]
            .as_str()
            .unwrap_or_default()
    );
    let info = client.tool("pq_info", json!({})).await?;
    println!(
        "session protection: {}",
        info["session"]["protection"].as_str().unwrap_or_default()
    );

    let (tools, _) = client.list_all("tools/list", "tools").await?;
    println!("\n== tools/list: {} tools ==", tools.len());
    for t in &tools {
        println!(
            "  {:24} {}",
            t["name"].as_str().unwrap_or_default(),
            t["title"].as_str().unwrap_or_default()
        );
    }

    println!("\n== tools/call wallet_create ==");
    let wallet = client.tool("wallet_create", json!({})).await?;
    let address = wallet["address"].as_str().unwrap_or_default().to_string();
    println!(
        "address    : {address}  (label {})",
        wallet["label"].as_str().unwrap_or_default()
    );
    println!(
        "public key : {}",
        abbreviate(&wallet["public_key"])
            .as_str()
            .unwrap_or_default()
    );

    let message = "Hello, post-quantum world!";
    println!("\n== tools/call sign_message ==");
    let signed = client
        .tool(
            "sign_message",
            json!({ "wallet": address, "message": message }),
        )
        .await?;
    println!("message    : {message:?}");
    println!(
        "signature  : {}",
        abbreviate(&signed["signature"])
            .as_str()
            .unwrap_or_default()
    );

    println!("\n== tools/call verify_message ==");
    let verify = |m: &str| json!({ "public_key": wallet["public_key"], "message": m, "signature": signed["signature"], "address": address });
    let good = client.tool("verify_message", verify(message)).await?;
    println!("genuine message  : valid = {}", good["valid"]);
    let bad = client
        .tool("verify_message", verify("Hello, post-quantum world?"))
        .await?;
    println!(
        "tampered message : valid = {} (expected false)",
        bad["valid"]
    );

    client
        .tool("wallet_delete", json!({ "wallet": address }))
        .await?;
    println!("\ndemo wallet deleted");
    if good["valid"] != true || bad["valid"] != false {
        bail!("verification gave an unexpected result");
    }
    let _ = cli;
    Ok(())
}

async fn crack_live(cli: &Cli, demo: &str) -> Result<bool> {
    let dir = data_dir(cli)?;
    let pin = pq_cli::resolve_pin(&dir, &cli.addr, cli.server_key.as_deref())
        .map_err(anyhow::Error::msg)?;
    let ServerPin::Fingerprint(fingerprint) = pin else {
        bail!(
            "no fingerprint known for {}: pass --server-key (see `pq-mcp identity`) or connect once with -t pq",
            cli.addr
        );
    };
    // A server with an --allow-client list drops anonymous sessions after
    // the handshake; with --auth the attacker signs as this client.
    let identity = if cli.auth {
        let store = Store::open(&dir).map_err(anyhow::Error::msg)?;
        Some(std::sync::Arc::new(
            store
                .load_or_create_identity("client")
                .map_err(anyhow::Error::msg)?,
        ))
    } else {
        None
    };
    let target = attacks::Target::Tcp {
        addr: cli.addr.clone(),
        fingerprint,
        identity,
    };
    let reports = if demo == "all" {
        attacks::run_all(&target).await
    } else {
        vec![attacks::run(demo, &target)
            .await
            .map_err(anyhow::Error::msg)?]
    };
    let value = serde_json::to_value(&reports)?;
    if cli.json {
        println!("{value}");
        Ok(reports.iter().all(|r| !r.executed || r.defended))
    } else {
        Ok(print_reports(&value))
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(&cli).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: &Cli) -> Result<()> {
    // Commands that do not need an MCP session.
    match &cli.command {
        Command::Identity => {
            let store = Store::open(data_dir(cli)?).map_err(anyhow::Error::msg)?;
            let id = store
                .load_or_create_identity("client")
                .map_err(anyhow::Error::msg)?;
            println!("{}", id.public().fingerprint_hex());
            return Ok(());
        }
        Command::Crack { demo, live: true } => {
            if !crack_live(cli, demo).await? {
                bail!("at least one attack was NOT refused");
            }
            return Ok(());
        }
        _ => {}
    }

    let mut client = connect(cli).await?;
    let outcome = dispatch(cli, &mut client).await;
    client.close().await;
    outcome
}

async fn dispatch(cli: &Cli, client: &mut McpClient) -> Result<()> {
    match &cli.command {
        Command::Info => {
            show(cli, &client.server.clone());
            call(cli, client, "pq_info", json!({})).await?;
        }
        Command::Tools => {
            let (tools, pages) = client.list_all("tools/list", "tools").await?;
            if cli.json {
                println!("{}", Value::Array(tools));
            } else {
                for t in &tools {
                    println!(
                        "{:24} {}",
                        t["name"].as_str().unwrap_or_default(),
                        t["description"].as_str().unwrap_or_default()
                    );
                }
                eprintln!("{} tools, {pages} page(s)", tools.len());
            }
        }
        Command::Call { name, pairs, args } => {
            call(cli, client, name, pairs_to_object(pairs, args.as_deref())?).await?;
        }
        Command::Resources => {
            let (resources, _) = client.list_all("resources/list", "resources").await?;
            let templates = client
                .request("resources/templates/list", json!({}))
                .await?;
            if cli.json {
                println!(
                    "{}",
                    json!({ "resources": resources, "resourceTemplates": templates["resourceTemplates"] })
                );
            } else {
                for r in &resources {
                    println!(
                        "{:60} {}",
                        r["uri"].as_str().unwrap_or_default(),
                        r["title"].as_str().unwrap_or_default()
                    );
                }
                for t in templates["resourceTemplates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    println!(
                        "{:60} {} (template)",
                        t["uriTemplate"].as_str().unwrap_or_default(),
                        t["title"].as_str().unwrap_or_default()
                    );
                }
            }
        }
        Command::Read { uri } => println!("{}", client.read_resource(uri).await?),
        Command::Prompts => {
            let (prompts, _) = client.list_all("prompts/list", "prompts").await?;
            show(cli, &Value::Array(prompts));
        }
        Command::Prompt { name, pairs } => {
            let result = client
                .request(
                    "prompts/get",
                    json!({ "name": name, "arguments": pairs_to_object(pairs, None)? }),
                )
                .await?;
            show(cli, &result);
        }
        Command::Raw { method, params } => {
            let params = match params {
                Some(text) => serde_json::from_str(text).context("params are not JSON")?,
                None => Value::Null,
            };
            let result = client.request(method, params).await?;
            print_notifications(client);
            show(cli, &result);
        }
        Command::Create { label } => {
            let args = match label {
                Some(l) => json!({ "label": l }),
                None => json!({}),
            };
            call(cli, client, "wallet_create", args).await?;
        }
        Command::Wallets => {
            call(cli, client, "wallet_list", json!({})).await?;
        }
        Command::Sign { wallet, message } => {
            // Full hex is needed to verify later, so do not abbreviate.
            let v = client
                .tool(
                    "sign_message",
                    json!({ "wallet": wallet, "message": message }),
                )
                .await?;
            println!("{}", pretty(&v));
        }
        Command::Verify {
            public_key,
            message,
            signature,
            address,
        } => {
            let mut args =
                json!({ "public_key": public_key, "message": message, "signature": signature });
            if let Some(a) = address {
                args["address"] = json!(a);
            }
            let v = call(cli, client, "verify_message", args).await?;
            if v["valid"] != true {
                bail!("signature is NOT valid");
            }
        }
        Command::Demo => demo(cli, client).await?,
        Command::Crack { demo, .. } => {
            let outcome = client
                .call_tool("crack_run", json!({ "demo": demo }))
                .await?;
            print_notifications(client);
            if outcome.is_error {
                bail!("{}", outcome.text);
            }
            if cli.json {
                println!("{}", outcome.structured);
            } else {
                print_reports(&outcome.structured);
                println!(
                    "\n{}",
                    outcome.structured["summary"].as_str().unwrap_or_default()
                );
            }
            if outcome.structured["all_defended"] != true {
                bail!("at least one attack was NOT refused");
            }
        }
        Command::Selftest => {
            let checks = selftest::run(client).await;
            let failed = checks.iter().filter(|c| !c.pass).count();
            if cli.json {
                println!("{}", serde_json::to_string(&checks)?);
            } else {
                for c in &checks {
                    println!(
                        "{} {}\n       {}",
                        if c.pass { "PASS" } else { "FAIL" },
                        c.name,
                        c.detail
                    );
                }
                println!(
                    "\n{} checks over {}: {} passed, {failed} failed",
                    checks.len(),
                    client.transport_name,
                    checks.len() - failed
                );
            }
            if failed > 0 {
                bail!("{failed} check(s) failed");
            }
        }
        Command::Chat {
            provider,
            model,
            yes,
            message,
        } => chat(client, provider.as_deref(), model.clone(), *yes, message).await?,
        Command::Identity => {}
    }
    Ok(())
}

fn pick_provider(name: Option<&str>) -> Result<Provider> {
    if let Some(name) = name {
        return Provider::parse(name).ok_or_else(|| {
            anyhow!("unknown provider {name:?}; use xai, anthropic, openai or muse")
        });
    }
    Provider::available().first().copied().ok_or_else(|| {
        anyhow!(
            "no API key found: set XAI_API_KEY, ANTHROPIC_API_KEY, OPENAI_API_KEY or MUSE_API_KEY"
        )
    })
}

fn one_line(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

fn read_line(prompt: &str) -> Option<String> {
    use std::io::Write;
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(n) if n > 0 => Some(line.trim().to_string()),
        _ => None,
    }
}

async fn chat(
    client: &mut McpClient,
    provider: Option<&str>,
    model: Option<String>,
    yes: bool,
    message: &[String],
) -> Result<()> {
    use std::io::IsTerminal;
    let (tools, _) = client.list_all("tools/list", "tools").await?;
    let mut chat = Chat::new(pick_provider(provider)?, model, &tools).map_err(|e| anyhow!(e))?;
    let one_shot = !message.is_empty();
    // Asking needs a terminal, not the interactive loop: a one-shot message
    // typed at a shell can be asked about too. A pipe or no stdin means no.
    let interactive = std::io::stdin().is_terminal();

    let mut approve = |name: &str, arguments: &Value| -> bool {
        if yes {
            return true;
        }
        if !interactive {
            eprintln!(
                "  (declined {name}: it changes wallets or uses a private key, and there is no terminal to ask on; pass --yes to allow it)"
            );
            return false;
        }
        let answer = read_line(&format!("  allow {name} {arguments}? [y/N] "));
        matches!(answer.as_deref(), Some("y" | "Y" | "yes"))
    };
    let mut on_event = |event: Event<'_>| match event {
        Event::ToolCall { name, arguments } => {
            eprintln!(
                "  -> {name} {}",
                one_line(&abbreviate(arguments).to_string(), 420)
            );
        }
        Event::ToolResult {
            name,
            is_error,
            text,
        } => eprintln!(
            "  <- {name}{} {}",
            if is_error { " ERROR" } else { "" },
            // Long keys and signatures are shortened first, so the fields
            // that say what happened (valid, plaintext, defended) stay in view.
            one_line(
                &serde_json::from_str::<Value>(text)
                    .map(|v| abbreviate(&v).to_string())
                    .unwrap_or_else(|_| text.to_string()),
                420
            )
        ),
    };

    if one_shot {
        // Say which model answers, on stderr so stdout stays the reply alone.
        eprintln!("chat: {} ({})", chat.provider.name(), chat.model);
        let reply = chat
            .send(client, &message.join(" "), &mut approve, &mut on_event)
            .await
            .map_err(|e| anyhow!(e))?;
        println!("{reply}");
        return Ok(());
    }

    eprintln!(
        "chat: {} ({}), {} pq-mcp tools over {}",
        chat.provider.name(),
        chat.model,
        chat.tool_names().len(),
        client.transport_name
    );
    eprintln!(
        "Your messages and tool results go to the provider's API. Tools that handle a mnemonic ({}) are not given to the model.",
        WITHHELD_TOOLS.join(", ")
    );
    eprintln!(
        "{}",
        if yes {
            "--yes: every tool the model asks for runs without asking you.".to_string()
        } else {
            format!(
                "You are asked before a tool runs, unless it only reads public data or runs a demo ({}). Signing and opening envelopes use your private keys, so they are asked about too.",
                SAFE_TOOLS.join(", ")
            )
        }
    );
    eprintln!("Commands: /tools  /provider NAME  /model ID  /clear  /quit\n");
    while let Some(line) = read_line("you> ") {
        let mut words = line.split_whitespace();
        match (words.next(), words.next()) {
            (None, _) => continue,
            (Some("/quit" | "/exit" | "/q"), _) => break,
            (Some("/help"), _) => {
                eprintln!("/tools  /provider xai|anthropic|openai|muse  /model ID  /clear  /quit")
            }
            (Some("/tools"), _) => eprintln!("{}", chat.tool_names().join("  ")),
            (Some("/clear"), _) => {
                chat.clear();
                eprintln!("history cleared");
            }
            (Some("/provider"), None) => {
                let names: Vec<&str> = Provider::available().iter().map(|p| p.name()).collect();
                eprintln!(
                    "current: {}; keys set for: {}",
                    chat.provider.name(),
                    names.join(", ")
                );
            }
            (Some("/provider"), Some(name)) => {
                // A new provider starts a new conversation: histories are
                // kept in each provider's own format.
                match pick_provider(Some(name))
                    .and_then(|p| Chat::new(p, None, &tools).map_err(|e| anyhow!(e)))
                {
                    Ok(new) => {
                        chat = new;
                        eprintln!(
                            "now {} ({}), new conversation",
                            chat.provider.name(),
                            chat.model
                        );
                    }
                    Err(e) => eprintln!("error: {e}"),
                }
            }
            (Some("/model"), Some(id)) => {
                chat.model = id.to_string();
                eprintln!("model set to {id}");
            }
            (Some("/model"), None) => eprintln!("current: {}", chat.model),
            (Some(command), _) if command.starts_with('/') => {
                eprintln!("unknown command {command}; try /help")
            }
            _ => match chat.send(client, &line, &mut approve, &mut on_event).await {
                Ok(reply) => println!("\n{}> {reply}\n", chat.provider.name()),
                Err(e) => eprintln!("error: {e}\n"),
            },
        }
    }
    Ok(())
}
