//! Command line of the server program (`pqmcp`, also built as `pq-mcp`).

use std::{path::PathBuf, sync::Arc};

use crate::{
    channel::{ChannelConfig, ClientPolicy},
    install,
    server::App,
    store::Store,
    transports::{self, PqOptions},
};
use clap::{Args, Parser, Subcommand};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(
    name = "pqmcp",
    version,
    about = "Post-quantum wallet MCP server (stdio, HTTP, PQ channel)"
)]
struct Cli {
    /// Data directory [default: $PQSTUDY_HOME or ~/.postquantumstudy]
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// Items per page for tools/list, resources/list, prompts/list
    #[arg(long, global = true, default_value_t = 50)]
    page_size: usize,
    /// Restrict the server to these tools (repeatable). Default: all tools
    #[arg(long = "allow-tool", global = true)]
    allow_tools: Vec<String>,
    /// Also answer HTTP requests whose Host header is this name or IP
    /// (repeatable; loopback names are always accepted). This protects
    /// browsers against DNS rebinding. It is NOT access control: a client
    /// sends whatever Host header it likes. Use --token for that
    #[arg(long = "allow-host", global = true)]
    allow_hosts: Vec<String>,
    /// For a listener started by another program: stop when stdin closes,
    /// which happens when that program exits, however it exits
    #[arg(long, global = true)]
    exit_on_stdin_close: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Serve one session on stdin/stdout (default)
    Stdio,
    /// Serve Streamable HTTP at http://ADDR/mcp
    Http(HttpArgs),
    /// Serve MCP over the hybrid post-quantum channel on TCP
    Pq(PqArgs),
    /// Serve HTTP and the PQ channel from one process
    Serve {
        #[command(flatten)]
        http: HttpArgs,
        #[command(flatten)]
        pq: PqArgs,
    },
    /// Print the server's channel identity fingerprint (creates it if absent)
    Identity,
    /// Install this program and register it with Claude Code, then show how to use it
    Install(InstallArgs),
    /// Unregister from Claude Code and delete the installed copy (wallets are kept)
    Uninstall(InstallArgs),
    /// Show how to use the server from Claude Code, with sample prompts
    Guide,
}

#[derive(Args)]
struct InstallArgs {
    /// Name to register the server under
    #[arg(long, default_value = "pqmcp")]
    name: String,
    /// Claude Code scope: local (this project only), user (all your projects)
    /// or project (shared in .mcp.json)
    #[arg(long, default_value = "local")]
    scope: String,
    /// Show what would be done, and change nothing
    #[arg(long)]
    print: bool,
}

#[derive(Args)]
struct HttpArgs {
    /// HTTP listen address. Keep it on loopback: HTTP is not encrypted, and
    /// without --token anyone who can reach the address can use the wallets
    #[arg(long = "http-addr", default_value = "127.0.0.1:8787")]
    http_addr: String,
    /// Require `Authorization: Bearer <token>` on /mcp
    #[arg(long, env = "PQ_MCP_TOKEN", hide_env_values = true)]
    token: Option<String>,
}

#[derive(Args)]
struct PqArgs {
    /// PQ channel listen address
    #[arg(long = "pq-addr", default_value = "127.0.0.1:8788")]
    pq_addr: String,
    /// Only accept clients whose identity fingerprint is listed (repeatable)
    #[arg(long = "allow-client")]
    allow_clients: Vec<String>,
}

fn pq_options(store: &Store, args: &PqArgs) -> anyhow::Result<PqOptions> {
    let identity = store
        .load_or_create_identity("server")
        .map_err(anyhow::Error::msg)?;
    Ok(PqOptions {
        identity: Arc::new(identity),
        policy: if args.allow_clients.is_empty() {
            ClientPolicy::AllowAny
        } else {
            ClientPolicy::Allowlist(args.allow_clients.clone())
        },
        // The rekey interval is a protocol constant: both ends must agree
        // and it is not negotiated, so it is not a command-line option.
        config: ChannelConfig::default(),
    })
}

/// The log filter for `PQ_MCP_LOG` (default: warnings, plus this crate at
/// info).
///
/// The MCP library logs whole messages below info, and a message can carry a
/// mnemonic (export, import). So every directive aimed at that library or one
/// of its modules is dropped, and the library is pinned at info: a more
/// specific target such as `rmcp::service=trace` would otherwise win.
fn log_filter(requested: Option<&str>) -> tracing_subscriber::EnvFilter {
    let kept: Vec<&str> = requested
        .unwrap_or("warn,pq_mcp=info")
        .split(',')
        .map(str::trim)
        // `[span]=level` has no target: it switches a level on inside a span,
        // and the library's request handling runs inside one. Field and span
        // filters are dropped whole; plain `target=level` is all that is kept.
        .filter(|directive| {
            !directive.is_empty()
                && !directive.to_ascii_lowercase().starts_with("rmcp")
                && !directive.contains('[')
                && !directive.contains('{')
        })
        .collect();
    // Quiet by default: the library's info lines are session chatter. Asking
    // for more detail anywhere raises it to info, and never further.
    let wants_detail = requested.is_some_and(|r| {
        r.split(',')
            .map(str::trim)
            .any(|d| d.starts_with("rmcp") || matches!(d, "info" | "debug" | "trace"))
    });
    let library = if wants_detail {
        "rmcp=info"
    } else {
        "rmcp=warn"
    };
    tracing_subscriber::EnvFilter::try_new(kept.join(","))
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,pq_mcp=info"))
        .add_directive(library.parse().expect("a valid log directive"))
}

#[tokio::main]
pub async fn run() -> anyhow::Result<()> {
    // Logs go to stderr: on stdio, stdout belongs to JSON-RPC.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(log_filter(std::env::var("PQ_MCP_LOG").ok().as_deref()))
        .init();

    let cli = Cli::parse();
    let data_dir_given = cli.data_dir.is_some();
    let dir = Store::resolve_dir(cli.data_dir).map_err(anyhow::Error::msg)?;
    // Commands that set the program up instead of serving.
    let setup = |args: InstallArgs| {
        let absolute = |d: &PathBuf| std::path::absolute(d).unwrap_or_else(|_| d.clone());
        let data_dir = absolute(&dir);
        install::Options {
            name: args.name,
            scope: args.scope,
            print: args.print,
            registered_data_dir: install::registered_data_dir(
                data_dir_given,
                &data_dir,
                Store::default_dir().as_ref().map(absolute).as_deref(),
            ),
            data_dir,
        }
    };
    match cli.command {
        Some(Command::Install(args)) => return install::install(&setup(args)),
        Some(Command::Uninstall(args)) => return install::uninstall(&setup(args)),
        Some(Command::Guide) => {
            print!("{}", install::guide("pqmcp"));
            return Ok(());
        }
        _ => {}
    }
    let store = Store::open(dir).map_err(anyhow::Error::msg)?;
    let mut app = App::new(store.clone());
    app.page_size = cli.page_size.max(1);
    app.allowed_tools = (!cli.allow_tools.is_empty()).then_some(cli.allow_tools);
    app.allowed_hosts = cli.allow_hosts;

    let ct = CancellationToken::new();
    tokio::spawn({
        let ct = ct.clone();
        async move {
            let _ = tokio::signal::ctrl_c().await;
            ct.cancel();
        }
    });
    let listener = !matches!(cli.command, None | Some(Command::Stdio));
    if cli.exit_on_stdin_close && listener {
        std::thread::spawn(|| {
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            std::process::exit(0);
        });
    }

    match cli.command.unwrap_or(Command::Stdio) {
        Command::Stdio => transports::serve_stdio(Arc::new(app)).await,
        Command::Install(_) | Command::Uninstall(_) | Command::Guide => Ok(()),
        Command::Identity => {
            let identity = store
                .load_or_create_identity("server")
                .map_err(anyhow::Error::msg)?;
            println!("{}", identity.public().fingerprint_hex());
            Ok(())
        }
        Command::Http(http) => {
            let listener = TcpListener::bind(&http.http_addr).await?;
            let addr = listener.local_addr()?;
            app.http_exposed = !addr.ip().is_loopback();
            eprintln!("pq-mcp http listening on http://{addr}/mcp");
            transports::serve_http(listener, Arc::new(app), http.token, ct).await
        }
        Command::Pq(pq) => {
            let options = pq_options(&store, &pq)?;
            app.server_fingerprint = Some(options.identity.public().fingerprint_hex());
            let listener = TcpListener::bind(&pq.pq_addr).await?;
            eprintln!(
                "pq-mcp pq listening on {} fingerprint {}",
                listener.local_addr()?,
                options.identity.public().fingerprint_hex()
            );
            transports::serve_pq(listener, Arc::new(app), options, ct).await
        }
        Command::Serve { http, pq } => {
            let options = pq_options(&store, &pq)?;
            app.server_fingerprint = Some(options.identity.public().fingerprint_hex());
            let http_listener = TcpListener::bind(&http.http_addr).await?;
            let pq_listener = TcpListener::bind(&pq.pq_addr).await?;
            // Set before the state is shared: pq_info reports it.
            app.http_exposed = !http_listener.local_addr()?.ip().is_loopback();
            let app = Arc::new(app);
            eprintln!(
                "pq-mcp http listening on http://{}/mcp",
                http_listener.local_addr()?
            );
            eprintln!(
                "pq-mcp pq listening on {} fingerprint {}",
                pq_listener.local_addr()?,
                options.identity.public().fingerprint_hex()
            );
            tokio::try_join!(
                transports::serve_http(http_listener, app.clone(), http.token, ct.clone()),
                transports::serve_pq(pq_listener, app, options, ct),
            )?;
            Ok(())
        }
    }
}
