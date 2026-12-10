# Worklog

Short notes on what was done, what failed and what was decided. 2026-12-10.

## Order of work

1. **Spec first.** The task arrived as notes ("MCP, post-quantum, crack security
   assumptions, technical specification"), then as a full spec. `docs/SPEC.md`
   is that spec with section 5 adapted to the requested layout (`mcp/ cli/ web/`)
   and a section 13 listing every deviation.
2. **Workspace, ported wallet.** `mcp/src/wallet.rs` and `envelope.rs` are copies
   from an earlier project (BIP-39 to ML-DSA-87, secp256k1 + ML-KEM-1024 envelope)
   with their tests. Added `Wallet::random()` and a file store.
3. **Channel**: handshake, then record layer, each with negative tests.
4. **MCP server** on `rmcp`, three transports sharing one handler.
5. **ABEL-001 audit** (below).
6. **CLI client**, self-test, end-to-end tests against the real binaries.
7. **Web** backend and Rust/WASM page; headless Chrome run.
8. Docs and gates.

## Decisions

- Channel lives as a module in the `mcp` crate, not a fourth folder.
- One suite only (0x11). No classical suite exists in the code, so downgrade has
  nothing to negotiate down to; the test offers 0x01 and expects refusal.
- Client auth is the first encrypted record instead of a third plaintext
  message, so the client's identity is not visible on the wire.
- Tool failures are `isError` results; unknown tool or bad arguments are -32602.
- The web backend is the MCP client. Signing happens on the MCP server; a
  mnemonic reaches the browser only when the user clicks Export.
- Dropped an early idea of extra "crypto lab" demos (nonce reuse, toy Shor) to
  keep to the spec's five. The classical break is explained, not simulated.

## What failed

- `hkdf` with `sha3` 0.12 does not compile (no `CoreProxy`). Used `hkdf` 0.12
  with `sha3` 0.10 under the name `sha3-kdf`; transcript hashing stays on 0.12.
- A server `--rekey-after` flag: the interval is not negotiated, so a server
  with a non-default value broke every default client. Removed the flag; the
  interval is a protocol constant (tests set it through `ChannelConfig`).
- Self-test over HTTP failed logging and subscription checks. Cause: in session
  mode `rmcp` sends those notifications on the standalone GET stream, not on the
  POST response. The client now opens that stream.
- stdio does not answer -32700 for a non-JSON line; `rmcp` skips it. HTTP
  answers 400 with -32700, and the PQ transport answers -32700 itself.
- Web backend hung on any tool that emitted a notification: the drain loop
  pushed items back into the queue it was reading. Found by the headless
  browser run, fixed, covered by `web/tests/api.rs`.
- Killing `pq-web` left its `pq-mcp serve` child running (found in review:
  four strays from test runs). The child now gets a pipe as stdin and
  `--exit-on-stdin-close`, so it stops when the parent dies for any reason;
  `pq-web` also handles SIGTERM. Regression test in `web/tests/api.rs`.
- Headless Chrome `--virtual-time-budget --dump-dom` never returned with the
  WASM page. The page now posts its autotest result to the backend, which
  accepts it only when started with `--autotest-report`.
- Clean-clone check failed 17 end-to-end tests: the test helper looked up the
  server binary before building it, which only works when an old build is
  lying around. Fixed; the gates now pass on a fresh clone.
- Commit plan: handshake and record layer landed in one commit instead of two.

## ABEL-001 audit (non-canonical encoding)

Rule: every decoded value has exactly one accepted byte form, checked at decode.
Audit was reported before any change.

| Place | Finding | Action |
|---|---|---|
| X25519 public key | top bit and values >= p alias other keys; both forms gave the same shared secret but a different transcript and fingerprint | fixed: reject non-canonical, plus existing zero-secret check |
| Ed25519 key and signature | non-strict verify accepts non-canonical R and small-order keys | fixed: `verify_strict`, reject weak or re-encoded keys at decode |
| ClientHello suite list | duplicates and any order accepted: many encodings of one offer | fixed: strictly ascending, no duplicates |
| ML-KEM-768 public key | crate already rejects coefficients >= q | test added (coefficient + q is refused) |
| ML-DSA-65 key and signature | crate decoding is strict (hint encoding) | tests added |
| Hello messages | fixed lengths, trailing bytes refused | tests added |
| Records | replay protection is a counter, not a hash of bytes, so re-encoding cannot bypass it | test added |
| Version and suite fields | single byte each, exact match | no change |

Constant-time handling was not touched: the new checks run on public values only.

## Verification run at the end

- `cargo fmt --check` (workspace and frontend): clean.
- `cargo clippy --workspace --all-targets -- -D warnings`, and the frontend for
  wasm32: clean.
- `cargo test --workspace`: 79 passed (59 unit in `mcp`, 1 in `cli`, 17
  end-to-end in `cli/tests`, 2 in `web/tests`).
- `pq-cli selftest`: 47 of 47 over stdio, HTTP and PQ.
- Web page in headless Chrome: 37 of 37 steps over all three transports.
- Fresh `git clone` into an empty directory: fmt, clippy and all 79 tests pass
  (same machine; the WASM frontend was not rebuilt there).
- Not done: a build on another machine or OS, any browser other than Chrome,
  any external review.
