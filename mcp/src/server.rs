//! The MCP handler: tools, resources, prompts, completion, logging,
//! progress, pagination and subscriptions. Transport independent; see
//! `transports.rs` for stdio, HTTP and the PQ channel.

// Logging and resources/subscribe are deprecated in MCP 2026-07-28 but are
// part of 2025-11-25 and earlier, which most clients still speak.
#![allow(deprecated)]

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};

use rmcp::{
    model::*,
    service::{RequestContext, SubscriptionContext, SubscriptionSink},
    ErrorData as McpError, Peer, RoleServer, ServerHandler,
};
use serde_json::{json, Map, Value};

use crate::{attacks, channel, docs, envelope, store::Store, wallet};

/// How a session reaches the server; reported by `pq_info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    Stdio,
    Http,
    PqChannel,
}

impl TransportKind {
    /// Name and protection of the session. `http_exposed`: the HTTP listener
    /// is bound to an address other machines can reach.
    fn describe(self, http_exposed: bool) -> (&'static str, &'static str) {
        match self {
            TransportKind::Stdio => (
                "stdio",
                "none: plaintext over a local pipe (assumption A3)",
            ),
            TransportKind::Http if http_exposed => (
                "streamable-http",
                "none: plaintext HTTP, reachable from other machines, no authentication unless --token",
            ),
            TransportKind::Http => (
                "streamable-http",
                "none: plaintext HTTP, loopback only, Host/Origin checked",
            ),
            TransportKind::PqChannel => (
                "pq-channel",
                "X25519+ML-KEM-768 key agreement, Ed25519+ML-DSA-65 server signature, ChaCha20-Poly1305 records",
            ),
        }
    }
}

enum Subscriber {
    /// `resources/subscribe` (protocol 2025-11-25 and earlier).
    Legacy {
        session: u64,
        uri: String,
        peer: Peer<RoleServer>,
    },
    /// `subscriptions/listen` (protocol 2026-07-28).
    Sink { id: u64, sink: SubscriptionSink },
}

/// State shared by every session of one server process.
pub struct App {
    pub store: Store,
    pub page_size: usize,
    /// A9: when set, only these tools are listed and callable.
    pub allowed_tools: Option<Vec<String>>,
    /// Extra `Host` names or addresses the HTTP transport answers to, besides
    /// loopback. Needed when it listens on 0.0.0.0 for remote testing. A
    /// guard for browsers (DNS rebinding), not access control: a client
    /// chooses its own `Host` header.
    pub allowed_hosts: Vec<String>,
    /// True when the HTTP listener is bound to an address that is not
    /// loopback, so `pq_info` does not claim "loopback only".
    pub http_exposed: bool,
    /// Fingerprint of the server's channel identity, if it has one.
    pub server_fingerprint: Option<String>,
    subscribers: Mutex<Vec<Subscriber>>,
    peers: Mutex<Vec<(u64, Peer<RoleServer>)>>,
    next_id: AtomicU64,
}

impl App {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            page_size: 50,
            allowed_tools: None,
            allowed_hosts: Vec::new(),
            http_exposed: false,
            server_fingerprint: None,
            subscribers: Mutex::new(Vec::new()),
            peers: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
        }
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn tool_allowed(&self, name: &str) -> bool {
        self.allowed_tools
            .as_ref()
            .is_none_or(|list| list.iter().any(|t| t == name))
    }

    /// Forget every peer and `resources/subscribe` entry whose connection is
    /// closed. A client that opens one session per request (the web backend)
    /// would otherwise make both lists grow for as long as the server runs.
    /// One lock at a time, so the order of the two does not matter here.
    fn prune_closed(&self) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|s| match s {
                Subscriber::Legacy { peer, .. } => !peer.is_transport_closed(),
                // Removed by `listen` when its stream ends.
                Subscriber::Sink { .. } => true,
            });
        }
        if let Ok(mut peers) = self.peers.lock() {
            peers.retain(|(_, p)| !p.is_transport_closed());
        }
    }

    /// How many peers and subscriptions are remembered.
    #[cfg(test)]
    pub(crate) fn session_counts(&self) -> (usize, usize) {
        (
            self.peers.lock().map(|p| p.len()).unwrap_or(0),
            self.subscribers.lock().map(|s| s.len()).unwrap_or(0),
        )
    }

    /// Forget everything registered by one session.
    fn forget_session(&self, session: u64) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|s| !matches!(s, Subscriber::Legacy { session: n, .. } if *n == session));
        }
        if let Ok(mut peers) = self.peers.lock() {
            peers.retain(|(n, _)| *n != session);
        }
    }

    /// Tell subscribers that the wallet set (and `uri`, if given) changed.
    async fn wallets_changed(&self, uri: Option<String>) {
        self.prune_closed();
        let uris: Vec<String> = std::iter::once(WALLETS_URI.to_string())
            .chain(uri)
            .collect();
        enum Target {
            Peer(Peer<RoleServer>, Option<String>),
            Sink(SubscriptionSink),
        }
        let mut targets = Vec::new();
        if let (Ok(subs), Ok(peers)) = (self.subscribers.lock(), self.peers.lock()) {
            targets.extend(peers.iter().map(|(_, p)| Target::Peer(p.clone(), None)));
            for sub in subs.iter() {
                match sub {
                    Subscriber::Legacy { uri, peer, .. } if uris.contains(uri) => {
                        targets.push(Target::Peer(peer.clone(), Some(uri.clone())))
                    }
                    Subscriber::Legacy { .. } => {}
                    Subscriber::Sink { sink, .. } => targets.push(Target::Sink(sink.clone())),
                }
            }
        }
        for target in targets {
            match target {
                Target::Peer(peer, None) => {
                    let _ = peer.notify_resource_list_changed().await;
                }
                Target::Peer(peer, Some(uri)) => {
                    let _ = peer
                        .notify_resource_updated(ResourceUpdatedNotificationParam::new(uri))
                        .await;
                }
                Target::Sink(sink) => {
                    // The sink drops whatever the client did not ask for.
                    let _ = sink.notify_resource_list_changed().await;
                    for uri in &uris {
                        let _ = sink.notify_resource_updated(uri.clone()).await;
                    }
                }
            }
        }
    }
}

/// One MCP session.
pub struct PqServer {
    app: Arc<App>,
    session: u64,
    transport: TransportKind,
    level: Mutex<LoggingLevel>,
}

/// The session is over when its handler is dropped: take its entries out of
/// the shared lists. `App::prune_closed` covers a handler that outlives its
/// connection.
impl Drop for PqServer {
    fn drop(&mut self) {
        self.app.forget_session(self.session);
    }
}

impl PqServer {
    pub fn new(app: Arc<App>, transport: TransportKind) -> Self {
        let session = app.next_id();
        Self {
            app,
            session,
            transport,
            level: Mutex::new(LoggingLevel::Info),
        }
    }

    async fn log(&self, peer: &Peer<RoleServer>, level: LoggingLevel, data: Value) {
        let min = self.level.lock().map(|l| *l).unwrap_or(LoggingLevel::Info);
        if level_rank(level) >= level_rank(min) {
            let _ = peer
                .notify_logging_message(
                    LoggingMessageNotificationParam::new(level, data).with_logger("pq-mcp"),
                )
                .await;
        }
    }
}

fn level_rank(level: LoggingLevel) -> u8 {
    match level {
        LoggingLevel::Debug => 0,
        LoggingLevel::Info => 1,
        LoggingLevel::Notice => 2,
        LoggingLevel::Warning => 3,
        LoggingLevel::Error => 4,
        LoggingLevel::Critical => 5,
        LoggingLevel::Alert => 6,
        LoggingLevel::Emergency => 7,
    }
}

// ---------------------------------------------------------------- tools --

pub const WALLETS_URI: &str = "pq://wallets";
pub const INFO_URI: &str = "pq://info";
pub const SECURITY_URI: &str = "pq://security/assumptions";
pub const SPEC_URI: &str = "pq://spec";
pub const WORKLOG_URI: &str = "pq://worklog";
pub const WALLET_URI_PREFIX: &str = "pq://wallet/";

fn object(value: Value) -> Arc<JsonObject> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => Arc::new(Map::new()),
    }
}

fn schema(properties: Value, required: &[&str]) -> Arc<JsonObject> {
    object(json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    }))
}

fn tool(
    name: &'static str,
    title: &str,
    description: &'static str,
    input: Arc<JsonObject>,
    annotations: ToolAnnotations,
) -> Tool {
    Tool::new(name, description, input)
        .with_title(title)
        .with_raw_output_schema(object(json!({ "type": "object" })))
        .with_annotations(annotations)
}

fn read_only() -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(true)
        .idempotent(true)
        .open_world(false)
}

/// A tool that changes nothing on disk but works with a private key, or
/// returns a secret. NOT read-only: an MCP host may run read-only tools
/// without asking, and signing, decrypting or exporting a mnemonic must not
/// happen that way.
fn uses_secret() -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(false)
        .destructive(false)
        .open_world(false)
}

fn writes(destructive: bool) -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(false)
        .destructive(destructive)
        .open_world(false)
}

/// Every tool the server knows, in listing order.
pub fn all_tools() -> Vec<Tool> {
    let wallet_ref = json!({ "type": "string", "description": "Wallet address (0x...) or label" });
    let message = json!({ "type": "string", "description": "UTF-8 message" });
    let hex = |what: &str| json!({ "type": "string", "description": format!("{what}, hex (0x optional)") });
    let sign_schema = || {
        schema(
            json!({ "wallet": wallet_ref, "message": message }),
            &["wallet", "message"],
        )
    };
    let verify_schema = || {
        schema(
            json!({
                "public_key": hex("ML-DSA-87 public key (2592 bytes). Leave it out when `wallet` is given"),
                "wallet": { "type": "string", "description": "A saved wallet (address or label): verify against its public key and address, instead of sending `public_key`" },
                "message": message,
                "signature": hex("ML-DSA-87 signature (4627 bytes)"),
                "address": { "type": "string", "description": "Optional claimed address; checked against the public key" },
            }),
            &["message", "signature"],
        )
    };
    vec![
        tool(
            "pq_info",
            "Algorithms and parameters",
            "Algorithms, parameter sizes and protocol version of this server, and how the current session is protected.",
            schema(json!({}), &[]),
            read_only(),
        ),
        tool(
            "chain_note",
            "Layer 1 and quantum computers",
            "Short note on which layer 1 primitives are quantum-vulnerable (ECDSA, EdDSA, BLS) and the post-quantum replacements (ML-DSA, Falcon, SLH-DSA).",
            schema(json!({}), &[]),
            read_only(),
        ),
        tool(
            "wallet_create",
            "Create a random wallet",
            "Create an ML-DSA-87 wallet and persist it. Without `from`: a new random 24-word BIP-39 mnemonic, wallet index 0. With `from`: another wallet of that wallet's mnemonic, at `index` (default: the next unused index, so the first call gives the second wallet, index 1). Returns the address, index and public keys; the mnemonic is NOT returned.",
            schema(json!({
                "label": { "type": "string", "description": "Optional unique label, 1-64 characters" },
                "from": { "type": "string", "description": "Existing wallet (address or label) whose mnemonic to reuse" },
                "index": { "type": "integer", "minimum": 0, "description": "Wallet index within the mnemonic; needs `from`" },
            }), &[]),
            writes(false),
        ),
        tool(
            "wallet_import",
            "Import a wallet",
            "Restore a wallet from a 24-word BIP-39 mnemonic and persist it.",
            schema(
                json!({
                    "mnemonic": { "type": "string", "description": "BIP-39 mnemonic phrase" },
                    "label": { "type": "string" },
                    "index": { "type": "integer", "minimum": 0, "description": "Wallet index within the mnemonic (default 0, the first wallet)" },
                }),
                &["mnemonic"],
            ),
            writes(false),
        ),
        tool(
            "wallet_list",
            "List wallets",
            "List persisted wallets (address, label, creation time).",
            schema(json!({}), &[]),
            read_only(),
        ),
        tool(
            "wallet_get",
            "Show a wallet",
            "Public details of one wallet: address, ML-DSA-87 public key, public encryption key.",
            schema(json!({ "wallet": wallet_ref }), &["wallet"]),
            read_only(),
        ),
        tool(
            "wallet_export_mnemonic",
            "Export a mnemonic (secret)",
            "Return the wallet's secret mnemonic. Anyone holding it controls the wallet. Requires confirm=true.",
            schema(
                json!({ "wallet": wallet_ref, "confirm": { "type": "boolean", "description": "Must be true" } }),
                &["wallet", "confirm"],
            ),
            uses_secret(),
        ),
        tool(
            "wallet_delete",
            "Delete a wallet",
            "Delete a persisted wallet. Irreversible unless the mnemonic was exported.",
            schema(json!({ "wallet": wallet_ref }), &["wallet"]),
            writes(true),
        ),
        tool(
            "sign_message",
            "Sign a message",
            "Sign a UTF-8 message with a wallet's ML-DSA-87 key (FIPS 204, deterministic, empty context). Returns a 4627-byte signature in hex.",
            sign_schema(),
            uses_secret(),
        ),
        tool(
            "verify_message",
            "Verify a signature",
            "Verify an ML-DSA-87 signature. ML-DSA has no public key recovery, so the verifier needs the public key: give `public_key`, or `wallet` to use a saved wallet's key and address (shorter, and the usual way to check a signature that wallet made). If an address is given, also check that the key hashes to it.",
            verify_schema(),
            read_only(),
        ),
        tool(
            "pq_sign",
            "Sign a message (alias)",
            "Alias of sign_message.",
            sign_schema(),
            uses_secret(),
        ),
        tool(
            "pq_verify",
            "Verify a signature (alias)",
            "Alias of verify_message.",
            verify_schema(),
            read_only(),
        ),
        tool(
            "envelope_seal",
            "Encrypt to a wallet",
            "Encrypt a secret to a wallet with the hybrid envelope (secp256k1 ECDH + ML-KEM-1024, XChaCha20-Poly1305). Safe unless both key agreements are broken.",
            schema(
                json!({
                    "recipient": { "type": "string", "description": "Wallet address or label, or a hex public encryption key (1601 bytes)" },
                    "context": { "type": "string", "description": "Bound into the envelope; the same value is needed to open it" },
                    "plaintext": { "type": "string", "description": "UTF-8 secret" },
                }),
                &["recipient", "context", "plaintext"],
            ),
            read_only(),
        ),
        tool(
            "envelope_open",
            "Decrypt with a wallet",
            "Open a hybrid envelope with a persisted wallet.",
            schema(
                json!({ "wallet": wallet_ref, "context": { "type": "string" }, "envelope": hex("Envelope") }),
                &["wallet", "context", "envelope"],
            ),
            uses_secret(),
        ),
        tool(
            "crack_run",
            "Crack a security assumption",
            "Play the attacker against the post-quantum channel code: downgrade, mitm, replay, tamper, reorder, canonical (non-canonical encodings, the ABEL-001 edge cases), oversize (oversized frames, the ABEL-004 edge cases), or classical (explained, not executed). 'all' runs every demo and reports progress.",
            schema(
                json!({ "demo": { "type": "string", "enum": crack_choices(), "description": "Which demo" } }),
                &["demo"],
            ),
            read_only(),
        ),
    ]
}

fn crack_choices() -> Vec<&'static str> {
    attacks::DEMOS.iter().copied().chain(["all"]).collect()
}

type Args = JsonObject;

fn str_arg(args: &Args, key: &str) -> Result<String, String> {
    match args.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("argument {key:?} must be a string")),
        None => Err(format!("missing required argument {key:?}")),
    }
}

fn opt_str_arg(args: &Args, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("argument {key:?} must be a string")),
    }
}

fn hex_arg(args: &Args, key: &str) -> Result<Vec<u8>, String> {
    let s = str_arg(args, key)?;
    let s = s.trim();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    hex::decode(s).map_err(|_| format!("argument {key:?} is not valid hex"))
}

fn check_known(args: &Args, tool: &Tool) -> Result<(), String> {
    let known = tool
        .input_schema
        .get("properties")
        .and_then(Value::as_object);
    for key in args.keys() {
        if !known.is_some_and(|k| k.contains_key(key)) {
            return Err(format!("unknown argument {key:?}"));
        }
    }
    Ok(())
}

impl PqServer {
    fn pq_info(&self) -> Value {
        let (transport, protection) = self.transport.describe(self.app.http_exposed);
        json!({
            "server": { "name": "pq-mcp", "version": env!("CARGO_PKG_VERSION") },
            "mcp_protocol_versions": ProtocolVersion::KNOWN_VERSIONS.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
            "session": {
                "transport": transport,
                "protection": protection,
                "post_quantum": self.transport == TransportKind::PqChannel,
            },
            "channel": {
                "protocol_version": channel::VERSION,
                "suite": "0x11 X25519+ML-KEM-768 / Ed25519+ML-DSA-65 / ChaCha20-Poly1305",
                "key_agreement": { "classical": "X25519 (32 B)", "post_quantum": "ML-KEM-768, FIPS 203 (public key 1184 B, ciphertext 1088 B)" },
                "authentication": {
                    "classical": "Ed25519 (public key 32 B, signature 64 B)",
                    "post_quantum": "ML-DSA-65, FIPS 204 (public key 1952 B, signature 3309 B)",
                    "rule": "valid only if both verify",
                },
                "kdf": "HKDF-SHA3-256 over ss_mlkem || ss_x25519, bound to the transcript hash",
                "aead": "ChaCha20-Poly1305, 256-bit key, nonce = 4 zero bytes || seq",
                "max_frame_bytes": channel::MAX_FRAME,
                "rekey_after_messages": channel::DEFAULT_REKEY_AFTER,
                "server_fingerprint": self.app.server_fingerprint,
            },
            "wallet": {
                "signature": "ML-DSA-87, FIPS 204, deterministic, empty context",
                "public_key_bytes": wallet::PUBLIC_KEY_LEN,
                "signature_bytes": wallet::SIGNATURE_LEN,
                "mnemonic": "BIP-39, 24 words",
                "address": "EIP-55( keccak256(public key)[12..32] )",
                "envelope": "secp256k1 ECDH + ML-KEM-1024, HKDF-SHA256, XChaCha20-Poly1305",
                "envelope_public_key_bytes": envelope::PUBLIC_BUNDLE_LEN,
                "envelope_overhead_bytes": envelope::OVERHEAD,
            },
            "data_dir": self.app.store.dir().display().to_string(),
        })
    }

    fn sign(&self, args: &Args) -> Result<Value, String> {
        let record = self.app.store.find_wallet(&str_arg(args, "wallet")?)?;
        let message = str_arg(args, "message")?;
        let started = std::time::Instant::now();
        let signature = record.wallet()?.sign(message.as_bytes());
        Ok(json!({
            "address": record.address,
            "algorithm": "ML-DSA-87",
            "message": message,
            "signature": hex::encode(&signature),
            "signature_bytes": signature.len(),
            "public_key": record.public_key,
            "sign_ms": started.elapsed().as_secs_f64() * 1000.0,
        }))
    }

    fn verify(&self, args: &Args) -> Result<Value, String> {
        // The key comes from the caller, or from a saved wallet named by the
        // caller. A wallet also supplies the address to check, unless the
        // caller claims another one.
        let saved = match opt_str_arg(args, "wallet")?.filter(|w| !w.trim().is_empty()) {
            Some(name) => Some(self.app.store.find_wallet(&name)?),
            None => None,
        };
        let public_key = match (&saved, args.get("public_key")) {
            (Some(_), Some(_)) => {
                return Err("give either \"public_key\" or \"wallet\", not both".into())
            }
            (Some(record), None) => hex::decode(&record.public_key).map_err(|e| e.to_string())?,
            (None, _) => {
                hex_arg(args, "public_key").map_err(|e| format!("{e} (or give \"wallet\")"))?
            }
        };
        let signature = hex_arg(args, "signature")?;
        let message = str_arg(args, "message")?;
        let claimed = opt_str_arg(args, "address")?
            .filter(|a| !a.trim().is_empty())
            .or_else(|| saved.as_ref().map(|record| record.address.clone()));
        let signature_valid = wallet::verify_signature(&public_key, message.as_bytes(), &signature);
        let derived = wallet::address_from_public_key(&public_key).ok();
        let address_matches = claimed
            .as_deref()
            .map(|a| wallet::address_matches(&public_key, a));
        let mut problems = Vec::new();
        if public_key.len() != wallet::PUBLIC_KEY_LEN {
            problems.push(format!(
                "public key is {} bytes, expected {}",
                public_key.len(),
                wallet::PUBLIC_KEY_LEN
            ));
        }
        if signature.len() != wallet::SIGNATURE_LEN {
            problems.push(format!(
                "signature is {} bytes, expected {}",
                signature.len(),
                wallet::SIGNATURE_LEN
            ));
        }
        Ok(json!({
            "valid": signature_valid && address_matches.unwrap_or(true),
            "signature_valid": signature_valid,
            "address_matches": address_matches,
            "derived_address": derived,
            "claimed_address": claimed,
            "problems": problems,
        }))
    }

    async fn run_tool(
        &self,
        name: &str,
        args: &Args,
        context: &RequestContext<RoleServer>,
    ) -> Result<Value, String> {
        let store = &self.app.store;
        match name {
            "pq_info" => Ok(self.pq_info()),
            "chain_note" => Ok(json!({ "format": "markdown", "note": docs::CHAIN_NOTE })),
            "wallet_create" | "wallet_import" => {
                let label = opt_str_arg(args, "label")?;
                let index =
                    match args.get("index") {
                        None | Some(Value::Null) => None,
                        Some(v) => Some(v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or(
                            "argument \"index\" must be a whole number from 0 to 4294967295",
                        )?),
                    };
                let wallet = if name == "wallet_import" {
                    wallet::Wallet::from_mnemonic_index(
                        &str_arg(args, "mnemonic")?,
                        index.unwrap_or(0),
                    )?
                } else if let Some(from) = opt_str_arg(args, "from")? {
                    // Another wallet of an existing mnemonic.
                    let parent = store.find_wallet(&from)?;
                    let index = index.unwrap_or_else(|| {
                        parent.next_free_index(&store.list_wallets().unwrap_or_default())
                    });
                    wallet::Wallet::from_mnemonic_index(&parent.mnemonic, index)?
                } else if index.is_some() {
                    return Err(
                        "\"index\" needs \"from\": a new random mnemonic always starts at index 0"
                            .into(),
                    );
                } else {
                    wallet::Wallet::random()?
                };
                let record = store.add_wallet(&wallet, label.as_deref())?;
                self.app
                    .wallets_changed(Some(format!("{WALLET_URI_PREFIX}{}", record.address)))
                    .await;
                let mut out = record.public_json();
                out["note"] = json!("The mnemonic is stored on disk and was not returned. Use wallet_export_mnemonic to back it up.");
                Ok(out)
            }
            "wallet_list" => {
                let wallets = store.list_wallets()?;
                Ok(json!({
                    "count": wallets.len(),
                    "wallets": wallets.iter().map(|w| w.summary_json()).collect::<Vec<_>>(),
                }))
            }
            "wallet_get" => Ok(store.find_wallet(&str_arg(args, "wallet")?)?.public_json()),
            "wallet_export_mnemonic" => {
                if args.get("confirm") != Some(&Value::Bool(true)) {
                    return Err("refused: pass confirm=true to export the secret mnemonic".into());
                }
                let record = store.find_wallet(&str_arg(args, "wallet")?)?;
                self.log(
                    &context.peer,
                    LoggingLevel::Warning,
                    json!({ "event": "mnemonic_exported", "address": record.address }),
                )
                .await;
                Ok(json!({
                    "address": record.address,
                    "index": record.index,
                    "mnemonic": record.mnemonic,
                    "warning": "Secret. Anyone with these words controls the wallet.",
                }))
            }
            "wallet_delete" => {
                let record = store.delete_wallet(&str_arg(args, "wallet")?)?;
                self.app
                    .wallets_changed(Some(format!("{WALLET_URI_PREFIX}{}", record.address)))
                    .await;
                Ok(json!({ "deleted": true, "address": record.address, "label": record.label }))
            }
            "sign_message" | "pq_sign" => self.sign(args),
            "verify_message" | "pq_verify" => self.verify(args),
            "envelope_seal" => {
                let recipient = str_arg(args, "recipient")?;
                let context_str = str_arg(args, "context")?;
                let plaintext = str_arg(args, "plaintext")?;
                let (bundle, to) = match store.find_wallet(&recipient) {
                    Ok(record) => (
                        hex::decode(&record.encryption_key).map_err(|e| e.to_string())?,
                        Some(record.address),
                    ),
                    Err(not_found) => {
                        let raw = recipient.trim().trim_start_matches("0x");
                        match hex::decode(raw) {
                            Ok(bytes) if bytes.len() == envelope::PUBLIC_BUNDLE_LEN => {
                                (bytes, None)
                            }
                            _ => {
                                return Err(format!(
                                    "{not_found}, and it is not a {}-byte hex encryption key",
                                    envelope::PUBLIC_BUNDLE_LEN
                                ))
                            }
                        }
                    }
                };
                let sealed = envelope::seal(&bundle, &context_str, plaintext.as_bytes())?;
                Ok(json!({
                    "recipient_address": to,
                    "context": context_str,
                    "envelope": hex::encode(&sealed),
                    "envelope_bytes": sealed.len(),
                    "overhead_bytes": envelope::OVERHEAD,
                }))
            }
            "envelope_open" => {
                let record = store.find_wallet(&str_arg(args, "wallet")?)?;
                let sealed = hex_arg(args, "envelope")?;
                let plain = record
                    .wallet()?
                    .open_envelope(&str_arg(args, "context")?, &sealed)?;
                Ok(match String::from_utf8(plain) {
                    Ok(text) => json!({ "address": record.address, "plaintext": text }),
                    Err(e) => {
                        json!({ "address": record.address, "plaintext_hex": hex::encode(e.as_bytes()) })
                    }
                })
            }
            "crack_run" => self.crack(&str_arg(args, "demo")?, context).await,
            other => Err(format!("tool {other:?} has no implementation")),
        }
    }

    async fn crack(
        &self,
        demo: &str,
        context: &RequestContext<RoleServer>,
    ) -> Result<Value, String> {
        let target = attacks::Target::in_process().map_err(|e| e.to_string())?;
        let ids: Vec<&str> = if demo == "all" {
            attacks::DEMOS.to_vec()
        } else {
            vec![demo]
        };
        let token = context.meta.get_progress_token();
        let mut reports = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            if context.ct.is_cancelled() {
                return Err("cancelled".into());
            }
            let report = attacks::run(id, &target).await?;
            self.log(
                &context.peer,
                LoggingLevel::Info,
                json!({ "event": "crack_demo", "demo": id, "executed": report.executed, "defended": report.defended }),
            )
            .await;
            reports.push(report);
            if let Some(token) = &token {
                let _ = context
                    .peer
                    .notify_progress(
                        ProgressNotificationParam::new(token.clone(), (i + 1) as f64)
                            .with_total(ids.len() as f64)
                            .with_message(format!("{id} done")),
                    )
                    .await;
            }
        }
        let executed = reports.iter().filter(|r| r.executed).count();
        let defended = reports.iter().filter(|r| r.executed && r.defended).count();
        Ok(json!({
            "summary": format!("{defended} of {executed} executed attacks were refused"),
            "executed": executed,
            "defended": defended,
            "all_defended": executed == defended,
            "reports": reports,
        }))
    }

    // ------------------------------------------------------ resources --

    fn static_resources() -> Vec<Resource> {
        vec![
            Resource::new(INFO_URI, "info")
                .with_title("Algorithms and parameters")
                .with_description("Same content as the pq_info tool")
                .with_mime_type("application/json"),
            Resource::new(SECURITY_URI, "security-assumptions")
                .with_title("Security assumptions and how each one cracks")
                .with_description("SECURITY.md: threat model, assumptions table A1-A10, crack demos, limitations")
                .with_mime_type("text/markdown"),
            Resource::new(SPEC_URI, "spec")
                .with_title("Technical specification")
                .with_description("docs/SPEC.md: handshake and record layer, test list, commit plan, order of work")
                .with_mime_type("text/markdown"),
            Resource::new(WORKLOG_URI, "worklog")
                .with_title("Worklog")
                .with_description("docs/WORKLOG.md: what was done, what failed, what was decided")
                .with_mime_type("text/markdown"),
            Resource::new(WALLETS_URI, "wallets")
                .with_title("Wallets")
                .with_description("Persisted wallets (public data). Subscribable: updated when a wallet is created or deleted")
                .with_mime_type("application/json"),
        ]
    }

    fn resources(&self) -> Result<Vec<Resource>, McpError> {
        let mut out = Self::static_resources();
        for w in self.app.store.list_wallets().map_err(internal)? {
            out.push(
                Resource::new(format!("{WALLET_URI_PREFIX}{}", w.address), w.label.clone())
                    .with_title(format!("Wallet {}", w.label))
                    .with_description(format!("ML-DSA-87 wallet {}", w.address))
                    .with_mime_type("application/json"),
            );
        }
        Ok(out)
    }

    fn read(&self, uri: &str) -> Result<ResourceContents, McpError> {
        let json_text = |v: &Value| serde_json::to_string_pretty(v).unwrap_or_default();
        let (text, mime) = match uri {
            INFO_URI => (json_text(&self.pq_info()), "application/json"),
            SECURITY_URI => (docs::SECURITY_MD.to_string(), "text/markdown"),
            SPEC_URI => (docs::SPEC_MD.to_string(), "text/markdown"),
            WORKLOG_URI => (docs::WORKLOG_MD.to_string(), "text/markdown"),
            WALLETS_URI => {
                let wallets = self.app.store.list_wallets().map_err(internal)?;
                let list: Vec<Value> = wallets.iter().map(|w| w.summary_json()).collect();
                (json_text(&json!({ "wallets": list })), "application/json")
            }
            other => match other.strip_prefix(WALLET_URI_PREFIX) {
                Some(name) => match self.app.store.find_wallet(name) {
                    Ok(record) => (json_text(&record.public_json()), "application/json"),
                    Err(e) => {
                        return Err(McpError::resource_not_found(e, Some(json!({ "uri": uri }))))
                    }
                },
                None => {
                    return Err(McpError::resource_not_found(
                        format!("unknown resource {uri}"),
                        Some(json!({ "uri": uri })),
                    ))
                }
            },
        };
        Ok(ResourceContents::text(text, uri).with_mime_type(mime))
    }

    fn known_uri(&self, uri: &str) -> bool {
        Self::static_resources().iter().any(|r| r.uri == uri) || uri.starts_with(WALLET_URI_PREFIX)
    }

    // -------------------------------------------------------- prompts --

    fn prompts() -> Vec<Prompt> {
        vec![
            Prompt::new(
                "sign_and_verify",
                Some("Sign a message with a wallet, then verify the signature and explain the result"),
                Some(vec![
                    PromptArgument::new("wallet").with_description("Wallet address or label").with_required(true),
                    PromptArgument::new("message").with_description("Message to sign").with_required(true),
                ]),
            )
            .with_title("Sign and verify"),
            Prompt::new(
                "crack_assumptions",
                Some("Run the crack demos and explain which security assumption each one attacks"),
                Some(vec![PromptArgument::new("demo")
                    .with_description("downgrade, mitm, replay, tamper, reorder, canonical, oversize, classical or all")
                    .with_required(false)]),
            )
            .with_title("Crack the security assumptions"),
            Prompt::new(
                "pq_migration_review",
                Some("Review a system for quantum-vulnerable cryptography and propose a hybrid migration"),
                Some(vec![PromptArgument::new("system")
                    .with_description("Short description of the system to review")
                    .with_required(true)]),
            )
            .with_title("Post-quantum migration review"),
        ]
    }

    fn wallet_names(&self) -> Vec<String> {
        self.app
            .store
            .list_wallets()
            .map(|ws| ws.into_iter().flat_map(|w| [w.label, w.address]).collect())
            .unwrap_or_default()
    }
}

fn internal(e: impl std::fmt::Display) -> McpError {
    McpError::internal_error(e.to_string(), None)
}

/// Offset pagination with an opaque cursor.
fn paginate<T: Clone>(
    items: &[T],
    cursor: Option<&str>,
    page: usize,
) -> Result<(Vec<T>, Option<String>), McpError> {
    let start = match cursor {
        None => 0,
        Some(c) => c
            .strip_prefix("o:")
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n <= items.len())
            .ok_or_else(|| McpError::invalid_params(format!("invalid cursor {c:?}"), None))?,
    };
    let end = (start + page.max(1)).min(items.len());
    let next = (end < items.len()).then(|| format!("o:{end}"));
    Ok((items[start..end].to_vec(), next))
}

fn cursor(request: &Option<PaginatedRequestParams>) -> Option<&str> {
    request.as_ref().and_then(|r| r.cursor.as_deref())
}

impl ServerHandler for PqServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_logging()
                .enable_completions()
                .enable_prompts()
                .enable_resources()
                .enable_resources_list_changed()
                .enable_resources_subscribe()
                .enable_tools()
                .build(),
        )
        .with_server_info(
            Implementation::new("pq-mcp", env!("CARGO_PKG_VERSION"))
                .with_title("Post-quantum wallet MCP server")
                .with_description("ML-DSA-87 wallets, hybrid envelopes and crack demos; served over stdio, HTTP and a hybrid post-quantum channel"),
        )
        .with_instructions(docs::INSTRUCTIONS)
    }

    async fn on_initialized(&self, context: rmcp::service::NotificationContext<RoleServer>) {
        self.app.prune_closed();
        if let Ok(mut peers) = self.app.peers.lock() {
            peers.push((self.session, context.peer.clone()));
        }
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tools: Vec<Tool> = all_tools()
            .into_iter()
            .filter(|t| self.app.tool_allowed(&t.name))
            .collect();
        let (page, next) = paginate(&tools, cursor(&request), self.app.page_size)?;
        let mut result = ListToolsResult::with_all_items(page);
        result.next_cursor = next;
        Ok(result)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        all_tools()
            .into_iter()
            .find(|t| t.name == name && self.app.tool_allowed(name))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.to_string();
        let Some(tool) = all_tools().into_iter().find(|t| t.name == name) else {
            return Err(McpError::invalid_params(
                format!("unknown tool {name:?}"),
                None,
            ));
        };
        if !self.app.tool_allowed(&name) {
            return Err(McpError::invalid_params(
                format!("tool {name:?} is not on this server's allowlist"),
                None,
            ));
        }
        let args = request.arguments.unwrap_or_default();
        let started = std::time::Instant::now();
        let outcome = match check_known(&args, &tool) {
            Ok(()) => self.run_tool(&name, &args, &context).await,
            Err(e) => Err(e),
        };
        let ms = started.elapsed().as_millis() as u64;
        match outcome {
            Ok(value) => {
                self.log(
                    &context.peer,
                    LoggingLevel::Debug,
                    json!({ "event": "tool_ok", "tool": name, "ms": ms }),
                )
                .await;
                Ok(CallToolResult::structured(value).into())
            }
            Err(message) => {
                self.log(
                    &context.peer,
                    LoggingLevel::Notice,
                    json!({ "event": "tool_error", "tool": name, "error": message, "ms": ms }),
                )
                .await;
                // A tool-level error: the caller sees the message.
                Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into())
            }
        }
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let (page, next) = paginate(&self.resources()?, cursor(&request), self.app.page_size)?;
        let mut result = ListResourcesResult::with_all_items(page);
        result.next_cursor = next;
        Ok(result)
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new(format!("{WALLET_URI_PREFIX}{{address}}"), "wallet")
                .with_title("Wallet by address or label")
                .with_description("Public data of one wallet")
                .with_mime_type("application/json"),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        Ok(ReadResourceResult::new(vec![self.read(&request.uri)?]).into())
    }

    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        if !self.known_uri(&request.uri) {
            return Err(McpError::resource_not_found(
                format!("unknown resource {}", request.uri),
                Some(json!({ "uri": request.uri })),
            ));
        }
        self.app.prune_closed();
        if let Ok(mut subs) = self.app.subscribers.lock() {
            let session = self.session;
            subs.retain(|s| !matches!(s, Subscriber::Legacy { session: n, uri, .. } if *n == session && *uri == request.uri));
            subs.push(Subscriber::Legacy {
                session,
                uri: request.uri,
                peer: context.peer.clone(),
            });
        }
        Ok(())
    }

    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        if let Ok(mut subs) = self.app.subscribers.lock() {
            let session = self.session;
            subs.retain(|s| !matches!(s, Subscriber::Legacy { session: n, uri, .. } if *n == session && *uri == request.uri));
        }
        Ok(())
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        // The SDK intersects this with what the client asked for and with the
        // capabilities above.
        Some(requested.clone())
    }

    async fn listen(&self, context: SubscriptionContext) -> Result<(), McpError> {
        let id = self.app.next_id();
        if let Ok(mut subs) = self.app.subscribers.lock() {
            subs.push(Subscriber::Sink {
                id,
                sink: context.sink().clone(),
            });
        }
        context.cancelled().await;
        if let Ok(mut subs) = self.app.subscribers.lock() {
            subs.retain(|s| !matches!(s, Subscriber::Sink { id: n, .. } if *n == id));
        }
        Ok(())
    }

    async fn list_prompts(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        let (page, next) = paginate(&Self::prompts(), cursor(&request), self.app.page_size)?;
        let mut result = ListPromptsResult::with_all_items(page);
        result.next_cursor = next;
        Ok(result)
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let args = request.arguments.unwrap_or_default();
        let get = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_string);
        let need = |key: &str| {
            get(key).ok_or_else(|| {
                McpError::invalid_params(format!("missing required argument {key:?}"), None)
            })
        };
        let (description, text) = match request.name.as_str() {
            "sign_and_verify" => {
                let (wallet, message) = (need("wallet")?, need("message")?);
                (
                    "Sign and verify with ML-DSA-87",
                    format!(
                        "Use the sign_message tool to sign the message below with wallet {wallet:?}. \
                         Then call verify_message with the returned public_key, signature and address. \
                         Finally change one character of the message, verify again, and explain why it fails \
                         and why ML-DSA verification needs the public key (no ecrecover).\n\nMessage: {message}"
                    ),
                )
            }
            "crack_assumptions" => {
                let demo = get("demo").unwrap_or_else(|| "all".into());
                if !crack_choices().contains(&demo.as_str()) {
                    return Err(McpError::invalid_params(
                        format!("unknown demo {demo:?}"),
                        None,
                    ));
                }
                (
                    "Attack the channel and explain the result",
                    format!(
                        "Read the resource {SECURITY_URI}. Then call crack_run with demo={demo:?}. \
                         For each report, state which assumption (A1-A10) it attacks, what the attacker did, \
                         what was observed, and whether it was actually executed or only explained. \
                         Do not claim anything was proven beyond what the steps show."
                    ),
                )
            }
            "pq_migration_review" => {
                let system = need("system")?;
                (
                    "Post-quantum migration review",
                    format!(
                        "Call chain_note and pq_info first. Then review this system for quantum-vulnerable \
                         cryptography (key exchange, signatures, stored ciphertext that must stay secret for years) \
                         and propose a hybrid migration, most urgent first (harvest-now-decrypt-later exposure before \
                         signatures). State sizes and costs honestly.\n\nSystem: {system}"
                    ),
                )
            }
            other => {
                return Err(McpError::invalid_params(
                    format!("unknown prompt {other:?}"),
                    None,
                ))
            }
        };
        Ok(
            GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                .with_description(description)
                .into(),
        )
    }

    async fn complete(
        &self,
        request: CompleteRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CompleteResult, McpError> {
        let candidates: Vec<String> = match (&request.r#ref, request.argument.name.as_str()) {
            (Reference::Prompt(p), "wallet") if p.name == "sign_and_verify" => self.wallet_names(),
            (Reference::Prompt(p), "demo") if p.name == "crack_assumptions" => {
                crack_choices().into_iter().map(String::from).collect()
            }
            (Reference::Resource(r), "address") if r.uri.starts_with(WALLET_URI_PREFIX) => {
                self.wallet_names()
            }
            _ => Vec::new(),
        };
        let typed = request.argument.value.to_lowercase();
        let matches: Vec<String> = candidates
            .into_iter()
            .filter(|c| c.to_lowercase().starts_with(&typed))
            .collect();
        let total = matches.len() as u32;
        let values: Vec<String> = matches
            .into_iter()
            .take(CompletionInfo::MAX_VALUES)
            .collect();
        let has_more = (values.len() as u32) < total;
        let info = CompletionInfo::with_pagination(values, Some(total), has_more)
            .map_err(|e| McpError::internal_error(e, None))?;
        Ok(CompleteResult::new(info))
    }

    async fn set_level(
        &self,
        request: SetLevelRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        if let Ok(mut level) = self.level.lock() {
            *level = request.level;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::ServiceExt;
    use std::time::Duration;
    use tokio::io::{
        AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
    };

    const WAIT: Duration = Duration::from_secs(30);

    fn new_app() -> (tempfile::TempDir, Arc<App>) {
        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(App::new(Store::open(dir.path()).unwrap()));
        (dir, app)
    }

    /// One MCP session with the handler, in this process: JSON-RPC lines
    /// over an in-memory pipe, the way the stdio transport carries them.
    struct Client {
        write: WriteHalf<DuplexStream>,
        lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
        next_id: u64,
        server: tokio::task::JoinHandle<()>,
    }

    impl Client {
        async fn connect(app: &Arc<App>) -> Self {
            let (ours, theirs) = tokio::io::duplex(1 << 20);
            let handler = PqServer::new(app.clone(), TransportKind::Stdio);
            let server = tokio::spawn(async move {
                if let Ok(service) = handler.serve(theirs).await {
                    let _ = service.waiting().await;
                }
            });
            let (read, write) = tokio::io::split(ours);
            let mut client = Client {
                write,
                lines: BufReader::new(read).lines(),
                next_id: 0,
                server,
            };
            let hello = client
                .request(
                    "initialize",
                    json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "unit-test", "version": "0" } }),
                )
                .await;
            assert!(hello["result"]["serverInfo"].is_object(), "{hello}");
            client
                .send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
                .await;
            // Requests are answered in order of arrival or not, but a ping
            // answered after the notification was read is enough of a pause
            // for `on_initialized` to have started.
            client.request("ping", json!({})).await;
            client
        }

        async fn send(&mut self, message: Value) {
            let line = format!("{message}\n");
            self.write.write_all(line.as_bytes()).await.unwrap();
        }

        /// Send a request and return the message that answers it.
        async fn request(&mut self, method: &str, params: Value) -> Value {
            self.next_id += 1;
            let id = self.next_id;
            self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
                .await;
            loop {
                let line = tokio::time::timeout(WAIT, self.lines.next_line())
                    .await
                    .expect("an answer in time")
                    .unwrap()
                    .expect("the server closed the session");
                let value: Value = serde_json::from_str(&line).unwrap();
                if value["id"] == id {
                    return value;
                }
            }
        }

        /// Call a tool: its structured result, or the error text.
        async fn call(&mut self, name: &str, args: Value) -> Result<Value, String> {
            let answer = self
                .request("tools/call", json!({ "name": name, "arguments": args }))
                .await;
            if !answer["error"].is_null() {
                return Err(answer["error"]["message"].to_string());
            }
            let result = &answer["result"];
            if result["isError"] == true {
                return Err(result["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string());
            }
            Ok(result["structuredContent"].clone())
        }

        /// Close the connection and wait until the server side is gone.
        async fn close(self) {
            drop(self.write);
            drop(self.lines);
            tokio::time::timeout(WAIT, self.server)
                .await
                .expect("the session ends when the client leaves")
                .unwrap();
        }
    }

    /// Poll until `done` holds; the bookkeeping under test runs on other tasks.
    async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !done() {
            assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn counts(app: &App) -> (usize, usize) {
        app.session_counts()
    }

    // ------------------------------------------------------ annotations --

    /// `readOnlyHint` of every tool. A host may run read-only tools without
    /// asking the user, so a tool that signs, decrypts or reveals a secret
    /// must say false. A new tool has to be added here before this passes:
    /// it cannot be labelled by accident.
    #[test]
    fn read_only_hint_of_every_tool() {
        let expected = [
            ("pq_info", true),
            ("chain_note", true),
            ("wallet_create", false),
            ("wallet_import", false),
            ("wallet_list", true),
            ("wallet_get", true),
            ("wallet_export_mnemonic", false),
            ("wallet_delete", false),
            ("sign_message", false),
            ("verify_message", true),
            ("pq_sign", false),
            ("pq_verify", true),
            ("envelope_seal", true),
            ("envelope_open", false),
            ("crack_run", true),
        ];
        let tools = all_tools();
        let listed: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
        let named: Vec<&str> = expected.iter().map(|(name, _)| *name).collect();
        assert_eq!(listed, named, "every tool, in listing order");
        for (tool, (name, read_only)) in tools.iter().zip(expected) {
            let a = tool.annotations.as_ref().expect("annotations");
            assert_eq!(a.read_only_hint, Some(read_only), "{name}");
            assert_eq!(a.open_world_hint, Some(false), "{name}");
            if !read_only {
                // Stated, not left to the default (which is "destructive").
                assert_eq!(a.destructive_hint, Some(name == "wallet_delete"), "{name}");
                assert_ne!(a.idempotent_hint, Some(true), "{name}");
            }
            // What a client sees on the wire.
            let wire = serde_json::to_value(tool).unwrap();
            assert_eq!(wire["annotations"]["readOnlyHint"], read_only, "{name}");
        }
    }

    // ---------------------------------------------------------- pq_info --

    #[test]
    fn pq_info_does_not_claim_loopback_for_an_exposed_listener() {
        let dir = tempfile::tempdir().unwrap();
        let protection = |exposed: bool, transport: TransportKind| {
            let mut app = App::new(Store::open(dir.path()).unwrap());
            app.http_exposed = exposed;
            let info = PqServer::new(Arc::new(app), transport).pq_info();
            info["session"]["protection"].as_str().unwrap().to_string()
        };
        let local = protection(false, TransportKind::Http);
        assert!(local.contains("loopback only"), "{local}");
        let exposed = protection(true, TransportKind::Http);
        assert!(!exposed.contains("loopback"), "{exposed}");
        assert!(
            exposed.contains("reachable from other machines")
                && exposed.contains("no authentication unless --token"),
            "{exposed}"
        );
        assert!(exposed.starts_with("none: plaintext HTTP"), "{exposed}");
        // The flag is about the HTTP listener only.
        for transport in [TransportKind::Stdio, TransportKind::PqChannel] {
            assert_eq!(protection(true, transport), protection(false, transport));
        }
    }

    // ------------------------------------------------- session lists --

    /// One session per request, many times: nothing may pile up.
    #[tokio::test]
    async fn closed_sessions_leave_no_peer_or_subscription_behind() {
        let (_dir, app) = new_app();
        for _ in 0..20 {
            let mut c = Client::connect(&app).await;
            let ok = c
                .request("resources/subscribe", json!({ "uri": WALLETS_URI }))
                .await;
            assert!(ok["error"].is_null(), "{ok}");
            eventually("the session is registered", || counts(&app) == (1, 1)).await;
            c.close().await;
            eventually("the session is forgotten", || counts(&app) == (0, 0)).await;
        }
        // Still working, and the lists hold exactly the live session.
        let mut c = Client::connect(&app).await;
        c.call("wallet_create", json!({ "label": "a" }))
            .await
            .unwrap();
        eventually("one live session", || counts(&app) == (1, 0)).await;
        c.close().await;
    }

    /// The guarantee that does not depend on the handler being dropped:
    /// entries whose connection is closed go when a peer registers, when a
    /// subscription is made and when a notification is sent.
    #[tokio::test]
    async fn entries_of_closed_connections_are_pruned() {
        let (_dir, app) = new_app();
        let first = Client::connect(&app).await;
        eventually("registered", || counts(&app).0 == 1).await;
        let stale = app.peers.lock().unwrap()[0].1.clone();
        first.close().await;
        eventually("the connection is closed", || stale.is_transport_closed()).await;
        // Put the dead session back, as if its handler were still around.
        let plant = |app: &App| {
            app.peers.lock().unwrap().push((9001, stale.clone()));
            app.subscribers.lock().unwrap().push(Subscriber::Legacy {
                session: 9001,
                uri: WALLETS_URI.into(),
                peer: stale.clone(),
            });
        };

        // 1. A new peer registers.
        plant(&app);
        assert_eq!(counts(&app), (1, 1));
        let mut live = Client::connect(&app).await;
        eventually("pruned on register", || counts(&app) == (1, 0)).await;
        assert!(!app.peers.lock().unwrap()[0].1.is_transport_closed());

        // 2. A notification is sent (a wallet is created).
        plant(&app);
        live.call("wallet_create", json!({})).await.unwrap();
        assert_eq!(counts(&app), (1, 0));

        // 3. A subscription is made.
        plant(&app);
        live.request("resources/subscribe", json!({ "uri": WALLETS_URI }))
            .await;
        assert_eq!(counts(&app), (1, 1));
        // The same subscription again replaces itself.
        live.request("resources/subscribe", json!({ "uri": WALLETS_URI }))
            .await;
        assert_eq!(counts(&app), (1, 1));
        live.close().await;
        eventually("all gone", || counts(&app) == (0, 0)).await;
    }

    // ------------------------------------------------------ tool level --

    #[tokio::test]
    async fn wallet_create_from_walks_the_indexes_of_one_mnemonic() {
        let (_dir, app) = new_app();
        let mut c = Client::connect(&app).await;
        let first = c
            .call("wallet_create", json!({ "label": "a" }))
            .await
            .unwrap();
        assert_eq!(first["index"], 0);
        assert!(first.get("mnemonic").is_none());

        let second = c
            .call("wallet_create", json!({ "from": "a" }))
            .await
            .unwrap();
        let third = c
            .call("wallet_create", json!({ "from": first["address"] }))
            .await
            .unwrap();
        assert_eq!((&second["index"], &third["index"]), (&json!(1), &json!(2)));
        for w in [&second, &third] {
            assert_eq!(w["family"], first["family"]);
            assert_ne!(w["address"], first["address"]);
        }
        assert_ne!(second["address"], third["address"]);
        // A wallet from another mnemonic is another family.
        let other = c.call("wallet_create", json!({})).await.unwrap();
        assert_ne!(other["family"], first["family"]);

        // An index that is taken is an error, by number and as the default
        // would never pick it.
        for taken in [0, 1, 2] {
            let refused = c
                .call("wallet_create", json!({ "from": "a", "index": taken }))
                .await
                .unwrap_err();
            assert!(refused.contains("already exists"), "{refused}");
        }
        // A free one further on works, and the next default fills the gap.
        let sixth = c
            .call("wallet_create", json!({ "from": "a", "index": 5 }))
            .await
            .unwrap();
        assert_eq!(sixth["index"], 5);
        let fourth = c
            .call("wallet_create", json!({ "from": "a" }))
            .await
            .unwrap();
        assert_eq!(fourth["index"], 3);

        // `index` without `from` has nothing to index.
        let refused = c
            .call("wallet_create", json!({ "index": 1 }))
            .await
            .unwrap_err();
        assert!(refused.contains("needs \"from\""), "{refused}");
        let refused = c
            .call("wallet_create", json!({ "from": "nobody" }))
            .await
            .unwrap_err();
        assert!(refused.contains("no wallet"), "{refused}");
        assert_eq!(app.store.list_wallets().unwrap().len(), 6);
        c.close().await;
    }

    #[tokio::test]
    async fn index_must_be_a_whole_number_that_fits() {
        let (_dir, app) = new_app();
        let mut c = Client::connect(&app).await;
        c.call("wallet_create", json!({ "label": "a" }))
            .await
            .unwrap();
        let mnemonic = c
            .call(
                "wallet_export_mnemonic",
                json!({ "wallet": "a", "confirm": true }),
            )
            .await
            .unwrap()["mnemonic"]
            .clone();
        for bad in [
            json!("1"),
            json!(-1),
            json!(1.5),
            json!(4294967296u64),
            json!(true),
            json!([1]),
        ] {
            for (tool, args) in [
                ("wallet_create", json!({ "from": "a", "index": bad })),
                ("wallet_create", json!({ "index": bad })),
                (
                    "wallet_import",
                    json!({ "mnemonic": mnemonic, "index": bad }),
                ),
            ] {
                let refused = c.call(tool, args).await.unwrap_err();
                assert!(refused.contains("whole number"), "{tool} {bad}: {refused}");
            }
        }
        // Nothing was created by any of them.
        assert_eq!(app.store.list_wallets().unwrap().len(), 1);
        // The largest index is accepted.
        let last = c
            .call("wallet_create", json!({ "from": "a", "index": u32::MAX }))
            .await
            .unwrap();
        assert_eq!(last["index"], u32::MAX);
        c.close().await;
    }

    #[tokio::test]
    async fn export_delete_import_gives_the_same_wallets() {
        let (_dir, app) = new_app();
        let mut c = Client::connect(&app).await;
        let first = c
            .call("wallet_create", json!({ "label": "a" }))
            .await
            .unwrap();
        let second = c
            .call("wallet_create", json!({ "from": "a" }))
            .await
            .unwrap();

        // Export needs confirm=true, the boolean.
        for no in [
            json!({ "wallet": "a" }),
            json!({ "wallet": "a", "confirm": false }),
            json!({ "wallet": "a", "confirm": "true" }),
        ] {
            let refused = c.call("wallet_export_mnemonic", no).await.unwrap_err();
            assert!(refused.contains("confirm=true"), "{refused}");
        }
        let exported = c
            .call(
                "wallet_export_mnemonic",
                json!({ "wallet": "a", "confirm": true }),
            )
            .await
            .unwrap();
        let mnemonic = exported["mnemonic"].as_str().unwrap().to_string();
        assert_eq!(mnemonic.split(' ').count(), 24);
        assert_eq!(exported["index"], 0);

        // While they exist, importing either again is refused.
        for index in [0, 1] {
            let refused = c
                .call(
                    "wallet_import",
                    json!({ "mnemonic": mnemonic, "index": index }),
                )
                .await
                .unwrap_err();
            assert!(refused.contains("already exists"), "{refused}");
            assert!(
                !refused.contains(&mnemonic[..20]),
                "the error echoes the phrase"
            );
        }

        for wallet in [&first, &second] {
            let gone = c
                .call("wallet_delete", json!({ "wallet": wallet["address"] }))
                .await
                .unwrap();
            assert_eq!(gone["deleted"], true);
        }
        assert!(c
            .call("wallet_get", json!({ "wallet": "a" }))
            .await
            .is_err());

        // Index 0 is the default; index 1 reproduces what `from` gave.
        let back = c
            .call(
                "wallet_import",
                json!({ "mnemonic": mnemonic, "label": "back" }),
            )
            .await
            .unwrap();
        assert_eq!(back["address"], first["address"]);
        assert_eq!(back["public_key"], first["public_key"]);
        assert_eq!(back["encryption_key"], first["encryption_key"]);
        assert_eq!(back["index"], 0);
        let back1 = c
            .call("wallet_import", json!({ "mnemonic": mnemonic, "index": 1 }))
            .await
            .unwrap();
        assert_eq!(back1["address"], second["address"]);
        assert_eq!(back1["public_key"], second["public_key"]);
        assert_eq!(back1["index"], 1);
        assert_eq!(back1["family"], first["family"]);
        assert!(back.get("mnemonic").is_none() && back1.get("mnemonic").is_none());
        c.close().await;

        // The same on a server that never saw the wallet.
        let (_dir2, elsewhere) = new_app();
        let mut c = Client::connect(&elsewhere).await;
        let moved = c
            .call("wallet_import", json!({ "mnemonic": mnemonic, "index": 1 }))
            .await
            .unwrap();
        assert_eq!(moved["address"], second["address"]);
        c.close().await;
    }

    #[tokio::test]
    async fn only_24_word_mnemonics_are_imported() {
        let (_dir, app) = new_app();
        let mut c = Client::connect(&app).await;
        // A valid BIP-39 phrase of 12 words.
        let twelve = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let refused = c
            .call("wallet_import", json!({ "mnemonic": twelve }))
            .await
            .unwrap_err();
        assert!(refused.contains("needs 24"), "{refused}");
        for bad in [json!("not a mnemonic"), json!(""), json!(12)] {
            assert!(c
                .call("wallet_import", json!({ "mnemonic": bad }))
                .await
                .is_err());
        }
        assert!(c.call("wallet_import", json!({})).await.is_err());
        assert!(app.store.list_wallets().unwrap().is_empty());
        c.close().await;
    }
}
