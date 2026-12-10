//! "Crack the security assumptions" demos (docs/SPEC.md section 4).
//!
//! Each demo plays the attacker against the real handshake and record code,
//! either against a live `pq-mcp pq` server over TCP or against an in-process
//! server built from the same `channel::accept`. Nothing is mocked: a demo
//! reports `defended: true` only when the attack was actually attempted and
//! actually refused.

use std::{sync::Arc, time::Duration};

use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::channel::{
    self,
    handshake::{server_respond, ClientHandshake, ClientHello, ServerHello},
    io::{read_msg, write_msg},
    ChannelConfig, ChannelError, ClientPolicy, Identity, ServerPin, MAX_FRAME,
    SUITE_X25519_MLKEM768, SUITE_X25519_ONLY,
};

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
type BoxStream = Box<dyn Stream>;

/// What the attacker is pointed at.
pub enum Target {
    /// A throwaway in-process server (echoes every message).
    InProcess(Arc<Identity>),
    /// A running `pq-mcp pq` server.
    Tcp { addr: String, fingerprint: [u8; 32] },
}

impl Target {
    pub fn in_process() -> Result<Self, ChannelError> {
        Ok(Target::InProcess(Arc::new(Identity::generate()?)))
    }

    pub fn describe(&self) -> String {
        match self {
            Target::InProcess(_) => "in-process server (same channel code)".into(),
            Target::Tcp { addr, .. } => format!("live server at {addr}"),
        }
    }

    fn fingerprint(&self) -> [u8; 32] {
        match self {
            Target::InProcess(id) => id.public().fingerprint(),
            Target::Tcp { fingerprint, .. } => *fingerprint,
        }
    }

    fn pin(&self) -> ServerPin {
        ServerPin::Fingerprint(self.fingerprint())
    }

    async fn dial(&self) -> Result<BoxStream, ChannelError> {
        match self {
            Target::InProcess(identity) => {
                let (a, b) = tokio::io::duplex(1 << 16);
                let identity = identity.clone();
                tokio::spawn(async move {
                    let accepted =
                        channel::accept(b, &identity, &ClientPolicy::AllowAny, Default::default())
                            .await;
                    if let Ok((mut r, mut w, _)) = accepted {
                        // Echo until the first error, then drop: closing the
                        // stream is the only reaction to a bad frame.
                        while let Ok(Some(msg)) = r.recv().await {
                            if w.send(&msg).await.is_err() {
                                break;
                            }
                        }
                    }
                });
                Ok(Box::new(a))
            }
            Target::Tcp { addr, .. } => Ok(Box::new(
                tokio::time::timeout(TIMEOUT, tokio::net::TcpStream::connect(addr))
                    .await
                    .map_err(|_| ChannelError::Io("connect timed out".into()))??,
            )),
        }
    }
}

const TIMEOUT: Duration = Duration::from_secs(5);

/// A message every target answers: an MCP `initialize` request.
const PROBE: &[u8] = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"pq-attacker","version":"0.1.0"}}}"#;

/// Outcome of one demo.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub id: &'static str,
    /// Rows of the assumptions table this demo is about.
    pub assumptions: &'static [&'static str],
    pub title: &'static str,
    pub attack: &'static str,
    /// False for the one demo that is an explanation, not an experiment.
    pub executed: bool,
    /// True if every attempt was refused. Meaningless when `executed` is false.
    pub defended: bool,
    pub target: String,
    pub steps: Vec<Step>,
    pub lesson: &'static str,
    pub elapsed_ms: u128,
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub attempt: String,
    pub observed: String,
    /// Did the system refuse this attempt (or, for a control step, behave correctly)?
    pub ok: bool,
}

fn step(attempt: impl Into<String>, observed: impl Into<String>, ok: bool) -> Step {
    Step {
        attempt: attempt.into(),
        observed: observed.into(),
        ok,
    }
}

pub const DEMOS: &[&str] = &[
    "downgrade",
    "mitm",
    "replay",
    "tamper",
    "reorder",
    "canonical",
    "oversize",
    "classical",
];

/// Run one demo by id.
pub async fn run(id: &str, target: &Target) -> Result<Report, String> {
    let started = std::time::Instant::now();
    let mut report = match id {
        "downgrade" => downgrade(target).await,
        "mitm" => mitm(target).await,
        "replay" => replay(target).await,
        "tamper" => tamper(target).await,
        "reorder" => reorder(target).await,
        "canonical" => canonical(target).await,
        "oversize" => oversize(target).await,
        "classical" => classical(),
        other => return Err(format!("unknown demo {other:?}; choose one of {DEMOS:?}")),
    };
    report.target = target.describe();
    report.defended = report.executed && report.steps.iter().all(|s| s.ok);
    report.elapsed_ms = started.elapsed().as_millis();
    Ok(report)
}

/// Run every demo.
pub async fn run_all(target: &Target) -> Vec<Report> {
    let mut out = Vec::new();
    for id in DEMOS {
        if let Ok(r) = run(id, target).await {
            out.push(r);
        }
    }
    out
}

fn blank(
    id: &'static str,
    assumptions: &'static [&'static str],
    title: &'static str,
    attack: &'static str,
    lesson: &'static str,
) -> Report {
    Report {
        id,
        assumptions,
        title,
        attack,
        executed: true,
        defended: false,
        target: String::new(),
        steps: Vec::new(),
        lesson,
        elapsed_ms: 0,
    }
}

/// Send a raw hello and report whether the server answered it.
async fn hello_is_refused(target: &Target, hello: &[u8], what: &str) -> Step {
    let attempt = format!("send {what}");
    let mut stream = match target.dial().await {
        Ok(s) => s,
        Err(e) => return step(attempt, format!("could not connect: {e}"), false),
    };
    if let Err(e) = write_msg(&mut stream, hello).await {
        return step(attempt, format!("could not send: {e}"), false);
    }
    match tokio::time::timeout(TIMEOUT, read_msg(&mut stream)).await {
        Ok(Ok(reply)) => step(
            attempt,
            format!("server ANSWERED with a {}-byte ServerHello", reply.len()),
            false,
        ),
        Ok(Err(e)) => step(
            attempt,
            format!("no ServerHello, connection closed ({e})"),
            true,
        ),
        Err(_) => step(attempt, "no answer within 5 s, connection left open", false),
    }
}

async fn downgrade(target: &Target) -> Report {
    let mut r = blank(
        "downgrade",
        &["A8", "A1"],
        "Downgrade to classical-only key exchange",
        "Strip ML-KEM from the hello so the session key depends on X25519 alone, which a quantum computer breaks.",
        "There is one suite and it is hybrid. A hello without it is refused, not negotiated down; and because both hellos are signed and fed into the KDF, an edit in transit cannot go unnoticed either.",
    );
    let genuine = match ClientHandshake::start() {
        Ok(hs) => hs,
        Err(e) => {
            r.steps.push(step("generate a hello", e.to_string(), false));
            return r;
        }
    };
    let Ok(base) = ClientHello::decode(genuine.hello_bytes()) else {
        return r;
    };

    let mut classical = base.clone();
    classical.suites = vec![SUITE_X25519_ONLY];
    classical.mlkem_pk.clear();
    r.steps.push(
        hello_is_refused(
            target,
            &classical.encode(),
            "a classical-only ClientHello (suite 0x01, no ML-KEM key)",
        )
        .await,
    );

    let mut no_key = base.clone();
    no_key.mlkem_pk.clear();
    r.steps.push(
        hello_is_refused(
            target,
            &no_key.encode(),
            "a ClientHello naming the hybrid suite but with the ML-KEM key removed",
        )
        .await,
    );

    // Client side: a (forged) ServerHello that picks the classical suite.
    if let Ok(rogue) = Identity::generate() {
        if let Ok((sh, _)) = server_respond(genuine.hello_bytes(), &rogue) {
            if let Ok(mut sh) = ServerHello::decode(&sh) {
                sh.suite = SUITE_X25519_ONLY;
                let res = genuine.finish(&sh.encode(), &ServerPin::TrustOnFirstUse);
                r.steps.push(match res {
                    Err(e) => step(
                        "answer the client with a ServerHello that picks suite 0x01",
                        format!("client refused: {e}"),
                        matches!(e, ChannelError::Downgrade { .. }),
                    ),
                    Ok(_) => step(
                        "answer the client with a ServerHello that picks suite 0x01",
                        "client ACCEPTED the classical suite",
                        false,
                    ),
                });
            }
        }
    }
    r
}

/// Fetch a genuine ServerHello from the target for a fresh client handshake.
async fn genuine_exchange(target: &Target) -> Result<(ClientHandshake, Vec<u8>), ChannelError> {
    let hs = ClientHandshake::start()?;
    let mut stream = target.dial().await?;
    write_msg(&mut stream, hs.hello_bytes()).await?;
    let sh = tokio::time::timeout(TIMEOUT, read_msg(&mut stream))
        .await
        .map_err(|_| ChannelError::Io("timed out".into()))??;
    Ok((hs, sh))
}

async fn mitm(target: &Target) -> Report {
    let mut r = blank(
        "mitm",
        &["A2", "A8"],
        "Man in the middle / forged server",
        "Sit between client and server: answer as the server with another key, or relay the real server's hello with one field changed.",
        "The client pins the server's hybrid key and checks an Ed25519 AND ML-DSA-65 signature over the transcript. Forging the server needs a break of both schemes; changing any hello byte breaks the signature.",
    );
    let pin = target.pin();
    let outcome =
        |attempt: &str, res: Result<_, ChannelError>, want: fn(&ChannelError) -> bool| match res {
            Err(e) => step(attempt, format!("client refused: {e}"), want(&e)),
            Ok::<(channel::SessionKeys, channel::HybridPublicKey), _>(_) => {
                step(attempt, "client ACCEPTED the attacker", false)
            }
        };
    let Ok(rogue) = Identity::generate() else {
        return r;
    };

    // 1. Attacker terminates the handshake with their own identity.
    if let Ok(hs) = ClientHandshake::start() {
        if let Ok((sh, _)) = server_respond(hs.hello_bytes(), &rogue) {
            r.steps.push(outcome(
                "answer the client's hello with the attacker's own key and signature",
                hs.finish(&sh, &pin),
                |e| matches!(e, ChannelError::ServerKeyMismatch { .. }),
            ));
        }
    }

    // 2 and 3 need the real server's hello.
    match genuine_exchange(target).await {
        Ok((hs, sh)) => {
            // 2. Present the real public key, sign with the attacker's key.
            if let (Ok(real), Ok(hs2)) = (ServerHello::decode(&sh), ClientHandshake::start()) {
                if let Ok((forged, _)) = server_respond(hs2.hello_bytes(), &rogue) {
                    if let Ok(mut forged) = ServerHello::decode(&forged) {
                        forged.server_pk = real.server_pk.clone();
                        r.steps.push(outcome(
                            "present the real server's public key, signed with the attacker's key",
                            hs2.finish(&forged.encode(), &pin),
                            |e| matches!(e, ChannelError::BadSignature(_)),
                        ));
                    }
                }
                // 3. Relay the real ServerHello with the key share replaced.
                let mut relayed = real;
                relayed.x25519_pk[0] ^= 1;
                r.steps.push(outcome(
                    "relay the real ServerHello with one bit of its X25519 share changed",
                    hs.finish(&relayed.encode(), &pin),
                    |e| matches!(e, ChannelError::BadSignature(_)),
                ));
            }
        }
        Err(e) => r.steps.push(step(
            "fetch a genuine ServerHello to relay",
            format!("failed: {e}"),
            false,
        )),
    }

    // Control: the untouched handshake does succeed.
    r.steps.push(match genuine_exchange(target).await {
        Ok((hs, sh)) => match hs.finish(&sh, &pin) {
            Ok(_) => step(
                "control: relay the real ServerHello unmodified",
                "client accepted",
                true,
            ),
            Err(e) => step(
                "control: relay the real ServerHello unmodified",
                format!("refused: {e}"),
                false,
            ),
        },
        Err(e) => step("control: genuine handshake", format!("failed: {e}"), false),
    });
    r
}

type Reader = channel::PqReader<BoxStream>;
type Writer = channel::PqWriter<BoxStream>;

async fn session(target: &Target) -> Result<(Reader, Writer), ChannelError> {
    let stream = target.dial().await?;
    let (r, w, _) = tokio::time::timeout(
        TIMEOUT,
        channel::connect(stream, &target.pin(), None, ChannelConfig::default()),
    )
    .await
    .map_err(|_| ChannelError::Io("handshake timed out".into()))??;
    Ok((r, w))
}

/// After the attacker's bytes went out: did the server answer, or close?
async fn expect_closed(reader: &mut Reader, attempt: &str) -> Step {
    match tokio::time::timeout(TIMEOUT, reader.recv()).await {
        Ok(Ok(Some(reply))) => step(
            attempt,
            format!(
                "server ANSWERED ({} bytes): the frame was processed",
                reply.len()
            ),
            false,
        ),
        Ok(Ok(None)) => step(attempt, "no reply, server closed the session", true),
        Ok(Err(e)) => step(attempt, format!("no reply, session ended ({e})"), true),
        Err(_) => step(
            attempt,
            "no reply within 5 s, but the session stayed open",
            false,
        ),
    }
}

/// Control step: a genuine frame gets a reply.
async fn expect_reply(reader: &mut Reader, attempt: &str) -> Step {
    match tokio::time::timeout(TIMEOUT, reader.recv()).await {
        Ok(Ok(Some(reply))) => step(
            attempt,
            format!("server replied ({} bytes)", reply.len()),
            true,
        ),
        other => step(
            attempt,
            format!(
                "expected a reply, got {:?}",
                other.map(|r| r.map(|o| o.map(|b| b.len())))
            ),
            false,
        ),
    }
}

async fn replay(target: &Target) -> Report {
    let mut r = blank(
        "replay",
        &["A7"],
        "Replay a captured frame",
        "Record one encrypted request off the wire and send the identical bytes again, to make the server repeat the action.",
        "The sequence number is part of the AEAD nonce and is never sent. The copy is decrypted with the next number, the tag fails, and the session is closed without a reply.",
    );
    match session(target).await {
        Ok((mut reader, mut writer)) => match writer.seal_only(PROBE) {
            Ok(frame) => {
                let _ = writer.send_raw(&frame).await;
                r.steps.push(
                    expect_reply(&mut reader, "control: send a genuine encrypted request").await,
                );
                let _ = writer.send_raw(&frame).await;
                r.steps.push(
                    expect_closed(
                        &mut reader,
                        "send the captured frame a second time, byte for byte",
                    )
                    .await,
                );
            }
            Err(e) => r.steps.push(step("seal a frame", e.to_string(), false)),
        },
        Err(e) => r
            .steps
            .push(step("open a session", format!("failed: {e}"), false)),
    }
    r
}

async fn tamper(target: &Target) -> Report {
    let mut r = blank(
        "tamper",
        &["A4"],
        "Flip one bit in a frame",
        "Change a single bit of an encrypted request in transit: in the ciphertext, in the tag, and in the length prefix.",
        "ChaCha20-Poly1305 authenticates ciphertext, length and direction. One wrong bit anywhere fails the tag; the receiver sends nothing and closes.",
    );
    for (what, at) in [
        ("the ciphertext", 20usize),
        ("the authentication tag", usize::MAX),
        ("the length prefix", 3),
    ] {
        let attempt = format!("flip one bit in {what} of an encrypted request");
        match session(target).await {
            Ok((mut reader, mut writer)) => match writer.seal_only(PROBE) {
                Ok(mut frame) => {
                    let at = at.min(frame.len() - 1);
                    frame[at] ^= 0x01;
                    let _ = writer.send_raw(&frame).await;
                    // A changed length leaves the receiver waiting for bytes
                    // that never come; closing our side shows it still gets
                    // no plaintext out of the frame.
                    if at < 4 {
                        writer.shutdown().await;
                    }
                    r.steps.push(expect_closed(&mut reader, &attempt).await);
                }
                Err(e) => r.steps.push(step(attempt, e.to_string(), false)),
            },
            Err(e) => r
                .steps
                .push(step(attempt, format!("no session: {e}"), false)),
        }
    }
    r
}

/// ABEL-004 class: a length field the receiver trusts before checking it.
async fn oversize(target: &Target) -> Report {
    let mut r = blank(
        "oversize",
        // Not one of the ten confidentiality/authenticity assumptions: this
        // is about availability (memory exhaustion).
        &[],
        "Oversized frame (ABEL-004 edge cases)",
        "Announce a frame far larger than allowed and send only a few bytes, to make the server reserve the memory first. In Abelian an oversized P2P message did exactly that.",
        "The length prefix is checked against the 1 MiB limit before any buffer is allocated, so the session closes on the 4-byte prefix alone. Frames too short to hold a tag are refused the same way.",
    );
    match session(target).await {
        Ok((mut reader, mut writer)) => {
            let _ = writer.send(PROBE).await;
            r.steps
                .push(expect_reply(&mut reader, "control: send a genuine encrypted request").await);
        }
        Err(e) => r
            .steps
            .push(step("open a session", format!("failed: {e}"), false)),
    }
    // Before the handshake: the very first bytes a stranger can send.
    let attempt = "as the first message, announce a 4 GiB ClientHello and send 8 bytes of it";
    r.steps.push(match target.dial().await {
        Ok(mut stream) => {
            use tokio::io::AsyncWriteExt;
            let mut bytes = u32::MAX.to_be_bytes().to_vec();
            bytes.extend_from_slice(&[0u8; 8]);
            let _ = stream.write_all(&bytes).await;
            let _ = stream.flush().await;
            match tokio::time::timeout(TIMEOUT, read_msg(&mut stream)).await {
                Ok(Ok(reply)) => step(
                    attempt,
                    format!("server ANSWERED with {} bytes", reply.len()),
                    false,
                ),
                Ok(Err(e)) => step(
                    attempt,
                    format!("no ServerHello, connection closed ({e})"),
                    true,
                ),
                Err(_) => step(
                    attempt,
                    "no reply within 5 s, but the connection stayed open: the server is waiting for 4 GiB",
                    false,
                ),
            }
        }
        Err(e) => step(attempt, format!("could not connect: {e}"), false),
    });
    for (what, len) in [
        ("4 GiB (length prefix 0xFFFFFFFF)", u32::MAX),
        ("1 MiB + 1 byte, one over the limit", MAX_FRAME as u32 + 1),
        ("0 bytes, too short to hold the 16-byte tag", 0),
        ("15 bytes, one short of a tag", 15),
    ] {
        let attempt = format!("announce a frame of {what} and send 8 bytes of it");
        match session(target).await {
            Ok((mut reader, mut writer)) => {
                let mut frame = len.to_be_bytes().to_vec();
                frame.extend_from_slice(&[0u8; 8]);
                let _ = writer.send_raw(&frame).await;
                // Our side stays open: a server that waited for the rest of
                // the announced frame would show up here as a timeout.
                r.steps.push(expect_closed(&mut reader, &attempt).await);
            }
            Err(e) => r
                .steps
                .push(step(attempt, format!("no session: {e}"), false)),
        }
    }
    r
}

async fn reorder(target: &Target) -> Report {
    let mut r = blank(
        "reorder",
        &["A7"],
        "Reorder frames",
        "Hold back the first of two encrypted requests and deliver the second one first.",
        "Each frame only decrypts at its own position in the stream, so dropping or reordering frames ends the session.",
    );
    match session(target).await {
        Ok((mut reader, mut writer)) => {
            if let (Ok(_first), Ok(second)) = (writer.seal_only(PROBE), writer.seal_only(PROBE)) {
                let _ = writer.send_raw(&second).await;
                r.steps
                    .push(expect_closed(&mut reader, "deliver frame #2 before frame #1").await);
            }
        }
        Err(e) => r
            .steps
            .push(step("open a session", format!("failed: {e}"), false)),
    }
    r
}

/// The harvest-now-decrypt-later argument. Not executed: no quantum computer.
const MLKEM_Q: u16 = 3329;

/// Coefficient `i` of an ML-KEM ByteEncode_12 string (12 bits each).
fn kem_coeff(bytes: &[u8], i: usize) -> Option<u16> {
    let at = i / 2 * 3;
    let (b0, b1, b2) = (
        u16::from(*bytes.get(at)?),
        u16::from(*bytes.get(at + 1)?),
        u16::from(*bytes.get(at + 2)?),
    );
    Some(if i.is_multiple_of(2) {
        b0 | (b1 & 0x0f) << 8
    } else {
        b1 >> 4 | b2 << 4
    })
}

fn set_kem_coeff(bytes: &mut [u8], i: usize, v: u16) {
    let at = i / 2 * 3;
    if at + 2 >= bytes.len() {
        return;
    }
    if i.is_multiple_of(2) {
        bytes[at] = v as u8;
        bytes[at + 1] = (bytes[at + 1] & 0xf0) | (v >> 8) as u8;
    } else {
        bytes[at + 1] = (bytes[at + 1] & 0x0f) | ((v & 0x0f) << 4) as u8;
        bytes[at + 2] = (v >> 4) as u8;
    }
}

/// The edge cases of Abelian ASA-2026-001 (ABEL-001): a second byte encoding
/// of the same logical value. Each one must be refused at decode.
async fn canonical(target: &Target) -> Report {
    let mut r = blank(
        "canonical",
        &["A8", "A10"],
        "Non-canonical encodings (ABEL-001 edge cases)",
        "Send a value in a second byte encoding: the cryptography would treat it as the same value, but everything keyed on bytes (transcript hash, fingerprint) would see a different one. In Abelian this gave one coin several serial numbers.",
        "Every decoder accepts exactly one byte form per value and checks it at the boundary, before anything is hashed or stored. Verification and bookkeeping therefore cannot disagree.",
    );
    // Control: the unmodified hello must be answered, or the refusals below
    // would prove nothing.
    let genuine = match genuine_exchange(target).await {
        Ok((hs, sh)) => {
            r.steps.push(step(
                "control: send a genuine ClientHello",
                format!("server answered with a {}-byte ServerHello", sh.len()),
                true,
            ));
            hs
        }
        Err(e) => {
            r.steps.push(step(
                "control: send a genuine ClientHello",
                format!("no answer: {e}"),
                false,
            ));
            return r;
        }
    };
    let Ok(base) = ClientHello::decode(genuine.hello_bytes()) else {
        return r;
    };

    // 1. ABEL-001 itself: one lattice coefficient shifted by +q.
    let shiftable = (0..768).find_map(|i| {
        let c = kem_coeff(&base.mlkem_pk, i)?;
        (c + MLKEM_Q < 4096).then_some((i, c))
    });
    if let Some((i, c)) = shiftable {
        let mut alias = base.clone();
        set_kem_coeff(&mut alias.mlkem_pk, i, c + MLKEM_Q);
        r.steps.push(
            hello_is_refused(
                target,
                &alias.encode(),
                &format!(
                    "the same hello with ML-KEM coefficient {i} written as {} instead of {c} (+q, equal mod {MLKEM_Q})",
                    c + MLKEM_Q
                ),
            )
            .await,
        );
    }

    // 2. X25519 ignores bit 255: same key, same shared secret, other bytes.
    let mut alias = base.clone();
    alias.x25519_pk[31] |= 0x80;
    r.steps.push(
        hello_is_refused(
            target,
            &alias.encode(),
            "the same hello with the unused top bit of the X25519 key set",
        )
        .await,
    );

    // 3. u and u + p are the same field element (p = 2^255 - 19).
    let mut alias = base.clone();
    alias.x25519_pk = [0xff; 32];
    alias.x25519_pk[0] = 0xed + 9;
    alias.x25519_pk[31] = 0x7f;
    r.steps.push(
        hello_is_refused(
            target,
            &alias.encode(),
            "a hello whose X25519 key is 9 + p, an unreduced alias of the base point 9",
        )
        .await,
    );

    // 4. One offer, several spellings of the suite list.
    let mut alias = base.clone();
    alias.suites = vec![SUITE_X25519_MLKEM768, SUITE_X25519_MLKEM768];
    r.steps.push(
        hello_is_refused(
            target,
            &alias.encode(),
            "the same hello with the suite listed twice [0x11, 0x11]",
        )
        .await,
    );
    let mut alias = base.clone();
    alias.suites = vec![SUITE_X25519_MLKEM768, SUITE_X25519_ONLY];
    r.steps.push(
        hello_is_refused(
            target,
            &alias.encode(),
            "the same offer with the suite list out of order [0x11, 0x01]",
        )
        .await,
    );

    // 5. Trailing bytes after a complete message.
    let mut padded = base.encode();
    padded.push(0);
    r.steps.push(
        hello_is_refused(
            target,
            &padded,
            "the genuine hello with one extra zero byte appended",
        )
        .await,
    );

    // 6. The client applies the same rule to what the server sends.
    match genuine_exchange(target).await {
        Ok((hs, sh)) => {
            if let Ok(mut hello) = ServerHello::decode(&sh) {
                hello.x25519_pk[31] |= 0x80;
                let attempt = "relay the real ServerHello with the top bit of its X25519 key set";
                r.steps
                    .push(match hs.finish(&hello.encode(), &target.pin()) {
                        Err(e) => step(
                            attempt,
                            format!("client refused: {e}"),
                            matches!(e, ChannelError::InvalidKey(_)),
                        ),
                        Ok(_) => step(attempt, "client ACCEPTED the alias", false),
                    });
            }
            let mut padded = sh.clone();
            padded.push(0);
            let attempt = "relay the real ServerHello with one extra byte appended";
            if let Ok(hs) = ClientHandshake::start() {
                // A fresh handshake: only the decoder is under test here.
                r.steps.push(match hs.finish(&padded, &target.pin()) {
                    Err(e) => step(
                        attempt,
                        format!("client refused: {e}"),
                        matches!(e, ChannelError::Malformed(_)),
                    ),
                    Ok(_) => step(attempt, "client ACCEPTED trailing bytes", false),
                });
            }
        }
        Err(e) => r.steps.push(step(
            "fetch a ServerHello for the client-side checks",
            format!("failed: {e}"),
            false,
        )),
    }
    r
}

fn classical() -> Report {
    let mut r = blank(
        "classical",
        &["A1", "A10"],
        "Harvest now, decrypt later (explained, not executed)",
        "Record a handshake today; once a large quantum computer exists, run Shor's algorithm on the X25519 public keys in it to recover the shared secret and decrypt everything recorded.",
        "The traffic keys are HKDF(ss_mlkem || ss_x25519). Shor yields ss_x25519 only; without ss_mlkem the KDF output is unknown. The reverse also holds: a future break of ML-KEM alone leaves X25519 in the way.",
    );
    r.executed = false;
    r.steps = vec![
        step(
            "classical-only channel: recorded transcript contains x25519_pk_c and x25519_pk_s",
            "Shor solves the discrete log of either key -> ss_x -> session keys -> all recorded frames decrypt. Nothing in the recording protects them.",
            false,
        ),
        step(
            "this channel: recorded transcript also contains mlkem_pk_c and mlkem_ct_s",
            "Shor still yields ss_x, but the keys also need ss_pq = ML-KEM.Decaps(sk_c, ct). ML-KEM rests on Module-LWE, for which no efficient quantum algorithm is known (assumption A10: believed, not proven).",
            true,
        ),
        step(
            "what this demo does not show",
            "No quantum computer was used and no key was recovered. The claim rests on Shor's algorithm (1994) and on the hybrid KDF construction, which the tests exercise: see envelope::tests::both_halves_are_required and the handshake tests.",
            true,
        ),
    ];
    let _ = SUITE_X25519_MLKEM768;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_executed_demo_is_defended_in_process() {
        let target = Target::in_process().unwrap();
        let reports = run_all(&target).await;
        assert_eq!(reports.len(), DEMOS.len());
        for r in &reports {
            assert!(!r.steps.is_empty(), "{} has no steps", r.id);
            if r.executed {
                assert!(r.defended, "{} was not defended: {:#?}", r.id, r.steps);
            } else {
                assert_eq!(r.id, "classical");
                assert!(!r.defended);
            }
        }
        assert!(run("nope", &target).await.is_err());
    }

    /// The demos must be able to fail: against a server that skips the
    /// defence (an echo server with no channel at all), they report it.
    #[tokio::test]
    async fn demos_detect_an_undefended_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        // A "server" that answers any hello with garbage of plausible size.
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                tokio::spawn(async move {
                    if read_msg(&mut s).await.is_ok() {
                        let _ = write_msg(&mut s, &[0u8; 64]).await;
                    }
                });
            }
        });
        let target = Target::Tcp {
            addr,
            fingerprint: [0u8; 32],
        };
        let r = run("downgrade", &target).await.unwrap();
        assert!(
            !r.defended,
            "a server that answers a classical hello must be flagged"
        );
        assert!(r.steps[0].observed.contains("ANSWERED"));
    }
}
