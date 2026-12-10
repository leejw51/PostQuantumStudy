//! pq-mcp: post-quantum wallet MCP server. See `docs/SPEC.md`.
#![forbid(unsafe_code)]

pub mod attacks;
pub mod channel;
pub mod docs;
pub mod envelope;
pub mod server;
pub mod store;
pub mod transports;
pub mod wallet;
