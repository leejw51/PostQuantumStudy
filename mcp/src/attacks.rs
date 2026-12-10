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
    /// A running `pq-mcp pq` server. `identity` signs the attacker's
    /// sessions, for a server that only accepts clients on its
    /// `--allow-client` list; without it such a server drops every session
    /// right after the handshake, and the record demos cannot run.
    Tcp {
        addr: String,
        fingerprint: [u8; 32],
        identity: Option<Arc<Identity>>,
    },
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

    /// The client identity the attacker's sessions present, if any.
    fn identity(&self) -> Option<&Identity> {
        match self {
            Target::InProcess(_) => None,
            Target::Tcp { identity, .. } => identity.as_deref(),
        }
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
    judge(&mut report);
    report.elapsed_ms = started.elapsed().as_millis();
    Ok(report)
}

/// How many steps each demo runs when nothing gets in its way.
fn designed_steps(id: &str) -> usize {
    match id {
        "downgrade" => 4,
        "mitm" => 4,
        "replay" => 2,
        "tamper" => 3,
        "reorder" => 2,
        "canonical" => 9,
        "oversize" => 6,
        "classical" => 3,
        _ => 0,
    }
}

/// Decide `defended`. A demo that ran no step, or fewer steps than it is
/// designed to run, has not shown that anything was refused: "every step
/// passed" is true of an empty list. The shortfall is recorded as a failed
/// step so the report says why.
fn judge(report: &mut Report) {
    let designed = designed_steps(report.id);
    if report.steps.len() != designed {
        report.steps.push(step(
            format!("run all {designed} steps of this demo"),
            format!(
                "{} steps ran: the demo is incomplete and proves nothing",
                report.steps.len()
            ),
            false,
        ));
    }
    report.defended =
        report.executed && !report.steps.is_empty() && report.steps.iter().all(|s| s.ok);
}

/// A ServerHello for `client_hello` made by an attacker with their own
/// identity, then edited.
fn forged_hello(
    client_hello: &[u8],
    edit: impl FnOnce(&mut ServerHello),
) -> Result<Vec<u8>, ChannelError> {
    let rogue = Identity::generate()?;
    let (hello, _) = server_respond(client_hello, &rogue)?;
    let mut hello = ServerHello::decode(&hello)?;
    edit(&mut hello);
    Ok(hello.encode())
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

/// Control step: the genuine hello does get a ServerHello. Without it, a
/// peer that closes every connection (or speaks another protocol) would
/// pass every "refused" step below.
async fn hello_is_answered(target: &Target, hello: &[u8]) -> Step {
    let attempt = "control: send the genuine hybrid ClientHello";
    let mut stream = match target.dial().await {
        Ok(s) => s,
        Err(e) => return step(attempt, format!("could not connect: {e}"), false),
    };
    if let Err(e) = write_msg(&mut stream, hello).await {
        return step(attempt, format!("could not send: {e}"), false);
    }
    match tokio::time::timeout(TIMEOUT, read_msg(&mut stream)).await {
        Ok(Ok(reply)) => match ServerHello::decode(&reply) {
            Ok(_) => step(
                attempt,
                format!("server answered with a {}-byte ServerHello", reply.len()),
                true,
            ),
            Err(e) => step(
                attempt,
                format!("the answer is not a ServerHello: {e}"),
                false,
            ),
        },
        Ok(Err(e)) => step(attempt, format!("no ServerHello: {e}"), false),
        Err(_) => step(attempt, "no answer within 5 s", false),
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
    let base = match ClientHello::decode(genuine.hello_bytes()) {
        Ok(base) => base,
        Err(e) => {
            r.steps
                .push(step("decode the generated hello", e.to_string(), false));
            return r;
        }
    };

    r.steps
        .push(hello_is_answered(target, genuine.hello_bytes()).await);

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
    let attempt = "answer the client with a ServerHello that picks suite 0x01";
    r.steps.push(
        match forged_hello(genuine.hello_bytes(), |sh| sh.suite = SUITE_X25519_ONLY) {
            Ok(hello) => match genuine.finish(&hello, &ServerPin::TrustOnFirstUse) {
                Err(e) => step(
                    attempt,
                    format!("client refused: {e}"),
                    matches!(e, ChannelError::Downgrade { .. }),
                ),
                Ok(_) => step(attempt, "client ACCEPTED the classical suite", false),
            },
            Err(e) => step(attempt, format!("could not build the forgery: {e}"), false),
        },
    );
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
    let not_built =
        |attempt: &str, e: ChannelError| step(attempt, format!("could not build it: {e}"), false);

    // 1. Attacker terminates the handshake with their own identity.
    let attempt = "answer the client's hello with the attacker's own key and signature";
    let forged = ClientHandshake::start().and_then(|hs| {
        let hello = forged_hello(hs.hello_bytes(), |_| {})?;
        Ok((hs, hello))
    });
    r.steps.push(match forged {
        Ok((hs, hello)) => outcome(attempt, hs.finish(&hello, &pin), |e| {
            matches!(e, ChannelError::ServerKeyMismatch { .. })
        }),
        Err(e) => not_built(attempt, e),
    });

    // 2 and 3 need the real server's hello.
    let genuine = match genuine_exchange(target).await {
        Ok((hs, sh)) => ServerHello::decode(&sh).map(|real| (hs, real)),
        Err(e) => Err(e),
    };
    match genuine {
        Ok((hs, real)) => {
            // 2. Present the real public key, sign with the attacker's key.
            let attempt = "present the real server's public key, signed with the attacker's key";
            let forged = ClientHandshake::start().and_then(|hs2| {
                let hello = forged_hello(hs2.hello_bytes(), |sh| {
                    sh.server_pk = real.server_pk.clone()
                })?;
                Ok((hs2, hello))
            });
            r.steps.push(match forged {
                Ok((hs2, hello)) => outcome(attempt, hs2.finish(&hello, &pin), |e| {
                    matches!(e, ChannelError::BadSignature(_))
                }),
                Err(e) => not_built(attempt, e),
            });
            // 3. Relay the real ServerHello with the key share replaced.
            let mut relayed = real;
            relayed.x25519_pk[0] ^= 1;
            r.steps.push(outcome(
                "relay the real ServerHello with one bit of its X25519 share changed",
                hs.finish(&relayed.encode(), &pin),
                |e| matches!(e, ChannelError::BadSignature(_)),
            ));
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
        channel::connect(
            stream,
            &target.pin(),
            target.identity(),
            ChannelConfig::default(),
        ),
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

/// A session in which the server has just answered one genuine request.
/// Only then does a later silence or close mean the attacker's frame was
/// refused: a server that drops this client anyway (an `--allow-client`
/// list without the attacker's key, a server that is shutting down) would
/// otherwise look like a defence.
async fn primed_session(target: &Target) -> Result<(Reader, Writer), String> {
    let (mut reader, mut writer) = session(target)
        .await
        .map_err(|e| format!("no session: {e}"))?;
    writer
        .send(PROBE)
        .await
        .map_err(|e| format!("control request could not be sent: {e}"))?;
    let control = expect_reply(&mut reader, "control").await;
    if control.ok {
        Ok((reader, writer))
    } else {
        Err(format!(
            "control failed, so a refusal would prove nothing: the server did not answer a genuine request ({})",
            control.observed
        ))
    }
}

/// Flip one bit of the length prefix so that it announces FEWER bytes than
/// follow. The receiver then reads a complete (shorter) frame and runs the
/// tag check on it: the length is authenticated, so that check must fail.
/// A longer length would only leave the receiver waiting for bytes.
fn shorten_length(frame: &mut [u8]) -> Result<usize, String> {
    let len = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    let low = frame[3];
    if low == 0 {
        return Err("the frame length has no set bit in its low byte".into());
    }
    let bit = low.isolate_lowest_one();
    let shorter = len - usize::from(bit);
    if shorter < channel::record::TAG_LEN {
        return Err(format!(
            "a {shorter}-byte frame would be shorter than its tag"
        ));
    }
    frame[3] ^= bit;
    Ok(shorter)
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
        ("the ciphertext", Some(20usize)),
        ("the authentication tag", Some(usize::MAX)),
        ("the length prefix (to a shorter, complete frame)", None),
    ] {
        let attempt = format!("flip one bit in {what} of an encrypted request");
        let (mut reader, mut writer) = match primed_session(target).await {
            Ok(session) => session,
            Err(e) => {
                r.steps.push(step(attempt, e, false));
                continue;
            }
        };
        let mut frame = match writer.seal_only(PROBE) {
            Ok(frame) => frame,
            Err(e) => {
                r.steps.push(step(attempt, e.to_string(), false));
                continue;
            }
        };
        match at {
            Some(at) => {
                let at = at.min(frame.len() - 1);
                frame[at] ^= 0x01;
            }
            None => {
                if let Err(e) = shorten_length(&mut frame) {
                    r.steps.push(step(attempt, e, false));
                    continue;
                }
            }
        }
        if let Err(e) = writer.send_raw(&frame).await {
            r.steps
                .push(step(attempt, format!("could not send: {e}"), false));
            continue;
        }
        r.steps.push(expect_closed(&mut reader, &attempt).await);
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
        "Hold back the first of two encrypted requests and deliver the second one first, then the first.",
        "Each frame only decrypts at its own position in the stream, so dropping or reordering frames ends the session.",
    );
    let (mut reader, mut writer) = match primed_session(target).await {
        Ok(session) => {
            r.steps.push(step(
                "control: send a genuine encrypted request",
                "server replied",
                true,
            ));
            session
        }
        Err(e) => {
            r.steps
                .push(step("control: send a genuine encrypted request", e, false));
            return r;
        }
    };
    let attempt = "deliver frame #2, then frame #1";
    match (writer.seal_only(PROBE), writer.seal_only(PROBE)) {
        (Ok(first), Ok(second)) => {
            let swapped = [second, first].concat();
            match writer.send_raw(&swapped).await {
                Ok(()) => r.steps.push(expect_closed(&mut reader, attempt).await),
                Err(e) => r
                    .steps
                    .push(step(attempt, format!("could not send: {e}"), false)),
            }
        }
        (Err(e), _) | (_, Err(e)) => r.steps.push(step(attempt, e.to_string(), false)),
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
    let base = match ClientHello::decode(genuine.hello_bytes()) {
        Ok(base) => base,
        Err(e) => {
            r.steps
                .push(step("decode the generated hello", e.to_string(), false));
            return r;
        }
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
    } else {
        // About one coefficient in four can be shifted, and there are 768.
        r.steps.push(step(
            "write one ML-KEM coefficient as c + q",
            "no coefficient of this key is small enough to shift",
            false,
        ));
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
            let attempt = "relay the real ServerHello with the top bit of its X25519 key set";
            r.steps.push(match ServerHello::decode(&sh) {
                Ok(mut hello) => {
                    hello.x25519_pk[31] |= 0x80;
                    match hs.finish(&hello.encode(), &target.pin()) {
                        Err(e) => step(
                            attempt,
                            format!("client refused: {e}"),
                            matches!(e, ChannelError::InvalidKey(_)),
                        ),
                        Ok(_) => step(attempt, "client ACCEPTED the alias", false),
                    }
                }
                Err(e) => step(
                    attempt,
                    format!("the ServerHello does not decode: {e}"),
                    false,
                ),
            });
            let mut padded = sh.clone();
            padded.push(0);
            let attempt = "relay the real ServerHello with one extra byte appended";
            // A fresh handshake: only the decoder is under test here.
            r.steps.push(match ClientHandshake::start() {
                Ok(hs) => match hs.finish(&padded, &target.pin()) {
                    Err(e) => step(
                        attempt,
                        format!("client refused: {e}"),
                        matches!(e, ChannelError::Malformed(_)),
                    ),
                    Ok(_) => step(attempt, "client ACCEPTED trailing bytes", false),
                },
                Err(e) => step(attempt, e.to_string(), false),
            });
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

    /// Steps each demo runs against a working target. Written out here, not
    /// taken from `designed_steps`, so a step that silently stops running
    /// fails this test.
    const STEPS: &[(&str, usize)] = &[
        ("downgrade", 4),
        ("mitm", 4),
        ("replay", 2),
        ("tamper", 3),
        ("reorder", 2),
        ("canonical", 9),
        ("oversize", 6),
        ("classical", 3),
    ];

    #[tokio::test]
    async fn every_executed_demo_is_defended_in_process() {
        let target = Target::in_process().unwrap();
        let reports = run_all(&target).await;
        assert_eq!(reports.len(), DEMOS.len());
        assert_eq!(
            STEPS.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            DEMOS,
            "the step table lists every demo"
        );
        for (r, (id, steps)) in reports.iter().zip(STEPS) {
            assert_eq!(r.id, *id);
            assert_eq!(r.steps.len(), *steps, "{id}: {:#?}", r.steps);
            assert_eq!(designed_steps(id), *steps, "{id}");
            if r.executed {
                assert!(r.defended, "{} was not defended: {:#?}", r.id, r.steps);
                assert!(r.steps.iter().all(|s| s.ok));
            } else {
                assert_eq!(r.id, "classical");
                assert!(!r.defended);
            }
        }
        assert!(run("nope", &target).await.is_err());
    }

    /// "Every step passed" must not hold for a demo that ran nothing, or
    /// that stopped early.
    #[test]
    fn a_demo_with_missing_steps_is_not_defended() {
        let passed = || step("attack", "refused", true);
        for id in DEMOS.iter().filter(|id| **id != "classical") {
            let designed = designed_steps(id);
            assert!(designed > 0, "{id}");
            for ran in 0..designed {
                let mut r = blank(id, &[], "", "", "");
                r.steps = vec![passed(); ran];
                judge(&mut r);
                assert!(!r.defended, "{id} with {ran} of {designed} steps");
                let last = r.steps.last().unwrap();
                assert!(!last.ok && last.observed.contains("incomplete"));
            }
            // More steps than designed is also not what was meant to run.
            let mut r = blank(id, &[], "", "", "");
            r.steps = vec![passed(); designed + 1];
            judge(&mut r);
            assert!(!r.defended, "{id}");
            // The full set, all refused: defended, and nothing is added.
            let mut r = blank(id, &[], "", "", "");
            r.steps = vec![passed(); designed];
            judge(&mut r);
            assert!(r.defended, "{id}");
            assert_eq!(r.steps.len(), designed);
            // One step not refused: not defended.
            r.steps[designed - 1].ok = false;
            judge(&mut r);
            assert!(!r.defended, "{id}");
        }
        // Not executed is never defended.
        let mut r = classical();
        judge(&mut r);
        assert!(!r.executed && !r.defended);
        assert_eq!(r.steps.len(), 3);
    }

    /// Nothing is listening: no session can be opened, so no demo may claim
    /// that an attack was refused.
    #[tokio::test]
    async fn no_demo_is_defended_against_a_closed_port() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        drop(listener);
        let target = Target::Tcp {
            addr,
            fingerprint: [0u8; 32],
            identity: None,
        };
        let reports = run_all(&target).await;
        assert_eq!(reports.len(), DEMOS.len());
        for r in &reports {
            assert!(!r.defended, "{} claims a defence: {:#?}", r.id, r.steps);
            assert!(!r.steps.is_empty(), "{}", r.id);
            if r.executed {
                assert!(r.steps.iter().any(|s| !s.ok), "{}", r.id);
            }
        }
    }

    /// A server with the real handshake and no record layer on its receiving
    /// side: it never decrypts what it gets, so it checks neither the tag nor
    /// the order, and answers every frame (even a truncated one) with a
    /// correctly sealed reply.
    async fn weak_server() -> Target {
        use crate::channel::{Direction, Sealer, DEFAULT_REKEY_AFTER};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let identity = Arc::new(Identity::generate().unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let fingerprint = identity.public().fingerprint();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let identity = identity.clone();
                tokio::spawn(async move {
                    let Ok(hello) = read_msg(&mut s).await else {
                        return;
                    };
                    let Ok((server_hello, keys)) = server_respond(&hello, &identity) else {
                        return;
                    };
                    if write_msg(&mut s, &server_hello).await.is_err() {
                        return;
                    }
                    let mut sealer =
                        Sealer::new(&keys.s2c, Direction::ServerToClient, DEFAULT_REKEY_AFTER);
                    let mut client_finish_seen = false;
                    while let Ok(len) = s.read_u32().await {
                        let mut body = vec![0u8; (len as usize).min(MAX_FRAME)];
                        let complete = s.read_exact(&mut body).await.is_ok();
                        if !client_finish_seen {
                            client_finish_seen = true;
                            continue;
                        }
                        let reply = sealer.seal(b"{}").unwrap();
                        if s.write_all(&reply).await.is_err() || !complete {
                            break;
                        }
                    }
                });
            }
        });
        Target::Tcp {
            addr,
            fingerprint,
            identity: None,
        }
    }

    /// Negative controls: the record-layer demos must notice a server that
    /// processes replayed, modified and reordered frames.
    #[tokio::test]
    async fn record_demos_detect_a_server_that_checks_nothing() {
        let target = weak_server().await;
        for (id, steps) in [("replay", 2), ("tamper", 3), ("reorder", 2)] {
            let r = run(id, &target).await.unwrap();
            assert!(r.executed);
            assert_eq!(r.steps.len(), steps, "{id}: {:#?}", r.steps);
            assert!(!r.defended, "{id} missed it: {:#?}", r.steps);
            // Every attack step (all but the control) was answered.
            for s in r.steps.iter().filter(|s| !s.attempt.starts_with("control")) {
                assert!(!s.ok, "{id}: {s:?}");
                assert!(s.observed.contains("ANSWERED"), "{id}: {s:?}");
            }
        }
        // The same server still has the real handshake, so the handshake
        // demo passes: the three failures above are about the record layer.
        let r = run("mitm", &target).await.unwrap();
        assert!(r.defended, "{:#?}", r.steps);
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
            identity: None,
        };
        let r = run("downgrade", &target).await.unwrap();
        assert!(
            !r.defended,
            "a server that answers a classical hello must be flagged"
        );
        assert!(r.steps[1].observed.contains("ANSWERED"));
    }

    /// A peer that closes every connection without reading a byte. The
    /// "refused" steps of `downgrade` all see a close; only the control
    /// step (the genuine hello is answered) can tell this apart from a
    /// defence.
    #[tokio::test]
    async fn downgrade_is_not_defended_by_a_peer_that_closes_everything() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                drop(s);
            }
        });
        let target = Target::Tcp {
            addr,
            fingerprint: [0u8; 32],
            identity: None,
        };
        let r = run("downgrade", &target).await.unwrap();
        assert!(!r.defended, "{:#?}", r.steps);
        assert!(r.steps[0].attempt.starts_with("control"), "{:#?}", r.steps);
        assert!(!r.steps[0].ok, "{:#?}", r.steps);
    }

    /// A real `channel::accept` server with an `--allow-client` list: it
    /// completes the handshake, then drops any client that is not listed.
    async fn allowlist_server(allowed: &Identity) -> (Target, String) {
        let identity = Arc::new(Identity::generate().unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let fingerprint = identity.public().fingerprint();
        let policy = ClientPolicy::Allowlist(vec![allowed.public().fingerprint_hex()]);
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let (identity, policy) = (identity.clone(), policy.clone());
                tokio::spawn(async move {
                    if let Ok((mut r, mut w, _)) =
                        channel::accept(s, &identity, &policy, Default::default()).await
                    {
                        while let Ok(Some(msg)) = r.recv().await {
                            if w.send(&msg).await.is_err() {
                                break;
                            }
                        }
                    }
                });
            }
        });
        (
            Target::Tcp {
                addr: addr.clone(),
                fingerprint,
                identity: None,
            },
            addr,
        )
    }

    /// Against a server that drops the attacker's session for not being on
    /// its allowlist, the record demos never get a frame processed. That
    /// must not be reported as a refused attack. With a listed identity the
    /// same demos run and are refused for the right reason.
    #[tokio::test]
    async fn record_demos_need_a_session_the_server_keeps() {
        let listed = Arc::new(Identity::generate().unwrap());
        let (anonymous, addr) = allowlist_server(&listed).await;
        for id in ["replay", "tamper", "reorder"] {
            let r = run(id, &anonymous).await.unwrap();
            assert!(!r.defended, "{id} passed without a session: {:#?}", r.steps);
        }
        for s in run("tamper", &anonymous).await.unwrap().steps {
            assert!(s.observed.contains("control failed"), "{s:?}");
        }
        let signed = Target::Tcp {
            addr,
            fingerprint: anonymous.fingerprint(),
            identity: Some(listed),
        };
        for id in ["replay", "tamper", "reorder"] {
            let r = run(id, &signed).await.unwrap();
            assert!(r.defended, "{id}: {:#?}", r.steps);
        }
    }

    /// The length-prefix flip must yield a shorter, complete frame, so the
    /// receiver reaches the tag check instead of waiting for more bytes.
    #[test]
    fn length_flip_announces_fewer_bytes() {
        let mut sealer = channel::Sealer::new(
            &[7u8; 32],
            channel::Direction::ClientToServer,
            channel::DEFAULT_REKEY_AFTER,
        );
        let mut frame = sealer.seal(PROBE).unwrap();
        let before = frame.len() - 4;
        let after = shorten_length(&mut frame).unwrap();
        assert!(after < before && after >= channel::record::TAG_LEN);
        let announced = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        assert_eq!(announced, after);
        // Exactly one bit differs.
        assert_eq!((before ^ after).count_ones(), 1);
    }
}
