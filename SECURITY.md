# Security

Study project. Not audited, no formal proof, not for real funds or real secrets.

## Threat model

Attacker can:

- read, modify, drop, replay and reorder any network bytes (active man in the middle)
- record traffic today and decrypt it later with a quantum computer (harvest now, decrypt later)
- try a downgrade: strip the post-quantum part and force classical only
- call MCP tools without authorization, or replay old tool calls

Attacker cannot:

- read process memory or the files in `~/.postquantumstudy`
- break SHA3, HKDF or ChaCha20

Assets: MCP tool inputs and outputs (wallet data, mnemonics on export, private prompts) and the
server's identity.

## What is protected, and what is not

| Transport | Command | In transit |
|-----------|---------|------------|
| PQ channel over TCP | `pq-mcp pq` | Hybrid handshake + AEAD records. The only quantum-safe transport here. |
| Streamable HTTP | `pq-mcp http` | **Plaintext.** `Host` and `Origin` checked, optional bearer token. Binds loopback when `pq-mcp` is run directly; binds every interface under `make start` and `make mcp`, with no login (see "The web test console"). Do not expose it to a network you do not trust. |
| stdio | `pq-mcp stdio` | **Plaintext** on a local pipe. See A3. |

The web UI's backend talks to the browser over plain HTTP as well: loopback
when `pq-web` is run directly, every interface under `make start`.

## Assumptions, and how each one cracks

| #   | Assumption in a normal MCP setup | Quantum status | What this code does | Where | Test |
|-----|----------------------------------|----------------|---------------------|-------|------|
| A1  | TLS 1.3 key exchange (X25519 / ECDHE) stays secret | Broken by Shor. Recorded traffic decrypts later. | Hybrid X25519 + ML-KEM-768; both secrets are HKDF input | `channel/handshake.rs` `derive_keys` | `round_trip_gives_equal_keys`, `keys_depend_on_both_shared_secrets`; crack demo `classical` (explained only) |
| A2  | Server certificate signature (ECDSA / RSA) proves identity | Broken by Shor. Attacker forges the server and sits in the middle. | Ed25519 + ML-DSA-65 over the transcript, valid only if both verify; client pins the key fingerprint | `channel/identity.rs` `verify`, `handshake.rs` `finish` | `each_half_is_required`, `wrong_server_key_rejected`, `real_key_with_attacker_signature_rejected`; demo `mitm` |
| A3  | stdio is safe because it is local | Holds only on a trusted host. Any process that can read the pipe sees plaintext. | Documented, not fixed. `pq_info` reports per session whether it is post-quantum. | `server.rs` `TransportKind` | selftest "pq_info reports how this session is protected" |
| A4  | AEAD is safe | Grover halves the exponent; 256-bit keys keep about 128 bits. Acceptable. | ChaCha20-Poly1305, 256-bit keys; length and direction are authenticated | `channel/record.rs` | `one_bit_flip_is_an_error`, `frame_from_the_other_direction_rejected`; demo `tamper` |
| A5  | SHA-256 / HKDF is safe | Weakened by Grover, fine at 256 bits | Channel uses SHA3-256 and HKDF-SHA3-256 | `handshake.rs` | handshake tests |
| A6  | A session key stays valid forever | Long sessions weaken an AEAD key | Key replaced with HKDF(old, "rekey" ‖ counter) every 2^20 messages per direction (a protocol constant, not negotiated). By count only, **not by time**. | `record.rs` `advance` | `rekey_replaces_the_key_and_stays_in_sync`, `channel_end_to_end_with_rekey` |
| A7  | Replayed messages are harmless | A protocol problem, not a quantum one: a replayed tool call repeats an action | Sequence number is the AEAD nonce and is never sent; a replayed, dropped or reordered frame fails the tag and the session closes | `record.rs` | `replayed_frame_rejected`, `out_of_order_and_dropped_frames_rejected`; demos `replay`, `reorder` |
| A8  | Negotiation cannot be downgraded | Attacker removes PQ from the hello | One suite, hybrid, no fallback. Both hellos are hashed; the hash is signed and is HKDF `info` | `handshake.rs` `server_respond`, `transcript_hash` | `hello_without_pq_suite_rejected`, `server_choosing_classical_suite_rejected`, `tampered_transcript_rejected`; demo `downgrade` |
| A9  | Any client may call any tool | MCP servers often have no auth | PQ channel: optional client signature checked against `--allow-client` fingerprints. All transports: `--allow-tool` allowlist. HTTP: optional bearer token. **Off by default.** | `channel/io.rs` `accept`, `server.rs` `tool_allowed` | `client_allowlist`, integration tests `allow_tool_*`, `allow_client_*`, `http_bearer_token` |
| A10 | Lattice problems (MLWE / MSIS) stay hard | Believed quantum-resistant, not proven | Hybrid in the channel (X25519 + ML-KEM-768, Ed25519 + ML-DSA-65) and in the envelope (secp256k1 + ML-KEM-1024): there a lattice break alone exposes nothing. **Wallet signatures are ML-DSA-87 alone: a lattice break would forge them** | `derive_keys`, `identity.rs` | `keys_depend_on_both_shared_secrets`, `each_half_is_required`, `envelope::tests::both_halves_are_required` |

## Crack demos

Each demo plays the attacker against the real handshake and record code. Run them with
`pq-cli crack` (through the `crack_run` tool, in-process server), `pq-cli crack --live -t pq`
(against a running `pq-mcp pq` listener; add `--auth` when it has an `--allow-client` list), or
the web console's "Break the assumptions" page.

| Demo | Attack | Expected observation |
|------|--------|----------------------|
| `downgrade` | Send a classical-only hello; send a hybrid hello with the ML-KEM key removed; answer a client with a ServerHello that picks the classical suite | No ServerHello, connection closed; client refuses. The genuine hello is answered (control) |
| `mitm` | Answer with the attacker's key; present the real key with the attacker's signature; relay the real ServerHello with one bit of the key share changed | Client refuses all three; the unmodified relay is accepted (control) |
| `replay` | Send a captured encrypted request twice | First gets a reply, second gets none and the session closes |
| `tamper` | After a genuine request is answered, flip one bit in the ciphertext, in the tag, or in the length prefix (so it announces a shorter, complete frame) | No reply, session closes |
| `reorder` | After a genuine request is answered (control), deliver frame 2, then frame 1 | No reply, session closes |
| `oversize` | The ABEL-004 class: announce a 4 GiB first message; inside a session announce 4 GiB, 1 MiB + 1, 0 and 15 bytes, and send 8 | Connection closes on the length prefix; nothing is allocated. A genuine request is answered (control) |
| `canonical` | The ABEL-001 class: send a hello where one value has a second byte form (ML-KEM coefficient + q, X25519 key with the top bit set or as 9 + p, suite list repeated or unsorted, one trailing byte); answer a client with a re-encoded ServerHello | Server sends no ServerHello; client refuses. The unmodified hello is answered (control) |
| `classical` | Harvest now, decrypt later | **Explained, not executed.** |

A demo reports `defended: true` only if every attempt was made and refused. Every executed
demo has a control step: the server must answer a genuine message, so a close or silence after
an attack is not mistaken for a refusal by a server that drops every connection. In `replay`,
`tamper` and `reorder` the genuine request is sent in the same session, before the attack. Negative controls check
that a demo can fail (tests in `mcp/src/attacks.rs`):

- `attacks::tests::demos_detect_an_undefended_server` runs `downgrade` against a stand-in
  that answers any hello.
- `attacks::tests::downgrade_is_not_defended_by_a_peer_that_closes_everything` runs it against
  a peer that closes every connection.
- `attacks::tests::record_demos_detect_a_server_that_checks_nothing` runs `replay`, `tamper`
  and `reorder` against a stand-in that completes the real handshake and then checks nothing.
- `attacks::tests::record_demos_need_a_session_the_server_keeps` runs them against a real
  server with an `--allow-client` list that drops the anonymous attacker after the handshake;
  with a listed key the same demos run and pass.

Each must report not defended. `mitm`, `canonical` and `oversize` have no such stand-in.

### Why a recorded classical handshake falls, and this one does not

A classical handshake puts two X25519 public keys on the wire. Shor's algorithm computes the
private key from either one, hence the shared secret, hence the traffic keys: every recorded
frame decrypts, years later, with no interaction.

Here the recording also holds an ML-KEM-768 public key and ciphertext, and the traffic keys are

    master = HKDF-SHA3-256(salt = nonces, ikm = ss_mlkem || ss_x25519, info = "pq-mcp/v1" || transcript_hash)

Shor gives `ss_x25519` only. Without `ss_mlkem` the HKDF input has 256 unknown bits, and
recovering it means solving Module-LWE, for which no efficient quantum algorithm is known. The
same construction covers the opposite failure: if ML-KEM is broken, `ss_x25519` is still unknown
to a classical attacker.

No quantum computer was used. This is an argument from Shor's algorithm and from the KDF
construction, which is why the demo is marked "not executed".

## Canonical encoding

Abelian ASA-2026-001 / ABEL-001 (critical, disclosed 12 Oct 2026): a RingCT spend was accepted
if its ring signature verified and its serial number, `Hash(serialize(key image))`, was new. The
decoder checked only lengths, not that each polynomial coefficient was in the centered range
±(q−1)/2. Verification reduces mod q, so a key image with one coefficient shifted by ±q verified
as the same value but serialized to different bytes, hence a different serial number. One coin
could be spent several times. The fix: range-check coefficients in the decoder, before hashing.

Rule: **every value this code decodes has exactly one accepted byte encoding, and the decoder
rejects everything else before the bytes are hashed, compared or stored.** Otherwise what the
cryptography verifies and what the bookkeeping identifies can disagree.

Audit of this code (10 Dec 2026), per decoder:

| Value | Bytes feed into | Aliases possible? | Result |
|-------|-----------------|-------------------|--------|
| X25519 public key (both hellos) | transcript hash | **Yes**: bit 255 is ignored, and p..2^255−1 alias 0..18 | **Was accepted. Fixed**: `x25519_is_canonical` |
| Ed25519 public key (in the hybrid key) | fingerprint (pin, allowlist) | **Yes**: y ≥ p, small-order points | **Was accepted. Fixed**: re-encode and compare, refuse weak keys |
| Ed25519 signature | — | **Yes** with lenient verify (R encoding) | **Fixed**: `verify_strict`. S ≥ L was already refused |
| ClientHello suite list | transcript hash | **Yes**: duplicates, any order | **Was accepted. Fixed**: must be strictly ascending |
| ML-KEM-768 / 1024 public key | transcript hash, envelope KDF | Yes in principle: a coefficient ≥ q (the ABEL-001 shape) | Already refused by the `ml-kem` crate (FIPS 203 modulus check). Test added |
| ML-KEM ciphertext | transcript hash | No: fixed length, compressed coefficients use every bit pattern | OK |
| ML-DSA-65 / 87 public key | fingerprint, wallet address | No: fixed length; t1 is 10 bits per coefficient, all in range | OK |
| ML-DSA signature | — | Yes in principle: hint padding and ordering | Already refused by the `ml-dsa` crate. Test added: every bit of the hint section |
| ServerHello, ClientFinish, hybrid key | transcript hash | Fixed layout | Trailing bytes refused; decode→encode is the identity (test) |
| Record frame | — | No | Replay protection is a counter, not a hash of the frame, so there is no cache to bypass by re-encoding (test) |
| Version, suite bytes | transcript hash | No: one byte, exact match | OK |
| JSON-RPC message in a PQ frame | handler | Yes: whitespace, key order, duplicate keys | Not used as an identity anywhere. Parsed once and re-serialized, so the handler sees one interpretation |
| BIP-39 mnemonic text | wallet identity | Yes: spacing | Identity is the derived address, not the text; a re-spaced phrase is refused as a duplicate (selftest) |
| secp256k1 key in the envelope | envelope KDF | Compressed only (33 bytes fixed); x ≥ p refused by `k256` | OK |

Tests: `mcp/src/channel/tests_canonical.rs`. The added checks run on public data only; no
secret-dependent branch was introduced.

## The web test console

`pq-web` is a local testing tool, not a hardened service.

- **`make start` listens on 0.0.0.0** (for testing from another machine)
  with no login and no token. Anyone who can reach ports 8080, 8787 or 8788
  can use every tool, including `wallet_export_mnemonic`, and 8080 and 8787
  are plaintext HTTP. Use it on a trusted network or over Tailscale, or run
  `make start BIND=127.0.0.1`. In this mode the web console's ABEL-003 check
  reports NOT DEFENDED, which is correct.
- Run directly, `pq-web` binds to loopback and refuses requests whose `Host` is not a
  loopback name (DNS rebinding) or whose `Origin` is another site (a foreign
  page calling the API). Tested in `web/tests/api.rs`.
- It has no login, on purpose: it is an internal research tool. Anyone who can
  reach the port can use every tool, including `wallet_export_mnemonic`: the
  mnemonic then crosses plaintext HTTP into the browser page. In the page,
  delete needs a second press and the exported mnemonic is masked, which
  guards against slips, not against people.
- It starts its own `pq-mcp serve`, whose HTTP listener has no bearer token
  unless `PQ_MCP_TOKEN` is set (the backend then presents the same token).
  Host and Origin are checked by the MCP server.
- The page's own self-test (`?autotest=1`) creates and deletes wallets. It
  runs only when the backend was started with `--autotest-report`, which
  `make web-autotest` does on a throwaway data directory.
- Browser to backend is plain HTTP. Only the backend-to-server hop can be
  post-quantum, when the `pq` transport is selected.
- All scripts come from its own origin (the WASM loader, `fx.js`, vendored
  three.js in two files, Motion); nothing is fetched from the network, fonts
  included (the system's own). Documents are
  rendered from Markdown with all text escaped and links shown as text
  (`md.rs`, with an injection test).
- Kept in `localStorage`: language and theme (`pq-web.*`), and
  the docs pages' language (`pq-arch.lang`). No secrets.
- `POST /api/autotest` writes a file and exists for the headless browser test.
  It answers 404 unless `pq-web` was started with `--autotest-report`.

## The other three findings of ASA-2026-001

The web console's "ASA-2026-001 edge cases" button (`POST /api/advisory`)
tries each against the running server. ABEL-001 is the section above.

| Finding | In Abelian | Here | Check |
|---|---|---|---|
| ABEL-002 | wallet creation printed root seed material | `wallet_create` returns public keys only; the mnemonic leaves through one tool with `confirm=true`; nothing secret is logged | creates a wallet, then searches every tool output, the log notifications sent to the client, and the server log for its mnemonic; `mcp/tests/secrets.rs` does the same with trace logging requested |
| ABEL-003 | RPC with no authentication and no bind restriction | listeners bind to loopback when the programs are run directly (not under `make start`, see below); HTTP refuses a foreign `Host` or `Origin` | binds checked, two foreign requests refused with 403; a request without a bearer token is refused with 401 when `PQ_MCP_TOKEN` is set, and without a token the step passes only if every listener is on loopback |
| ABEL-004 | oversized P2P message allocated before being checked | length checked against the limit before allocation, in the handshake and in records | the `oversize` demo |

Under `make start` (0.0.0.0) the bind check fails and the finding does
reproduce: the RPC is reachable from other machines without authentication.
Even on loopback, ABEL-003 is only partly answered: on loopback there is still no
authentication unless `--token` (HTTP) or `--allow-client` (PQ channel) is
set, so any local process can call every tool.

One real leak of the ABEL-002 kind was found here and fixed: with
`PQ_MCP_LOG=trace` the MCP library logged whole messages, so an exported or
imported mnemonic reached the log. A first fix pinned the library at info but
could be bypassed with a more specific setting (`rmcp::service=trace`); now
every setting aimed at the library is dropped before the pin is applied, and
the test tries four ways of asking.

Tools that use a private key or reveal a secret (`wallet_export_mnemonic`,
`sign_message`, `pq_sign`, `envelope_open`) are not annotated read-only, so an
MCP host that auto-runs read-only tools will ask first. The export's
`confirm=true` is an argument the caller supplies; it is a speed bump, not a
human confirmation.

## Keys in memory

Secrets are wiped when they go out of scope: traffic keys, the HKDF input and
master secret, the ML-KEM shared secret and encapsulation randomness, identity
seeds, wallet entropy, the BIP-39 seed, the ML-DSA
seed, envelope shared secrets and keys, mnemonics held in memory, and the
buffers used to read and write key files (`zeroize`). `ml-dsa`, `ml-kem`,
`k256` and the dalek key types wipe themselves on drop. No secret type has
`Debug`, except the stored wallet record, whose `Debug` prints `<redacted>`.

Limits: this is best effort. Rust may leave copies when a value moves, JSON
parsing copies strings, and a mnemonic returned by `wallet_export_mnemonic`
or passed to `wallet_import` lives in request and reply buffers that are not
wiped. Memory is not locked, so it can reach swap or a core dump.

## The chat command

`pq-cli chat` sends your messages, the tool list and every tool result to a
third-party model API (xAI, Anthropic, OpenAI or Meta) over classical TLS.
That hop is outside the post-quantum channel and outside this threat model:
anything a tool returns to the model can be recorded and read later.

- `wallet_export_mnemonic` and `wallet_import` are never offered to the model,
  and a call to them by name is refused.
- Every tool outside a short safe list (`pq_info`, `chain_note`,
  `wallet_list`, `wallet_get`, the verify tools, `crack_run`) needs a y/N from
  the user, unless `--yes`. Signing and opening an envelope are included:
  their results would go to the provider.
- A turn stops after 12 tool rounds.
- API keys are read from the environment and sent only to their own provider.
  Redirects are not followed: a reply that redirects elsewhere is an error,
  so neither the key nor the conversation is sent to the new address.

## Known limitations

- Toy. Not audited. No formal analysis of the handshake.
- Secrets at rest are plaintext JSON (mode 0600) in `~/.postquantumstudy`: wallet mnemonics and
  the channel identity seeds. Outside the threat model above, but real.
- Key shares are ephemeral, so stealing the server identity later does not decrypt recorded
  sessions. But a client's first connection without `--server-key` is trust on first use and
  can be intercepted.
- A6: rekey by message count only.
- A9: authorization is off unless configured.
- No session resumption, no 0-RTT, no certificate chain or revocation: one pinned key.
- The record layer does not hide message lengths or timing.
- The server signs with the deterministic variants of Ed25519 and ML-DSA; no fault-injection
  countermeasures.
- Dependencies `ml-dsa` 0.1 and `ml-kem` 0.3 are young crates.
- Wallet side (ported from test-quantum) uses different parameters from the channel: ML-DSA-87,
  ML-KEM-1024 + secp256k1, HKDF-SHA256, XChaCha20-Poly1305. Messages are signed raw, with no
  domain or chain binding: a signature is replayable wherever the same message is meaningful.
- The wallet address looks like an EVM address but is not a secp256k1 account. Funds sent to it
  are not recoverable.
- stdio: a line that is not JSON is ignored by the SDK rather than answered with -32700.
