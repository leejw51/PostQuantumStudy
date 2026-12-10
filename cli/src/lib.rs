//! MCP client library for pq-mcp. See `docs/SPEC.md`.
#![forbid(unsafe_code)]

pub mod chat;
pub mod client;
pub mod selftest;

use std::path::{Path, PathBuf};

use pq_mcp::{channel::ServerPin, store::Store};

pub use client::{ClientError, Endpoint, McpClient, ToolOutcome};

/// The `pq-mcp` binary next to the running executable (same target dir).
pub fn sibling_server_binary() -> PathBuf {
    let name = format!("pq-mcp{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.ancestors()
                .skip(1)
                .map(|dir| dir.join(&name))
                .find(|candidate| candidate.is_file())
        })
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Decide how to pin a PQ server.
///
/// 1. An explicit fingerprint always wins.
/// 2. Otherwise the fingerprint remembered for `addr` in `known_servers.json`.
/// 3. Otherwise trust on first use: the caller must record the key it saw
///    with [`remember_server`]. The first connection is not protected against
///    a man in the middle.
pub fn resolve_pin(dir: &Path, addr: &str, explicit: Option<&str>) -> Result<ServerPin, String> {
    let parse = |hex_fp: &str| -> Result<ServerPin, String> {
        let bytes: [u8; 32] = hex::decode(hex_fp.trim())
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| format!("server key {hex_fp:?} is not a 32-byte hex fingerprint"))?;
        Ok(ServerPin::Fingerprint(bytes))
    };
    if let Some(fp) = explicit {
        return parse(fp);
    }
    match known_servers(dir).get(addr).and_then(|v| v.as_str()) {
        Some(fp) => parse(fp),
        None => Ok(ServerPin::TrustOnFirstUse),
    }
}

fn known_servers_path(dir: &Path) -> PathBuf {
    dir.join("known_servers.json")
}

fn known_servers(dir: &Path) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read(known_servers_path(dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Record the fingerprint seen for `addr` (trust on first use).
pub fn remember_server(dir: &Path, addr: &str, fingerprint_hex: &str) -> Result<(), String> {
    Store::open(dir)?;
    let mut known = known_servers(dir);
    known.insert(addr.to_string(), fingerprint_hex.into());
    let json = serde_json::to_vec_pretty(&known).map_err(|e| e.to_string())?;
    std::fs::write(known_servers_path(dir), json).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_resolution_order() {
        let dir = tempfile::tempdir().unwrap();
        let fp = "ab".repeat(32);
        assert_eq!(
            resolve_pin(dir.path(), "h:1", None).unwrap(),
            ServerPin::TrustOnFirstUse
        );
        remember_server(dir.path(), "h:1", &fp).unwrap();
        assert_eq!(
            resolve_pin(dir.path(), "h:1", None).unwrap(),
            ServerPin::Fingerprint([0xab; 32])
        );
        assert_eq!(
            resolve_pin(dir.path(), "other:1", None).unwrap(),
            ServerPin::TrustOnFirstUse
        );
        assert_eq!(
            resolve_pin(dir.path(), "h:1", Some(&"cd".repeat(32))).unwrap(),
            ServerPin::Fingerprint([0xcd; 32])
        );
        assert!(resolve_pin(dir.path(), "h:1", Some("xyz")).is_err());
        assert!(resolve_pin(dir.path(), "h:1", Some("abcd")).is_err());
    }
}
