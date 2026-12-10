//! pq-mcp: post-quantum wallet MCP server.
#![forbid(unsafe_code)]

use std::{path::PathBuf, sync::Arc};

use clap::{Args, Parser, Subcommand};
use pq_mcp::{
    channel::{ChannelConfig, ClientPolicy},
    server::App,
    store::Store,
    transports::{self, PqOptions},
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(
    name = "pq-mcp",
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
}

#[derive(Args)]
struct HttpArgs {
    /// HTTP listen address. Keep it on loopback: HTTP is not encrypted
    #[arg(long = "http-addr", default_value = "127.0.0.1:8787")]
    http_addr: String,
    /// Require `Authorization: Bearer <token>` on /mcp
    #[arg(long, env = "PQ_MCP_TOKEN")]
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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Logs go to stderr: on stdio, stdout belongs to JSON-RPC.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("PQ_MCP_LOG")
                .unwrap_or_else(|_| "warn,pq_mcp=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let dir = Store::resolve_dir(cli.data_dir).map_err(anyhow::Error::msg)?;
    let store = Store::open(dir).map_err(anyhow::Error::msg)?;
    let mut app = App::new(store.clone());
    app.page_size = cli.page_size.max(1);
    app.allowed_tools = (!cli.allow_tools.is_empty()).then_some(cli.allow_tools);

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
        Command::Identity => {
            let identity = store
                .load_or_create_identity("server")
                .map_err(anyhow::Error::msg)?;
            println!("{}", identity.public().fingerprint_hex());
            Ok(())
        }
        Command::Http(http) => {
            let listener = TcpListener::bind(&http.http_addr).await?;
            eprintln!(
                "pq-mcp http listening on http://{}/mcp",
                listener.local_addr()?
            );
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
            let app = Arc::new(app);
            let http_listener = TcpListener::bind(&http.http_addr).await?;
            let pq_listener = TcpListener::bind(&pq.pq_addr).await?;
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
