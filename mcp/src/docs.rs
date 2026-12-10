//! Static text served by tools, resources and the initialize response.

/// SECURITY.md, served as the `pq://security/assumptions` resource.
pub const SECURITY_MD: &str = include_str!("../../SECURITY.md");
/// docs/SPEC.md, served as the `pq://spec` resource.
pub const SPEC_MD: &str = include_str!("../../docs/SPEC.md");

/// docs/WORKLOG.md, served as the `pq://worklog` resource.
pub const WORKLOG_MD: &str = include_str!("../../docs/WORKLOG.md");

pub const INSTRUCTIONS: &str = "Post-quantum wallet server. Wallets are ML-DSA-87 (FIPS 204) key pairs \
persisted on the server; tools never return a mnemonic except wallet_export_mnemonic with confirm=true. \
ML-DSA has no public key recovery: verify_message needs the public key, and checks it against the address when one is given. \
crack_run plays the attacker against the post-quantum channel; read pq://security/assumptions for what each demo shows. \
Only the 'pq' transport is quantum-safe in transit; pq_info reports how this session is protected.";

pub const CHAIN_NOTE: &str = r#"# Layer 1 and quantum computers

## What breaks (Shor's algorithm: discrete log and factoring)

| Primitive | Used for | Status |
|-----------|----------|--------|
| ECDSA secp256k1 | Bitcoin, Ethereum, Cronos account signatures | Broken: private key recoverable from the public key |
| Schnorr secp256k1 | Bitcoin Taproot | Broken, same problem |
| EdDSA Ed25519 | Solana accounts, Cosmos / Tendermint validator keys | Broken |
| BLS12-381 | Ethereum consensus signatures, aggregation | Broken (pairing groups rest on discrete log) |
| KZG commitments | Ethereum blobs, many SNARKs | Binding broken (discrete log) |
| ECDH / X25519 | P2P and RPC transport encryption | Broken; recorded traffic decrypts later |

An address that is only a hash of a public key hides the key until the first spend. After that
the key is on chain forever, and so is every key of an account that has ever signed.

## What only weakens (Grover: square-root search)

SHA-256, Keccak-256, SHA3, BLAKE, and symmetric ciphers. 256-bit outputs and keys keep roughly
128-bit security. Hash-based structures (Merkle trees, proof of work, hash-based addresses) stand.

## Replacements (NIST)

| Scheme | Basis | Public key | Signature | Notes |
|--------|-------|-----------:|----------:|-------|
| ECDSA secp256k1 (today) | discrete log | 33 B | 64 B | has public key recovery (ecrecover) |
| ML-DSA-44 / 65 / 87 (FIPS 204) | module lattices | 1312 / 1952 / 2592 B | 2420 / 3309 / 4627 B | simple to implement, no recovery |
| Falcon-512 / 1024 (FN-DSA, FIPS 206 draft) | NTRU lattices | 897 / 1793 B | about 666 / 1280 B | smallest, but floating-point sampling is hard to implement safely |
| SLH-DSA-128s (FIPS 205) | hashes only | 32 B | 7856 B | most conservative assumption, large and slow |
| ML-KEM-768 / 1024 (FIPS 203) | module lattices | 1184 / 1568 B | ciphertext 1088 / 1568 B | key agreement, replaces ECDH |

## Consequences for a chain

- Signatures and keys grow 40x to 70x: block space, calldata and gas pricing must change.
- No ecrecover: the public key travels with the signature, and the verifier checks that it
  hashes to the address (this server's verify_message does exactly that).
- Aggregation (BLS) has no drop-in lattice equivalent yet.
- Decoders must accept exactly one byte encoding per value. Lattice elements are reduced mod q
  during verification, so a decoder that does not range-check lets one value appear under many
  encodings and many hashes (Abelian ASA-2026-001, a double spend; see SECURITY.md).
- Migrate key exchange first (recorded traffic is already exposed), then signatures, and use
  hybrids so a flaw in a young scheme is not fatal.
"#;
