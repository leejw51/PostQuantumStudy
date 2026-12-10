//! Persistence in `~/.postquantumstudy` (override: `--data-dir` / `PQSTUDY_HOME`).
//!
//! ```text
//! <dir>/                      0700
//!   wallets/<address>.json    0600   one wallet per file (holds the mnemonic)
//!   server_identity.json      0600   hybrid channel identity of the server
//!   client_identity.json      0600   hybrid channel identity of the client
//! ```
//!
//! Files are written to a temp name and renamed, so a concurrent reader (the
//! stdio and HTTP servers can share the folder) never sees half a file.
//! Secrets are stored unencrypted: this is a study project, see SECURITY.md.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

use serde::{Deserialize, Serialize};

use crate::{
    channel::{identity::SEED_LEN, Identity},
    wallet::Wallet,
};

pub const ENV_HOME: &str = "PQSTUDY_HOME";
pub const DEFAULT_DIR: &str = ".postquantumstudy";

/// One stored wallet. `Debug` leaves the mnemonic out, and the mnemonic is
/// wiped from memory when the record is dropped.
#[derive(Clone, Serialize, Deserialize)]
pub struct WalletRecord {
    /// EIP-55 address; also the file name and the wallet id.
    pub address: String,
    pub label: String,
    pub created_at: String,
    /// Hex ML-DSA-87 public key (2592 bytes).
    pub public_key: String,
    /// Hex public encryption bundle (secp256k1 || ML-KEM-1024, 1601 bytes).
    pub encryption_key: String,
    /// The secret. Never returned by any tool except `wallet_export_mnemonic`.
    pub mnemonic: Zeroizing<String>,
    /// Which wallet of the mnemonic this is (0 = first). Absent in files
    /// written before indexes existed, which were all index 0.
    #[serde(default)]
    pub index: u32,
}

impl std::fmt::Debug for WalletRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalletRecord")
            .field("address", &self.address)
            .field("label", &self.label)
            .field("mnemonic", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl WalletRecord {
    pub fn wallet(&self) -> Result<Wallet, String> {
        Wallet::from_mnemonic_index(&self.mnemonic, self.index)
    }

    /// Public id shared by every wallet of one mnemonic, so a client can tell
    /// which wallets belong together. A short one-way hash: it does not help
    /// anyone find the 256-bit mnemonic.
    pub fn family(&self) -> String {
        use sha3::{Digest, Sha3_256};
        let digest = Sha3_256::new()
            .chain_update(b"pq-mcp/wallet-family/v1")
            .chain_update(self.mnemonic.as_bytes())
            .finalize();
        hex::encode(&digest[..8])
    }

    /// The next unused index among `wallets` that share this mnemonic.
    pub fn next_free_index(&self, wallets: &[WalletRecord]) -> u32 {
        let used: Vec<u32> = wallets
            .iter()
            .filter(|w| *w.mnemonic == *self.mnemonic)
            .map(|w| w.index)
            .collect();
        (0..=u32::MAX).find(|i| !used.contains(i)).unwrap_or(0)
    }

    /// Everything except the mnemonic.
    pub fn public_json(&self) -> serde_json::Value {
        serde_json::json!({
            "address": self.address,
            "label": self.label,
            "index": self.index,
            "family": self.family(),
            "created_at": self.created_at,
            "algorithm": "ML-DSA-87",
            "public_key": self.public_key,
            "encryption_key": self.encryption_key,
        })
    }

    pub fn summary_json(&self) -> serde_json::Value {
        serde_json::json!({
            "address": self.address,
            "label": self.label,
            "index": self.index,
            "family": self.family(),
            "created_at": self.created_at,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct IdentityFile {
    algorithm: String,
    fingerprint: String,
    seed: Zeroizing<String>,
}

#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// Resolve the data directory: explicit path, else `$PQSTUDY_HOME`, else
    /// `~/.postquantumstudy`.
    pub fn resolve_dir(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
        if let Some(dir) = explicit {
            return Ok(dir);
        }
        if let Some(dir) = std::env::var_os(ENV_HOME).filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(DEFAULT_DIR))
            .ok_or_else(|| "HOME is not set; pass --data-dir".to_string())
    }

    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, String> {
        let dir = dir.into();
        let wallets = dir.join("wallets");
        fs::create_dir_all(&wallets).map_err(|e| format!("create {}: {e}", wallets.display()))?;
        restrict(&dir, 0o700);
        restrict(&wallets, 0o700);
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn wallet_path(&self, address: &str) -> PathBuf {
        self.dir.join("wallets").join(format!("{address}.json"))
    }

    /// Persist a wallet under `label`. Labels are unique.
    pub fn add_wallet(&self, wallet: &Wallet, label: Option<&str>) -> Result<WalletRecord, String> {
        let address = wallet.address();
        let existing = self.list_wallets()?;
        if existing.iter().any(|w| w.address == address) {
            return Err(format!("wallet {address} already exists"));
        }
        let label = match label.map(str::trim).filter(|l| !l.is_empty()) {
            Some(l) => {
                if l.len() > 64 || l.starts_with("0x") || l.chars().any(char::is_control) {
                    return Err(
                        "label must be 1-64 printable characters and not start with 0x".into(),
                    );
                }
                if existing.iter().any(|w| w.label == l) {
                    return Err(format!("label {l:?} is already used"));
                }
                l.to_string()
            }
            None => (1..)
                .map(|n| format!("wallet-{n}"))
                .find(|l| !existing.iter().any(|w| &w.label == l))
                .unwrap_or_default(),
        };
        let record = WalletRecord {
            address: address.clone(),
            label,
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            public_key: hex::encode(wallet.public_key()),
            encryption_key: hex::encode(wallet.encryption_public_key()),
            mnemonic: wallet.mnemonic(),
            index: wallet.index(),
        };
        let json = Zeroizing::new(serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?);
        write_private(&self.wallet_path(&address), &json)?;
        Ok(record)
    }

    /// All wallets, oldest first.
    pub fn list_wallets(&self) -> Result<Vec<WalletRecord>, String> {
        let dir = self.dir.join("wallets");
        let mut out = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| format!("read {}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(bytes) = fs::read(&path).map(Zeroizing::new) else {
                continue;
            };
            match serde_json::from_slice::<WalletRecord>(&bytes) {
                Ok(record) => out.push(record),
                Err(e) => tracing::warn!("skipping unreadable wallet file {}: {e}", path.display()),
            }
        }
        out.sort_by(|a, b| (&a.created_at, &a.address).cmp(&(&b.created_at, &b.address)));
        Ok(out)
    }

    /// Find a wallet by address (any case) or by label.
    pub fn find_wallet(&self, name: &str) -> Result<WalletRecord, String> {
        let name = name.trim();
        let wallets = self.list_wallets()?;
        wallets
            .iter()
            .find(|w| w.address.eq_ignore_ascii_case(name))
            .or_else(|| wallets.iter().find(|w| w.label == name))
            .cloned()
            .ok_or_else(|| format!("no wallet with address or label {name:?}"))
    }

    pub fn delete_wallet(&self, name: &str) -> Result<WalletRecord, String> {
        let record = self.find_wallet(name)?;
        fs::remove_file(self.wallet_path(&record.address)).map_err(|e| e.to_string())?;
        Ok(record)
    }

    /// Load the hybrid identity stored as `<name>_identity.json`, creating it
    /// on first use.
    pub fn load_or_create_identity(&self, name: &str) -> Result<Identity, String> {
        let path = self.dir.join(format!("{name}_identity.json"));
        if let Ok(bytes) = fs::read(&path).map(Zeroizing::new) {
            let file: IdentityFile =
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            let decoded = Zeroizing::new(
                hex::decode(file.seed.as_str())
                    .map_err(|_| format!("{}: bad seed", path.display()))?,
            );
            let mut seed = Zeroizing::new([0u8; SEED_LEN]);
            if decoded.len() != SEED_LEN {
                return Err(format!("{}: bad seed", path.display()));
            }
            seed.copy_from_slice(&decoded);
            return Ok(Identity::from_seed(&seed));
        }
        let identity = Identity::generate().map_err(|e| e.to_string())?;
        let file = IdentityFile {
            algorithm: "Ed25519+ML-DSA-65".into(),
            fingerprint: identity.public().fingerprint_hex(),
            seed: Zeroizing::new(hex::encode(identity.seed())),
        };
        let json = Zeroizing::new(serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?);
        write_private(&path, &json)?;
        Ok(identity)
    }
}

fn restrict(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// Write `bytes` to `path` atomically with owner-only permissions.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let err = |e: std::io::Error| format!("write {}: {e}", path.display());
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).map_err(err)?;
        file.write_all(bytes).map_err(err)?;
        file.sync_all().map_err(err)?;
    }
    fs::rename(&tmp, path).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("data")).unwrap();
        (dir, store)
    }

    #[test]
    fn wallets_persist_and_reload() {
        let (dir, store) = store();
        let a = store
            .add_wallet(&Wallet::from_entropy(&[1; 32]), Some("alice"))
            .unwrap();
        let b = store
            .add_wallet(&Wallet::from_entropy(&[2; 32]), None)
            .unwrap();
        assert_eq!(b.label, "wallet-1");

        // A second handle on the same folder (another process) sees them.
        let again = Store::open(dir.path().join("data")).unwrap();
        let list = again.list_wallets().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(again.find_wallet("alice").unwrap().address, a.address);
        assert_eq!(
            again.find_wallet(&a.address.to_lowercase()).unwrap().label,
            "alice"
        );
        // The stored mnemonic rebuilds the same key.
        let w = again.find_wallet("alice").unwrap().wallet().unwrap();
        assert_eq!(w.address(), a.address);
        assert_eq!(hex::encode(w.public_key()), a.public_key);

        assert!(again.find_wallet("nobody").is_err());
        assert_eq!(again.delete_wallet("alice").unwrap().address, a.address);
        assert_eq!(store.list_wallets().unwrap().len(), 1);
        assert!(store.delete_wallet("alice").is_err());
    }

    #[test]
    fn duplicates_and_bad_labels_refused() {
        let (_dir, store) = store();
        let w = Wallet::from_entropy(&[3; 32]);
        store.add_wallet(&w, Some("x")).unwrap();
        assert!(store.add_wallet(&w, Some("y")).is_err());
        let other = Wallet::from_entropy(&[4; 32]);
        assert!(store.add_wallet(&other, Some("x")).is_err());
        assert!(store.add_wallet(&other, Some("0xabc")).is_err());
        assert!(store.add_wallet(&other, Some(&"l".repeat(65))).is_err());
        assert!(store.add_wallet(&other, Some("  ")).is_ok());
    }

    #[test]
    fn debug_output_never_contains_the_mnemonic() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let r = store
            .add_wallet(&Wallet::from_entropy(&[7; 32]), None)
            .unwrap();
        let shown = format!("{r:?} {r:#?}");
        assert!(shown.contains("<redacted>"));
        for word in r.mnemonic.split(' ') {
            assert!(!shown.contains(&format!(" {word} ")), "{word} leaked");
        }
        assert!(!shown.contains(r.mnemonic.as_str()));
    }

    #[test]
    fn public_json_never_contains_the_mnemonic() {
        let (_dir, store) = store();
        let r = store
            .add_wallet(&Wallet::from_entropy(&[5; 32]), None)
            .unwrap();
        let first_word = r.mnemonic.split(' ').next().unwrap().to_string();
        for v in [r.public_json(), r.summary_json()] {
            let text = v.to_string();
            assert!(!text.contains("mnemonic"));
            assert!(!text.contains(r.mnemonic.as_str()));
            assert!(!text.contains(&format!("\"{first_word} ")));
        }
    }

    #[cfg(unix)]
    #[test]
    fn files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        let r = store
            .add_wallet(&Wallet::from_entropy(&[6; 32]), None)
            .unwrap();
        store.load_or_create_identity("server").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(store.dir()), 0o700);
        assert_eq!(mode(&store.dir().join("wallets")), 0o700);
        assert_eq!(mode(&store.wallet_path(&r.address)), 0o600);
        assert_eq!(mode(&store.dir().join("server_identity.json")), 0o600);
    }

    #[test]
    fn identity_is_stable_across_loads() {
        let (_dir, store) = store();
        let a = store.load_or_create_identity("server").unwrap();
        let b = store.load_or_create_identity("server").unwrap();
        let c = store.load_or_create_identity("client").unwrap();
        assert_eq!(a.public().fingerprint(), b.public().fingerprint());
        assert_ne!(a.public().fingerprint(), c.public().fingerprint());
    }
}
