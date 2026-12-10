# pq-mcp: post-quantum secure MCP server in Rust

Technical specification for the one-day task.

Scope note: the task was given verbally. This spec reads the notes (layer 1, cryptography,
post-quantum, MCP, "crack security assumptions", "technical specification") as: build an MCP
server in Rust whose channel is protected with post-quantum cryptography, show which security
assumptions of today's MCP transport break under a quantum attacker, and write the spec first.

Sections 1 to 4 are the fixed part. Sections 5 onward were adapted to this repository
(folder layout `./mcp ./cli ./web`, wallet tools, persistence, web test UI). Every deviation
from the original draft is listed in section 13.

## 1. Goal

Build a small MCP (Model Context Protocol) server in Rust, plus a matching client, where the
JSON-RPC traffic is protected by a hybrid post-quantum channel:

- classical X25519 + post-quantum ML-KEM-768 for key agreement
- Ed25519 + ML-DSA-65 for server (and optional client) authentication
- session keys derived from both secrets, so the channel stays safe if either X25519 or
  ML-KEM is broken

The deliverable is judged on the way of working, not only on running code: spec first,
assumptions written down, each assumption tested or broken on purpose, small commits, honest
limitations.

## 2. Non-goals

- Not a production MCP deployment.
- No hand-written ML-KEM or ML-DSA. Use maintained crates.
- No custom transport protocol beyond what section 6 defines.

## 3. Threat model

Attacker can:

- read, modify, drop, replay and reorder any network bytes (active MITM)
- record traffic today and decrypt it later with a quantum computer (harvest now, decrypt later)
- try downgrade: strip the post-quantum part and force classical only
- call MCP tools without authorization, or replay old tool calls

Attacker cannot:

- read process memory or the key files on disk
- break SHA3 / HKDF / ChaCha20

Assets:

- MCP tool inputs and outputs (may hold keys, wallet data, private prompts)
- server identity (client must know it talks to the real server)

## 4. Security assumptions, and how each one cracks

This table is also in `SECURITY.md`, where each row names the code and test that backs it.

| #   | Assumption in a normal MCP setup | Quantum status | What we do |
|-----|----------------------------------|----------------|------------|
| A1  | TLS 1.3 key exchange (X25519 / ECDHE) stays secret | Broken by Shor. Recorded traffic can be decrypted later. | Hybrid X25519 + ML-KEM-768, both secrets fed into the KDF |
| A2  | Server certificate signature (ECDSA / RSA) proves identity | Broken by Shor. Attacker can forge the server and MITM live. | Hybrid signature: Ed25519 + ML-DSA-65, valid only if both verify |
| A3  | stdio transport is safe because it is local | Holds only if the host is trusted. Any process reading the pipe sees plaintext. | Document it. For remote MCP, require the PQ channel. |
| A4  | AEAD (AES-GCM / ChaCha20-Poly1305) is safe | Weakened by Grover, still ~128-bit. Acceptable. | ChaCha20-Poly1305 with 256-bit keys |
| A5  | SHA-256 / HKDF is safe | Weakened by Grover, still fine at 256-bit | Use SHA3-256 / HKDF-SHA3 |
| A6  | A session key stays valid forever | Nonce reuse or long sessions weaken AEAD | Rekey after N messages |
| A7  | Replayed messages are harmless | Not a crypto issue, a protocol issue. Replay of a signed tool call can repeat an action. | Sequence numbers inside the AEAD nonce; reject duplicates |
| A8  | Negotiation cannot be downgraded | Attacker removes PQ from the hello | Transcript hash over both hellos is signed and bound into the KDF |
| A9  | Any client may call any tool | MCP servers often have no auth | Optional client signature + allowlist of tool names |
| A10 | Lattice problems (MLWE / MSIS) stay hard | Believed quantum-resistant; not proven | Hybrid, so a future lattice break does not expose traffic alone |

"Crack" demos (unit tests, `pq-cli crack`, and the web UI's Crack menu). This is the
original list of five. The implementation has eight (`reorder`, `canonical` and `oversize`
were added) and the web page is called "Break the assumptions"; see section 13.

1. Downgrade: a client hello without ML-KEM is rejected.
2. MITM: a server with the wrong signing key is rejected.
3. Replay: resending a captured encrypted frame is rejected.
4. Tamper: flipping one bit in a frame closes the session.
5. Classical-only break (explained, not executed): `SECURITY.md` shows why a recorded X25519
   handshake falls to Shor, and why the hybrid transcript does not.

## 5. Architecture

```
PostQuantumStudy/
  Cargo.toml            # workspace
  mcp/                  # pq-mcp: library + server binary
    src/channel/        #   handshake + AEAD record layer (transport independent)
    src/attacks.rs      #   the crack demos, driving the real channel code
    src/wallet.rs       #   ML-DSA-87 wallet (ported from test-quantum)
    src/envelope.rs     #   hybrid envelope (ported from test-quantum)
    src/store.rs        #   persistence in ~/.postquantumstudy
    src/server.rs       #   MCP handler (tools, resources, prompts, ...)
    src/main.rs         #   transports: stdio | http | pq (TCP + PQ channel)
  cli/                  # pq-cli: MCP client over stdio, HTTP and the PQ channel
  web/                  # pq-web: axum backend (MCP client) + Rust/WASM frontend
  docs/SPEC.md          # this file
  docs/WORKLOG.md       # dated notes: what was done, what failed, what was decided
  SECURITY.md           # threat model + assumptions table + crack demos
  README.md
```

One MCP handler is served on three transports:

| Transport | Command | Protection |
|-----------|---------|------------|
| stdio | `pq-mcp stdio` | none (local pipe, see A3) |
| Streamable HTTP ("rpc endpoint") | `pq-mcp http` | none beyond loopback bind, Host/Origin checks, optional bearer token. `make start` binds 0.0.0.0 instead, by the owner's choice, with no login (section 13) |
| PQ channel over TCP | `pq-mcp pq` | section 6: hybrid handshake + AEAD records |

MCP surface: the official Rust SDK (`rmcp`) provides the protocol, so the server answers
`initialize`, `ping`, tools, resources (list, templates, read, subscribe), prompts, completion,
logging, progress and pagination.

Tools:

- `pq_info`: algorithms, parameter sizes, protocol version
- `chain_note`: which layer 1 primitives are quantum-vulnerable and the PQ replacements
- `wallet_create`, `wallet_import`, `wallet_list`, `wallet_get`, `wallet_export_mnemonic`,
  `wallet_delete`: random ML-DSA-87 wallets, persisted
- `sign_message`, `verify_message` (aliases `pq_sign`, `pq_verify`)
- `envelope_seal`, `envelope_open`: hybrid encryption to a wallet
- `crack_run`: run a crack demo in-process against the real channel code

Persistence: `~/.postquantumstudy` (override with `--data-dir` or `PQSTUDY_HOME`), directory
mode 0700, files 0600, atomic writes.

## 6. Protocol

### 6.1 Handshake

```
Client -> Server: ClientHello
  version: u8 = 1
  suites:  [X25519+ML-KEM-768]          # classical-only suite is NOT offered
  x25519_pk_c: 32 B
  mlkem_pk_c:  1184 B
  client_nonce: 32 B

Server -> Client: ServerHello
  version: u8 = 1
  suite: chosen
  x25519_pk_s: 32 B
  mlkem_ct_s:  1088 B                   # encapsulated to mlkem_pk_c
  server_nonce: 32 B
  server_pk:  1984 B                    # Ed25519 32 || ML-DSA-65 1952 (added, see section 13)
  server_sig: Ed25519 sig || ML-DSA-65 sig
              over "pq-mcp/server/v1" || transcript_hash

transcript_hash = SHA3-256(ClientHello || ServerHello_without_sig)

ss_x  = X25519(sk_c, pk_s)
ss_pq = ML-KEM.Decaps(sk_c, mlkem_ct_s)

master = HKDF-SHA3-256(
  salt = client_nonce || server_nonce,
  ikm  = ss_pq || ss_x,
  info = "pq-mcp/v1" || transcript_hash)

c2s_key, s2c_key = HKDF-Expand(master, "c2s"), HKDF-Expand(master, "s2c")
```

Client auth: after ServerHello the client sends ClientFinish, the first encrypted record. It
is either empty (anonymous) or the client's hybrid public key and hybrid signature over
`"pq-mcp/client/v1" || transcript_hash`. The server checks the key's fingerprint against an
allowlist when one is configured.

Rules:

- Reject unknown version or suite.
- Reject if either signature half fails.
- Reject all-zero X25519 shared secret.
- Keys pinned out of band: the client holds the server's hybrid public key fingerprint
  (SHA3-256 of the encoded hybrid public key).

### 6.2 Record layer

```
frame = len: u32 BE || ciphertext || tag(16 B)      # len = bytes that follow
nonce = 4 zero bytes || seq: u64 BE                 # seq starts at 0, per direction
aad   = len || direction byte
```

- One JSON-RPC message per frame. Max frame 1 MiB.
- Any decrypt failure: send nothing, close the connection.
- The receiver's expected seq increases by exactly 1 per frame and is never transmitted, so a
  replayed, dropped or reordered frame fails authentication and closes the session.
- Rekey: new key = HKDF(old key, "rekey" || counter) after 2^20 messages per direction
  (threshold configurable so tests can cross it).

## 7. Rust requirements

- Stable Rust, edition 2021, workspace.
- Crates: ml-kem, ml-dsa, x25519-dalek, ed25519-dalek, sha3, hkdf, chacha20poly1305, zeroize,
  subtle, tokio, serde, serde_json, clap, thiserror.
- `#![forbid(unsafe_code)]` in every crate.
- Secret keys and session keys zeroized on drop. No `Debug` on secrets.
- No `unwrap()` / `expect()` on network input. Typed errors, never panics.
- Length checks before parsing any field.

## 8. Tests

Unit (handshake):

- handshake round trip gives equal keys on both sides
- wrong server key rejected (MITM)
- hello without PQ suite rejected (downgrade)
- tampered ServerHello signature rejected
- tampered transcript (changed nonce) rejected

Record layer:

- encrypt/decrypt round trip both directions
- one-bit flip fails and is reported as an error
- replayed frame rejected
- out-of-order frame rejected
- oversized frame rejected before allocation

MCP:

- initialize then tools/list then tools/call over the PQ channel
- unknown method returns JSON-RPC error -32601
- malformed JSON returns -32700, server keeps running or closes cleanly

Integration:

- start server on 127.0.0.1, run client, call each demo tool, print results
- same suite over stdio and HTTP; persistence survives a restart

Quality gates: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`.

## 9. Docs

- `README.md`: what it is, how to run server and client, a short sequence diagram, design
  choices (why hybrid, why bind transcript, why AND for signatures).
- `SECURITY.md`: threat model, the assumptions table from section 4, the crack demos, known
  limitations (toy, not audited, no formal proof).
- `docs/WORKLOG.md`: short dated notes of what was done, what failed, what was decided.

## 10. Commit plan (small, readable history)

1. docs: add SPEC.md with threat model and assumptions
2. chore: workspace skeleton, forbid unsafe
3. feat(channel): hybrid handshake
4. test(channel): mitm, downgrade, transcript tamper
5. feat(channel): aead record layer with sequence numbers
6. test(channel): replay, reorder, tamper, oversize
7. feat(server): mcp json-rpc over pq channel
8. feat(client): mcp client
9. feat: demo tools
10. docs: README, SECURITY, WORKLOG

## 11. One-day order of work

1. SPEC + SECURITY draft
2. Workspace + handshake
3. Record layer + tests
4. MCP server + client
5. Crack demos
6. Docs, cleanup, clean-clone check

If time runs short, cut demo tools and client auth first. Do not cut the assumptions table,
the downgrade/replay tests, or the docs.

## 12. Done when

- Clean clone: fmt, clippy, tests all pass.
- README shows one full run: handshake, tools/list, tools/call.
- SECURITY.md assumptions table matches the code.
- Can explain without notes: why hybrid KEM is safe if either part holds, why hybrid
  signatures must require both, why the transcript is bound into the KDF, why sequence numbers
  stop replay, and what is still missing for production.

## 13. Deviations from the original draft

- Layout: `./mcp ./cli ./web` instead of `crates/pq-channel`, `pq-mcp-server`,
  `pq-mcp-client`. The channel is the `pq_mcp::channel` module.
- MCP coverage is wider than "only the methods needed": the server uses the official `rmcp`
  SDK and also serves stdio and Streamable HTTP.
- The wallet code ported from `test-quantum` keeps its own parameters (ML-DSA-87,
  ML-KEM-1024, HKDF-SHA256, XChaCha20-Poly1305). The channel uses the parameters in section 6.
- Client auth is carried in the first encrypted record (ClientFinish), so the client's
  identity is not visible to a passive observer.
- A6: rekey is by message count only, not by time.
- ServerHello carries the server's hybrid public key (1984 bytes) and the transcript hash
  covers it; the client compares it with its pin before using it.
- Eight demos, not five: `reorder`, `canonical` (ABEL-001) and `oversize` (ABEL-004) were
  added. The web page is called "Break the assumptions".
- stdio does not answer -32700 to a line that is not JSON: the SDK skips the line. HTTP and
  the PQ channel do answer it.
- "No Debug on secrets" has one exception: the stored wallet record implements `Debug` by
  hand and prints `<redacted>` for the mnemonic.
- Transports are in `transports.rs` and the command line in `cli.rs`, not in `main.rs`.
- The server program is also built as `pqmcp`, with `install`, `uninstall` and `guide`.
- Wallets: one mnemonic gives many wallets by index; only 24-word mnemonics are accepted
  (12 to 21 words are refused).
- `verify_message` takes `wallet` (a saved wallet) in place of `public_key`.
- `make start` and `make mcp` bind 0.0.0.0 so the server can be tested from another machine
  (`BIND=127.0.0.1` keeps it local). The programs run directly still default to loopback.
  There is no login, on purpose: it is an internal research tool.
