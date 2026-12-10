//! Persistence in `~/.postquantumstudy` (override: `--data-dir` / `PQSTUDY_HOME`).
//!
//! ```text
//! <dir>/                      0700
//!   wallets/<address>.json    0600   one wallet per file (holds the mnemonic)
//!   server_identity.json      0600   hybrid channel identity of the server
//!   client_identity.json      0600   hybrid channel identity of the client
//!   wallets.lock              0600   held while a wallet is added (labels stay unique)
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
        Self::default_dir().ok_or_else(|| "HOME is not set; pass --data-dir".to_string())
    }

    /// `~/.postquantumstudy`: where the data lives when nothing says otherwise.
    pub fn default_dir() -> Option<PathBuf> {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join(DEFAULT_DIR))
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

    /// Hold the wallet lock until the returned file is dropped. Checking
    /// that an address or label is free and then writing the file must be
    /// one step: the stdio and HTTP servers, and several processes, may add
    /// wallets to the same folder at the same moment.
    fn lock_wallets(&self) -> Result<Option<fs::File>, String> {
        let path = self.dir.join("wallets.lock");
        let mut options = fs::OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        match file.lock() {
            Ok(()) => Ok(Some(file)),
            // A file system without locks (some network mounts): adding a
            // wallet still works, as it did before the lock existed, only
            // without protection against a concurrent add.
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                tracing::warn!("{}: file locks are not supported here: {e}", path.display());
                Ok(None)
            }
            Err(e) => Err(format!("lock {}: {e}", path.display())),
        }
    }

    /// Persist a wallet under `label`. Labels are unique.
    pub fn add_wallet(&self, wallet: &Wallet, label: Option<&str>) -> Result<WalletRecord, String> {
        let address = wallet.address();
        let _lock = self.lock_wallets()?;
        let existing = self.list_wallets()?;
        if existing.iter().any(|w| w.address == address) {
            return Err(format!("wallet {address} already exists"));
        }
        let label = match label.map(str::trim).filter(|l| !l.is_empty()) {
            Some(l) => {
                // "0x" in any case: lookups try addresses first and ignore
                // case, so a label "0X<address>" would never be found.
                if l.chars().count() > 64
                    || l.to_ascii_lowercase().starts_with("0x")
                    || l.chars().any(char::is_control)
                {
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
    ///
    /// A new identity is made only when the file does not exist. Any other
    /// failure to read it (no permission, I/O error) or to parse it is
    /// returned: replacing the identity would silently change the fingerprint
    /// that clients have pinned, and destroy the old key.
    pub fn load_or_create_identity(&self, name: &str) -> Result<Identity, String> {
        let path = self.dir.join(format!("{name}_identity.json"));
        match fs::read(&path).map(Zeroizing::new) {
            Ok(bytes) => return parse_identity(&path, &bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        }
        let identity = Identity::generate().map_err(|e| e.to_string())?;
        let file = IdentityFile {
            algorithm: "Ed25519+ML-DSA-65".into(),
            fingerprint: identity.public().fingerprint_hex(),
            seed: Zeroizing::new(hex::encode(identity.seed())),
        };
        let json = Zeroizing::new(serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?);
        if create_private(&path, &json)? {
            return Ok(identity);
        }
        // Another process created the file between the read and the write.
        // Its identity is the one on disk, so that is the one to use.
        let bytes = fs::read(&path)
            .map(Zeroizing::new)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        parse_identity(&path, &bytes)
    }
}

fn parse_identity(path: &Path, bytes: &[u8]) -> Result<Identity, String> {
    let file: IdentityFile =
        serde_json::from_slice(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let decoded = Zeroizing::new(
        hex::decode(file.seed.as_str()).map_err(|_| format!("{}: bad seed", path.display()))?,
    );
    let mut seed = Zeroizing::new([0u8; SEED_LEN]);
    if decoded.len() != SEED_LEN {
        return Err(format!("{}: bad seed", path.display()));
    }
    seed.copy_from_slice(&decoded);
    Ok(Identity::from_seed(&seed))
}

fn restrict(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Tighten only: take bits away, never add any. A directory its owner
        // made read-only stays read-only.
        if let Ok(meta) = fs::metadata(path) {
            let current = meta.permissions().mode() & 0o777;
            let wanted = current & mode;
            if wanted != current {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(wanted));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// A temp name next to `path` that no other writer uses: two processes, or
/// two threads of one process, may write the same file at the same time.
fn temp_path(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Write `bytes` to a new owner-only file. `create_new`: an existing file is
/// an error, never truncated. If the write fails after the file was created
/// here, the partial file is removed; a file that could not be created is
/// somebody else's (or nobody's) and is not touched.
fn write_new_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .inspect_err(|_| {
            let _ = fs::remove_file(path);
        })
}

/// Write `bytes` to `path` atomically with owner-only permissions, replacing
/// what was there.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = temp_path(path);
    let err = |e: std::io::Error| format!("write {}: {e}", path.display());
    write_new_private(&tmp, bytes).map_err(err)?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        err(e)
    })
}

/// Create `path` with `bytes` and owner-only permissions, unless it exists.
/// Returns `false`, and changes nothing, when it already exists.
///
/// The content goes to a temp file that is then hard-linked to `path`. A
/// link fails if the name is taken, so of several writers exactly one wins,
/// and no reader ever sees half a file.
fn create_private(path: &Path, bytes: &[u8]) -> Result<bool, String> {
    let tmp = temp_path(path);
    let err = |e: std::io::Error| format!("write {}: {e}", path.display());
    write_new_private(&tmp, bytes).map_err(err)?;
    let linked = fs::hard_link(&tmp, path);
    let _ = fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        // A file system without hard links: create the file in place. Still
        // never overwrites; a reader racing this write may see a partial
        // file and report it as corrupt, which is an error, not a new key.
        Err(_) => match write_new_private(path, bytes) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(err(e)),
        },
    }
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
        assert!(store.add_wallet(&other, Some("0Xabc")).is_err());
        assert!(store.add_wallet(&other, Some(&"l".repeat(65))).is_err());
        assert!(store.add_wallet(&other, Some("  ")).is_ok());
    }

    #[test]
    #[cfg(unix)]
    fn opening_only_tightens_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        // Too open: tightened.
        let open = dir.path().join("open");
        fs::create_dir_all(open.join("wallets")).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
        Store::open(&open).unwrap();
        assert_eq!(mode(&open), 0o700);
        // Read-only by its owner's choice: left read-only.
        let locked = dir.path().join("locked");
        fs::create_dir_all(locked.join("wallets")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        Store::open(&locked).unwrap();
        assert_eq!(mode(&locked), 0o500);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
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

    #[test]
    fn missing_identity_is_created_and_corrupt_one_is_an_error() {
        let (_dir, store) = store();
        let path = store.dir().join("server_identity.json");
        assert!(!path.exists());
        let made = store.load_or_create_identity("server").unwrap();
        let on_disk: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(on_disk["fingerprint"], made.public().fingerprint_hex());
        // No temp file is left next to it.
        let names: Vec<String> = fs::read_dir(store.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.contains("tmp")), "{names:?}");

        // Corrupt in every way: each is an error and the file stays as it is.
        for bad in [
            &b"not json"[..],
            b"",
            br#"{"algorithm":"x","fingerprint":"y","seed":"zz"}"#,
            br#"{"algorithm":"x","fingerprint":"y","seed":"abcd"}"#,
        ] {
            fs::write(&path, bad).unwrap();
            assert!(store.load_or_create_identity("server").is_err());
            assert_eq!(fs::read(&path).unwrap(), bad, "the file was replaced");
        }
    }

    /// EACCES is not "no identity yet": the old key must survive.
    #[cfg(unix)]
    #[test]
    fn unreadable_identity_is_an_error_and_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        let path = store.dir().join("server_identity.json");
        let before = store.load_or_create_identity("server").unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&path).is_ok() {
            // Running as root: permissions do not stop the read, so there is
            // nothing to test.
            return;
        }
        let refused = store.load_or_create_identity("server").err().unwrap();
        assert!(refused.contains("server_identity.json"), "{refused}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes, "the file was replaced");
        let after = store.load_or_create_identity("server").unwrap();
        assert_eq!(before.public().fingerprint(), after.public().fingerprint());
    }

    /// Several servers starting at once on an empty folder end up with one
    /// identity, not one each with the last writer winning.
    #[test]
    fn concurrent_first_use_gives_one_identity() {
        let (_dir, store) = store();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let store = store.clone();
                std::thread::spawn(move || {
                    store
                        .load_or_create_identity("server")
                        .map(|id| id.public().fingerprint_hex())
                })
            })
            .collect();
        let prints: Vec<String> = threads
            .into_iter()
            .map(|t| t.join().unwrap().unwrap())
            .collect();
        let on_disk = store.load_or_create_identity("server").unwrap();
        for p in &prints {
            assert_eq!(*p, on_disk.public().fingerprint_hex());
        }
    }

    #[test]
    fn create_private_never_overwrites() {
        let (_dir, store) = store();
        let path = store.dir().join("x.json");
        assert_eq!(create_private(&path, b"first"), Ok(true));
        assert_eq!(create_private(&path, b"second"), Ok(false));
        assert_eq!(fs::read(&path).unwrap(), b"first");
        write_private(&path, b"third").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"third");
    }

    #[test]
    fn wallet_file_without_index_is_index_zero() {
        let (_dir, store) = store();
        let r = store
            .add_wallet(&Wallet::from_entropy(&[8; 32]), Some("old"))
            .unwrap();
        // Rewrite the file the way it looked before indexes existed.
        let path = store.wallet_path(&r.address);
        let mut json: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["index"], 0);
        json.as_object_mut().unwrap().remove("index");
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let loaded = store.find_wallet("old").unwrap();
        assert_eq!(loaded.index, 0);
        assert_eq!(loaded.wallet().unwrap().address(), r.address);
    }

    #[test]
    fn unreadable_wallet_files_do_not_hide_the_others() {
        let (_dir, store) = store();
        let good = store
            .add_wallet(&Wallet::from_entropy(&[9; 32]), Some("good"))
            .unwrap();
        let wallets = store.dir().join("wallets");
        fs::write(wallets.join("0xdead.json"), b"{ not json").unwrap();
        fs::write(wallets.join("0xbeef.json"), br#"{"address":"0xbeef"}"#).unwrap();
        fs::write(wallets.join("notes.txt"), b"hello").unwrap();
        fs::write(wallets.join("README"), b"hello").unwrap();
        let list = store.list_wallets().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].address, good.address);
        assert_eq!(store.find_wallet("good").unwrap().address, good.address);
        // Adding still works next to the junk.
        store
            .add_wallet(&Wallet::from_entropy(&[10; 32]), None)
            .unwrap();
        assert_eq!(store.list_wallets().unwrap().len(), 2);
    }

    #[test]
    fn label_rules() {
        let (_dir, store) = store();
        let w = |b: u8| Wallet::from_entropy(&[b; 32]);
        // Control characters are refused, wherever they are.
        for bad in ["a\nb", "tab\there", "bell\u{7}", "esc\u{1b}[31m", "nul\0"] {
            assert!(store.add_wallet(&w(20), Some(bad)).is_err(), "{bad:?}");
        }
        assert!(store.list_wallets().unwrap().is_empty());
        // 64 characters is the limit, inclusive.
        let r = store.add_wallet(&w(21), Some(&"l".repeat(64))).unwrap();
        assert_eq!(r.label.len(), 64);
        assert!(store.add_wallet(&w(22), Some(&"l".repeat(65))).is_err());
        // Only whitespace means no label: the default name is used.
        assert_eq!(
            store.add_wallet(&w(23), Some(" \t ")).unwrap().label,
            "wallet-1"
        );
        assert_eq!(
            store.add_wallet(&w(24), Some("")).unwrap().label,
            "wallet-2"
        );
        assert_eq!(store.add_wallet(&w(25), None).unwrap().label, "wallet-3");
        // Surrounding whitespace is not part of a label.
        assert_eq!(
            store.add_wallet(&w(26), Some("  bob ")).unwrap().label,
            "bob"
        );
    }

    #[test]
    fn next_free_index_fills_gaps_and_family_groups_by_mnemonic() {
        let (_dir, store) = store();
        let first = Wallet::from_entropy(&[30; 32]);
        let phrase = first.mnemonic();
        let at = |i: u32| Wallet::from_mnemonic_index(&phrase, i).unwrap();
        let zero = store.add_wallet(&first, None).unwrap();
        let two = store.add_wallet(&at(2), None).unwrap();
        // Another mnemonic at index 1 does not count.
        let other_phrase = Wallet::from_entropy(&[31; 32]).mnemonic();
        let other = store
            .add_wallet(
                &Wallet::from_mnemonic_index(&other_phrase, 1).unwrap(),
                None,
            )
            .unwrap();

        // 0 and 2 are taken: the gap comes first.
        assert_eq!(zero.next_free_index(&store.list_wallets().unwrap()), 1);
        assert_eq!(two.next_free_index(&store.list_wallets().unwrap()), 1);
        let one = store.add_wallet(&at(1), None).unwrap();
        // 0, 1 and 2 are taken.
        assert_eq!(zero.next_free_index(&store.list_wallets().unwrap()), 3);
        // The other mnemonic only has index 1.
        assert_eq!(other.next_free_index(&store.list_wallets().unwrap()), 0);
        assert_eq!(zero.next_free_index(&[]), 0);

        assert_eq!(zero.family(), one.family());
        assert_eq!(zero.family(), two.family());
        assert_ne!(zero.family(), other.family());
        assert_eq!(zero.family().len(), 16);
        // Known answer: the family id is shown to users and stored by
        // clients, so its derivation must not drift.
        assert_eq!(
            store
                .add_wallet(&Wallet::from_entropy(&[1; 32]), None)
                .unwrap()
                .family(),
            "c6024ff98945543d"
        );
        assert_eq!(zero.public_json()["family"], zero.family());
        assert_eq!(two.summary_json()["family"], zero.family());
    }

    /// Several writers at once (threads here; processes behave the same,
    /// the lock is on the file): exactly one gets a given label.
    #[test]
    fn concurrent_adds_keep_labels_unique() {
        let (dir, _store) = store();
        let path = dir.path().join("data");
        let handles: Vec<_> = (0..8u8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let store = Store::open(path).unwrap();
                    store
                        .add_wallet(&Wallet::from_entropy(&[100 + i; 32]), Some("dup"))
                        .is_ok()
                })
            })
            .collect();
        let won = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|ok| *ok)
            .count();
        assert_eq!(won, 1);
        let store = Store::open(&path).unwrap();
        let labels: Vec<String> = store
            .list_wallets()
            .unwrap()
            .into_iter()
            .map(|w| w.label)
            .collect();
        assert_eq!(labels, ["dup"]);
    }
}
