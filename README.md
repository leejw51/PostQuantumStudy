# pq-mcp: a post-quantum MCP server in Rust

An MCP (Model Context Protocol) server whose remote transport is protected by a
hybrid post-quantum channel, with a wallet that signs with ML-DSA. It comes with
a CLI client, a web test console, and demos that attack the channel's security
assumptions.

Study project. Not audited. See [SECURITY.md](SECURITY.md) for what it does and
does not protect.

**Contents:** 1. [Quick start](#1-quick-start) · 2. [Install MCP](#2-install-mcp) · 3. [Project layout](#3-project-layout) · 4. [Commands](#4-commands) · 5. [Start, stop, and testing from another machine](#5-start-stop-and-testing-from-another-machine) · 6. [Web console](#6-web-console) · 7. [Wallet index](#7-wallet-index) · 8. [Chat](#8-chat) · 9. [Crack the assumptions](#9-crack-the-assumptions) · 10. [Best use case](#10-best-use-case) · 11. [Handshake](#11-handshake) · 12. [Design choices](#12-design-choices) · 13. [One full run](#13-one-full-run) · 14. [MCP coverage](#14-mcp-coverage) · 15. [Checklist](#15-checklist) · 16. [Limitations](#16-limitations)

## 1. Quick start

**1. Start**

```sh
make start
```

Web console: http://127.0.0.1:8080 · MCP server: http://127.0.0.1:8787/mcp

**2. Connect** Claude Code

```sh
claude mcp add --transport http pqmcp-web http://127.0.0.1:8787/mcp
```

Start `claude`, type `/mcp` to check, then ask:

```
> Create a post-quantum wallet called alice and show me its address.
> Sign the message "I approve transfer 42" with alice.
> Verify that signature against the message and alice's public key.
```

`verify_message` takes the signer either as `public_key` (hex) or as `wallet`,
the name of a saved wallet, whose key and address are then used. Not both.

**3. Stop**

```sh
make stop
```

First time only: `rustup target add wasm32-unknown-unknown` and
`cargo install trunk`. `make start` listens on every interface with no login
and prints the Tailscale addresses; `make start BIND=127.0.0.1` keeps it local.

## 2. Install MCP

Quick start connects Claude Code to a running server. This installs the
server as a local program instead, so nothing needs to be running: Claude
Code starts it when it needs it.

**1. Get the source and install**

```sh
git clone https://github.com/leejw51/PostQuantumStudy.git
cd PostQuantumStudy
make install
```

`make install` builds `pqmcp`, copies it to `~/.postquantumstudy/bin/pqmcp`,
registers it with Claude Code, and prints sample prompts. It needs Rust
(stable) and Claude Code; it does not need `trunk`.

**2. Check**

```sh
claude mcp list        # pqmcp: ... stdio - ✔ Connected
```

Or start `claude` and type `/mcp`.

**3. Use**

```
> Create a post-quantum wallet called alice and show me its address.
> Create the second wallet of alice's mnemonic (wallet index 1) and call it alice-2.
> Sign the message "I approve transfer 42" with alice-2.
> Verify that signature against the message and alice-2's public key and address.
> Seal the text "meet at noon" for alice-2 with context "notes", then open it.
> Run every demo of the channel self-test and tell me which security assumption each one tests.
```

**4. Remove**

```sh
make uninstall         # unregisters and deletes the copy; wallets are kept
                       # (add the same SCOPE= you installed with)
```

Options and other hosts:

| | |
|---|---|
| All your projects, not only this folder | `make install SCOPE=user` |
| Share with a team through `.mcp.json` | `make install SCOPE=project` |
| See what it would do, change nothing | `pqmcp install --print` |
| The sample prompts again | `pqmcp guide` |
| Every command | `pqmcp help` |
| By hand | `cargo build --release -p pq-mcp --bin pqmcp`, then `claude mcp add pqmcp -- /full/path/to/target/release/pqmcp stdio` |
| Another MCP host | register the command `pqmcp stdio`, or the URL `http://127.0.0.1:8787/mcp` from `make start` |

Claude Code reaches the installed server over a local pipe, which is
plaintext. What Claude reads from a tool goes to the model provider, so do
not ask it to export a mnemonic you care about.

## 3. Project layout

| Folder | What | Binary |
|---|---|---|
| `mcp/` | MCP server, hybrid channel, wallet, attack demos | `pq-mcp` |
| `cli/` | MCP client for all three transports, self-test | `pq-cli` |
| `web/` | axum backend + Rust/WASM page for testing the server | `pq-web` |
| `docs/` | [SPEC.md](docs/SPEC.md) (written first), [WORKLOG.md](docs/WORKLOG.md), [architecture.html](docs/architecture.html) (interactive map and logic flows; open it in a browser; English, Korean, Cantonese), [post-quantum.html](docs/post-quantum.html) (why lattices resist a quantum computer, with a toy LWE and KEM you can change) | |

Wallets and identities are stored in `~/.postquantumstudy` (override with
`--data-dir` or `$PQSTUDY_HOME`).

## 4. Commands

```sh
make build          # build the workspace: server, CLI and web backend (not the WASM page)
make check          # secrets check, fmt, clippy -D warnings, all tests
make demo           # one full run over stdio
make crack          # attack demos
make selftest       # 47-point MCP conformance checklist
make start          # MCP server + web backend in the background, on 0.0.0.0 (needs trunk)
make stop           # stop everything make start started
make end            # same as make stop
make status         # is it running?
make mcp            # the MCP server alone, in the foreground: HTTP on :8787/mcp,
                    # PQ channel on :8788, on 0.0.0.0 with a printed warning
make serve          # same as make mcp
make web            # web console in the foreground, loopback only, no Supervisor
                    # (its MCP server gets random ports)
make install        # install pqmcp into Claude Code (section 2)
make uninstall      # remove it again
make cli            # chat with a model that calls the MCP tools (section 8)
make test           # unit and integration tests only: no API key, no tokens
make testgrok       # one-off: a real model (Grok, XAI_API_KEY) drives the MCP tools
make testclaude     # the same with Claude (ANTHROPIC_API_KEY or MYANTHROPIC_API_KEY)
make testanthropic  # same as make testclaude
make testai         # the same with another provider: PROVIDER=muse|anthropic|openai|xai
make web-autotest   # drive the real page in headless Chrome
make assets         # regenerate the page's images (needs XAI_API_KEY)
make hooks          # install the git pre-commit hook that refuses API keys
```

A second `make start` while it is running stops the old one first and starts
again, so the current settings and newly built programs take effect. `make
start`, `make mcp` and `make serve` take `BIND=127.0.0.1` to stay on this
machine.

Client against a running server over the post-quantum channel:

```sh
pq-mcp serve                      # prints: pq listening on ADDR fingerprint HEX
pq-cli -t pq --addr 127.0.0.1:8788 --server-key HEX demo
pq-cli -t pq --addr 127.0.0.1:8788 --server-key HEX crack --live
pq-cli -t pq --addr 127.0.0.1:8788 --server-key HEX --auth crack --live   # server with --allow-client
pq-cli -t http --url http://127.0.0.1:8787/mcp tools
pq-cli call sign_message wallet=alice message=hi      # stdio, spawns pq-mcp
```

`pqmcp` and `pq-mcp` are the same program under two names. The programs are
in `target/debug/` after `make build` (`pq-cli`, `pq-mcp`, `pqmcp`, `pq-web`);
the installed copy is `~/.postquantumstudy/bin/pqmcp`. `make help` lists every
command and the variables (`BIND`, the three ports, `EXTRA_HOSTS`, `SCOPE`,
`ARGS`, `CHROME`).

Needed: a recent stable Rust; for the web page also the `wasm32-unknown-unknown`
target and `trunk`; for `make start` Python 3 (Supervisor is installed into
`.run/venv` on first use, which needs the network once); for
`make web-autotest` Chrome. `make hooks` installs a pre-commit check that
refuses API keys; `make check` runs the same check on every tracked file.

## 5. Start, stop, and testing from another machine

`make start` runs one supervised program (Python Supervisor, installed on
first use into `.run/venv`): the Rust web backend, which runs the MCP server
as its child. `make stop` stops both.

| What | Address |
|---|---|
| Web console | http://127.0.0.1:8080 |
| MCP server (HTTP) | http://127.0.0.1:8787/mcp |
| MCP server (PQ channel) | 127.0.0.1:8788 |

It listens on `0.0.0.0` so you can test from another machine, and it prints
the same three addresses for this machine's Tailscale IP and name. The
server checks the `Host` header against loopback and those Tailscale names,
which stops a web page from reaching it by DNS rebinding. It is not access
control: a client chooses its own `Host` header, and the PQ port has no such
check at all. For a LAN address add it: `make start EXTRA_HOSTS=192.168.1.20`.
**There is no login.** Anyone who can reach the ports can use every tool,
including mnemonic export, and HTTP is plaintext (Tailscale encrypts it; an
open network does not). Local only: `make start BIND=127.0.0.1`.

The console's **Connect Claude Code** page gives the one command to paste
(`claude mcp add --transport http pqmcp-web http://HOST:8787/mcp`) and sample
prompts with copy buttons.

## 6. Web console

`make start`, then http://127.0.0.1:8080. Twelve pages: overview, connect
Claude Code, wallets, sign and verify, hybrid envelope, break the
assumptions, best use case, why quantum-safe, architecture and structure,
spec and docs, MCP inspector, self-test.

- **Break the assumptions** runs each attack demo, live against the running PQ
  listener or through the `crack_run` tool, and plays it back step by step in
  a 3D view (client, server, attacker, the two-strand hybrid channel).
- **ASA-2026-001 edge cases** (same page): one button tries all four findings
  of Abelian's advisory against the running server: non-canonical encodings
  (ABEL-001), secrets in output or logs (ABEL-002), RPC reachable without
  being local (ABEL-003), oversized messages (ABEL-004).
- **Spec & docs** shows, from the server's own resources: the threat model and
  the ten-assumption table, the handshake and record layer spec with the test
  list, the commit plan and one-day order, and the worklog.
- **Languages:** English, Korean, Cantonese. Order of choice: `?lang=` in the
  URL, the saved choice (`localStorage`, key `pq-web.lang`), the browser's
  languages, then English. `zh-HK`, `zh-MO` and `yue` map to Cantonese.
  Text the server produces (demo steps, tool output, the documents) stays
  English. The Korean and Cantonese text was not reviewed by a native speaker.
- **Layout:** on an iPad or a desktop, a toolbar (transport, wallet,
  language, menu layout, light/dark) and the menu, either at the side or
  along the top: the toolbar button switches it and the choice is kept
  (`pq-web.layout`). On a phone, in either orientation, a top bar
  and a tab bar (Quick Start, Wallets, Attack, Learn, More); "More" and the
  settings button open sheets that slide up. Every touch target is at least
  44 px, fields use 16 px text so Safari does not zoom, and the page fills the
  notch and home-bar areas. The theme is saved in `localStorage`
  (`pq-web.theme`), like the language.
- **Built with** Leptos 0.8 (Rust → WebAssembly, `web/frontend/src`) and
  Tailwind CSS 4 (`web/frontend/style/input.css`, compiled by trunk; the
  version is pinned in `Trunk.toml`).
- **Motion:** `web/frontend/fx.js`, with vendored three.js 0.187 and Motion 15
  (`web/frontend/vendor`, licenses included, no network requests). Behind the
  page, a three.js particle lattice that breathes, drifts toward the pointer
  and sends a ripple out on every page change. On the attack page, client and
  server are joined by two strands of flowing particles; each attempt is a
  packet with a trail, and a refusal raises a hexagonal shield and shatters
  the packet. Results throw sparks (green on success, red shards on a
  refusal), signatures and envelopes resolve out of random hex, numbers count
  up, and pages, sheets, the tab highlight and pressed buttons move on damped
  springs. Anything that waits shows progress: a hairline bar at the top, a
  capsule that says what is being computed (with a ring, a timer, and then
  the result), a fill in the pressed button and a light scanning its card.
  With reduced motion set (or `?still=1`), or without WebGL, the page shows
  still images and nothing moves.
- **Images** in `web/frontend/assets` were generated with xAI
  (`grok-imagine-image`); each has its prompt next to it. `make assets`
  regenerates them.
- Deep links: `?page=crack`, `?run=replay`, `?doc=spec:6`, `?still=1` (no motion).

## 7. Wallet index

One mnemonic gives many wallets. `wallet_create` with `from` (an existing
wallet) makes the next wallet of that wallet's mnemonic: the first call gives
the second wallet, index 1. `wallet_import` takes `index` too. Index 0 has
the keys a mnemonic had before indexes existed; any other index hashes the
seed with the index first (SHA3-512, own domain), so wallets do not reveal
each other. The console's envelope test can seal to the second wallet and
open with it.

Only 24-word BIP-39 mnemonics are accepted. A phrase of 12 to 21 words is
refused: it carries 128 to 224 bits, too little entropy for an ML-DSA-87 key.

## 8. Chat

`make cli` (or `pq-cli chat`) lets a model call the MCP tools. It uses the
first key it finds in the environment:

| Variable | Provider | Default model |
|---|---|---|
| `XAI_API_KEY` | xAI (Grok) | `grok-4.7` |
| `ANTHROPIC_API_KEY`, or `MYANTHROPIC_API_KEY` | Anthropic (Claude) | `claude-opus-5-5` |
| `OPENAI_API_KEY` | OpenAI | `gpt-5.5` |
| `MUSE_API_KEY` | Meta Model API (Muse) | `muse-spark-1.3` |

```sh
make cli                                         # interactive
make cli ARGS="-p muse 'create a wallet and sign hello'"   # one message
```

Pick with `-p NAME` and `-m MODEL`, or `/provider` and `/model` inside the chat.

What leaves the machine: your messages and every tool result go to the chosen
provider over ordinary (classical) TLS. That hop is not post-quantum. So:
`wallet_export_mnemonic` and `wallet_import` are never offered to the model,
and every tool that is not on a short safe list asks for a y/N first (`--yes`
skips the question; with no terminal the answer is no). The safe list is
`pq_info`, `chain_note`, `wallet_list`, `wallet_get`, the two verify tools and
`crack_run`: creating, deleting, signing, sealing and opening all ask, because
their results go to the provider.

`make testgrok` runs a fixed six-step scenario with a real model (two wallets
from one mnemonic, sign and verify, envelope, declined signing, no mnemonic,
channel self-test) and judges each step from the tool calls and the wallet
files, not from what the model says. It costs API tokens, so it is not part of
`make test` or `make check`. Another provider: `make testai PROVIDER=muse`.

Some providers refuse a request that says "crack" or "attack": xAI answered
403 to "Run all the crack demos". "Run every demo of the channel self-test"
works, and the model still picks `crack_run`.

Tested live with xAI (`grok-4.7`), Meta (`muse-spark-1.3`) and Anthropic
(`claude-opus-5-5`): each passes the six-step scenario of `make testgrok`.
OpenAI was not run (the account had no credits).

Found only with a real model: Claude's reply was cut off at the output limit
when it had to repeat a 2,592-byte public key and a 4,627-byte signature in
one `verify_message` call. So `verify_message` also takes `wallet` in place
of `public_key` (a saved wallet's key and address are used), and the limit is
32,000 tokens.

## 9. Crack the assumptions

`pq-cli crack`, the `crack_run` tool, or the "Break the assumptions" page of the web
console. Each demo plays the attacker against the real code:

| Demo | Assumption | Result |
|---|---|---|
| downgrade | A8, A1 | hello without ML-KEM is refused |
| mitm | A2, A8 | wrong key, wrong signer, or edited hello is refused |
| replay | A7 | resent frame closes the session |
| tamper | A4 | one flipped bit closes the session |
| reorder | A7 | frames delivered out of order close the session |
| oversize | none of A1 to A10: availability | a frame announced as 4 GiB, one byte over 1 MiB, or shorter than its tag closes the session before any allocation (ABEL-004) |
| canonical | A8, A10 | second encodings of one value (ML-KEM coefficient + q, X25519 high bit or 9 + p, repeated or unsorted suites, trailing byte) are refused |
| classical | A1, A10 | explained only: no quantum computer was used |

A green result is not vacuous. Each demo has a control step in which the
server must answer a genuine message, so a server that simply drops the attacker (for
example one with `--allow-client`, unless you pass `--auth`) is reported as
NOT DEFENDED, not as a defence. Tests run `downgrade` against a stand-in
that answers any hello and against one that closes every connection, and
`replay`, `tamper` and `reorder` against a stand-in that completes the
handshake and then checks nothing and against an allowlisted server; each
must report NOT DEFENDED. A demo that runs fewer steps than designed is not
defended either. `mitm`, `canonical` and `oversize` have no such stand-in.

## 10. Best use case

An AI agent that calls tools on a remote MCP server, where the traffic has a
long life: (1) tool inputs and outputs recorded today must not be readable once
X25519 falls (harvest now, decrypt later), so use the `pq` transport; (2) what
the agent signs today ("approved transfer 42") must still be attributable in ten
years, so sign with ML-DSA instead of ECDSA. The web console's "Best use case"
page runs this scenario step by step.

## 11. Handshake

```
Client                                             Server
  | ClientHello: suites[0x11], x25519 pk,             |
  |   ML-KEM-768 pk, nonce                            |
  |-------------------------------------------------->|
  |                                                   | encapsulate to ML-KEM pk
  | ServerHello: x25519 pk, ML-KEM ct, nonce,         | sign transcript with
  |   server key, Ed25519 sig || ML-DSA-65 sig        | Ed25519 AND ML-DSA-65
  |<--------------------------------------------------|
  | check pinned key, both signatures                 |
  | master = HKDF-SHA3-256(ikm = ss_pq || ss_x,       |
  |    salt = nonces,                                 |
  |    info = "pq-mcp/v1" || transcript hash)         |
  |== ChaCha20-Poly1305 records, seq in the nonce ====|
  | [optional] client signature in the first record   |
  | JSON-RPC (MCP), one message per record            |
```

## 12. Design choices

- **Hybrid key agreement.** The session key is derived from both the X25519 and
  the ML-KEM secret. An attacker must break both: Shor against X25519 is not
  enough, and neither is a future break of the newer lattice scheme.
- **Signatures need both halves (AND).** For authentication the weaker scheme
  decides. If either signature alone were accepted, forging the breakable one
  would be enough, so the hybrid would be as weak as its weakest part.
- **Transcript bound into signature and KDF.** Every hello byte is hashed,
  signed by the server and mixed into the keys. Removing the post-quantum suite
  or changing a key share in transit yields a bad signature or different keys.
  There is also no classical-only suite to downgrade to.
- **Sequence number in the nonce, never on the wire.** A replayed or reordered
  record is decrypted with the wrong nonce, fails the tag, and closes the session.
- **One byte encoding per value.** After Abelian's ABEL-001: decoders reject
  non-canonical keys, suite lists and trailing bytes before anything is hashed.
  See "Canonical encoding" in SECURITY.md.
- **Maintained crates only** (`ml-kem`, `ml-dsa`, dalek, RustCrypto), no
  hand-written lattice code, `#![forbid(unsafe_code)]` everywhere.

## 13. One full run

Handshake, `tools/list`, `tools/call`, over the post-quantum channel (unedited):

```
$ pq-cli -t pq --addr 127.0.0.1:18788 --server-key e1c72eaa1b7f52fc12cf44b8be1c0d33fecebe60eb7a822961dc9aa4a584f147 demo
== connected over pq ==
post-quantum handshake ok: X25519+ML-KEM-768, server key e1c72eaa1b7f52fc12cf44b8be1c0d33fecebe60eb7a822961dc9aa4a584f147
server: pq-mcp 0.1.0 (MCP 2025-11-25)
session protection: X25519+ML-KEM-768 key agreement, Ed25519+ML-DSA-65 server signature, ChaCha20-Poly1305 records

== tools/list: 15 tools ==
  pq_info                  Algorithms and parameters
  chain_note               Layer 1 and quantum computers
  wallet_create            Create a random wallet
  wallet_import            Import a wallet
  wallet_list              List wallets
  wallet_get               Show a wallet
  wallet_export_mnemonic   Export a mnemonic (secret)
  wallet_delete            Delete a wallet
  sign_message             Sign a message
  verify_message           Verify a signature
  pq_sign                  Sign a message (alias)
  pq_verify                Verify a signature (alias)
  envelope_seal            Encrypt to a wallet
  envelope_open            Decrypt with a wallet
  crack_run                Crack a security assumption

== tools/call wallet_create ==
address    : 0x8bA9aE5d74d38552DBEB34F1660ced4ECA08d5F5  (label wallet-1)
public key : 7696baa7e44ea5558d03caf8...7fc39dad (2592 bytes)

== tools/call sign_message ==
message    : "Hello, post-quantum world!"
signature  : 3904f73bbc18bef1225db572...2a31363f (4627 bytes)

== tools/call verify_message ==
genuine message  : valid = true
tampered message : valid = false (expected false)

demo wallet deleted
```

## 14. MCP coverage

Built on the official Rust SDK (`rmcp`). Transports: stdio, Streamable HTTP
(sessions and the stateless 2026-07-28 mode), and the PQ channel. Features:
tools (15, with output schemas and annotations), resources and templates,
subscriptions, prompts, completion, logging, progress, pagination, ping.
`verify_message` and its alias `pq_verify` accept `wallet` (a saved wallet)
in place of `public_key`.
Not implemented: sampling, elicitation, roots (server-to-client requests this
server has no use for), and OAuth; HTTP has an optional static bearer token.

## 15. Checklist

| Question | Answer | Where it is checked |
|---|---|---|
| Standard algorithms from maintained crates? | ML-KEM-768/1024 (`ml-kem` 0.3), ML-DSA-65/87 (`ml-dsa` 0.1), X25519, Ed25519, ChaCha20-Poly1305, SHA-3, HKDF: all RustCrypto or dalek crates. Nothing hand-written. The two lattice crates are young and have had no independent audit that we know of. | `mcp/Cargo.toml` |
| Secret keys out of logs and tool output? | Yes. Only `wallet_export_mnemonic` with `confirm=true` returns a secret. `Debug` on a stored wallet prints `<redacted>`. The MCP library is held at log level info, because below that it logs whole messages. | `mcp/tests/secrets.rs` (trace logging requested, every tool output and the log searched), store unit tests, the ABEL-002 check in the web console |
| Keys wiped from memory after use? | Yes, as far as the language allows: session keys, shared secrets, seeds, mnemonics and file buffers are `Zeroizing`; key types wipe themselves on drop. Not covered: copies the allocator, the JSON layer or the OS made, and an exported mnemonic once it is in a reply. | `handshake.rs`, `record.rs`, `identity.rs`, `wallet.rs`, `envelope.rs`, `store.rs` |
| Tests and README? | 170 workspace tests, 10 frontend tests, a 47-point MCP self-test, an 88-check browser test of the web console. Known-answer vectors pin the wallet and envelope derivations. This file. | `make check`, `make web-autotest` |

## 16. Limitations

- Only the `pq` transport is quantum-safe in transit. stdio and HTTP are plaintext.
- Wallet mnemonics and the server identity are unencrypted files (mode 0600).
- `make start` listens on every interface and there is no login, on purpose
  (internal research tool). `BIND=127.0.0.1` keeps it local.
- Only 24-word mnemonics can be imported.
- The wallet address looks like an EVM address but is a hash of an ML-DSA-87
  key. It cannot sign chain transactions; funds sent to it are lost.
- Rekeying is by message count only; no time-based rekey, no session resumption.
- Server keys are pinned by fingerprint; there is no PKI or key rotation.
- No formal proof, no audit, no side-channel review beyond what the crates give.
