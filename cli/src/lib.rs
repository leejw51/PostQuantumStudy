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
    match known_servers(dir)?.get(addr).and_then(|v| v.as_str()) {
        Some(fp) => parse(fp),
        None => Ok(ServerPin::TrustOnFirstUse),
    }
}

fn known_servers_path(dir: &Path) -> PathBuf {
    dir.join("known_servers.json")
}

/// The remembered fingerprints. A missing file is an empty list. A file
/// that cannot be read or parsed is an error: treating it as empty would
/// quietly turn every pinned server back into trust on first use, and the
/// next [`remember_server`] would overwrite the other pins.
fn known_servers(dir: &Path) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let path = known_servers_path(dir);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "{} is damaged ({e}). It holds the pinned server keys, so it was not replaced: \
             repair or delete it, or pass --server-key",
            path.display()
        )
    })
}

/// Record the fingerprint seen for `addr` (trust on first use). The file is
/// written to a temporary name and renamed, so it is never left half written.
pub fn remember_server(dir: &Path, addr: &str, fingerprint_hex: &str) -> Result<(), String> {
    Store::open(dir)?;
    let mut known = known_servers(dir)?;
    known.insert(addr.to_string(), fingerprint_hex.into());
    let json = serde_json::to_vec_pretty(&known).map_err(|e| e.to_string())?;
    let path = known_servers_path(dir);
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("write {}: {e}", path.display())
        })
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

    /// A damaged file is reported, not read as "no pins": that would fall
    /// back to trust on first use and then overwrite the other pins.
    #[test]
    fn damaged_known_servers_is_an_error_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        remember_server(dir.path(), "h:1", &"ab".repeat(32)).unwrap();
        let path = dir.path().join("known_servers.json");
        let damaged = b"{\"h:1\": \"abab";
        std::fs::write(&path, damaged).unwrap();
        let e = resolve_pin(dir.path(), "h:1", None).unwrap_err();
        assert!(e.contains("damaged"), "{e}");
        assert!(remember_server(dir.path(), "h:2", &"cd".repeat(32)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), damaged);
        // An explicit key still works: it does not need the file.
        assert_eq!(
            resolve_pin(dir.path(), "h:1", Some(&"cd".repeat(32))).unwrap(),
            ServerPin::Fingerprint([0xcd; 32])
        );
        // No temporary file is left behind by the refused write.
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            names.iter().all(|n| !n.to_string_lossy().contains("tmp")),
            "{names:?}"
        );
    }
}
