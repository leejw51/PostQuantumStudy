//! pq-mcp: post-quantum wallet MCP server. Run with no arguments to serve MCP on
//! stdin/stdout; `install` registers it with Claude Code; `help` lists the rest.
#![forbid(unsafe_code)]

fn main() -> anyhow::Result<()> {
    pq_mcp::cli::run()
}
