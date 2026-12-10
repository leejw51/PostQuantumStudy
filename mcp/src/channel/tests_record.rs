//! Record layer tests (docs/SPEC.md section 8), including the replay,
//! reorder and tamper crack attempts, and the channel end to end.

use super::{
    accept, connect,
    identity::{Identity, SEED_LEN},
    record::{Direction, Opener, Sealer, MAX_PLAINTEXT, TAG_LEN},
    ChannelConfig, ChannelError, ClientPolicy, ServerPin, DEFAULT_REKEY_AFTER, MAX_FRAME,
};
use tokio::io::AsyncWriteExt;

const C2S: Direction = Direction::ClientToServer;
const S2C: Direction = Direction::ServerToClient;

fn pair(dir: Direction, rekey: u64) -> (Sealer, Opener) {
    (
        Sealer::new(&[7u8; 32], dir, rekey),
        Opener::new(&[7u8; 32], dir, rekey),
    )
}

#[test]
fn round_trip_both_directions() {
    for dir in [C2S, S2C] {
        let (mut s, mut o) = pair(dir, DEFAULT_REKEY_AFTER);
        for msg in [
            &b""[..],
            b"x",
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        ] {
            let frame = s.seal(msg).unwrap();
            assert_eq!(frame.len(), 4 + msg.len() + TAG_LEN);
            assert_eq!(o.open_frame(&frame).unwrap(), msg);
        }
        assert_eq!((s.seq(), o.seq()), (3, 3));
    }
    let (mut s, mut o) = pair(C2S, DEFAULT_REKEY_AFTER);
    let big = vec![5u8; MAX_PLAINTEXT];
    assert_eq!(o.open_frame(&s.seal(&big).unwrap()).unwrap(), big);
}

#[test]
fn same_plaintext_encrypts_differently_each_time() {
    let (mut s, _) = pair(C2S, DEFAULT_REKEY_AFTER);
    assert_ne!(s.seal(b"same").unwrap(), s.seal(b"same").unwrap());
}

/// Tamper: a flip of any single bit, in the length, ciphertext or tag, fails.
#[test]
fn one_bit_flip_is_an_error() {
    let (mut s, _) = pair(C2S, DEFAULT_REKEY_AFTER);
    let frame = s.seal(b"transfer 10 to bob").unwrap();
    for byte in 0..frame.len() {
        for bit in [0, 7] {
            let mut bad = frame.clone();
            bad[byte] ^= 1 << bit;
            let mut o = Opener::new(&[7u8; 32], C2S, DEFAULT_REKEY_AFTER);
            assert!(o.open_frame(&bad).is_err(), "flip at byte {byte} bit {bit}");
            assert_eq!(o.seq(), 0, "a failed open must not advance the counter");
        }
    }
}

/// Replay: the same frame a second time is refused.
#[test]
fn replayed_frame_rejected() {
    let (mut s, mut o) = pair(C2S, DEFAULT_REKEY_AFTER);
    let first = s.seal(b"pay once").unwrap();
    assert!(o.open_frame(&first).is_ok());
    assert_eq!(o.open_frame(&first), Err(ChannelError::Decrypt));
    // The session is still in sync for the genuine next frame; io.rs closes
    // it anyway.
    assert!(o.open_frame(&s.seal(b"next").unwrap()).is_ok());
}

#[test]
fn out_of_order_and_dropped_frames_rejected() {
    let (mut s, mut o) = pair(C2S, DEFAULT_REKEY_AFTER);
    let (a, b) = (s.seal(b"a").unwrap(), s.seal(b"b").unwrap());
    assert_eq!(o.open_frame(&b), Err(ChannelError::Decrypt));
    assert!(o.open_frame(&a).is_ok());
    assert!(o.open_frame(&b).is_ok());
    // Dropped: frame 2 never arrives, frame 3 is refused.
    let (_dropped, c) = (s.seal(b"c").unwrap(), s.seal(b"d").unwrap());
    assert_eq!(o.open_frame(&c), Err(ChannelError::Decrypt));
}

/// Reflection: a frame cannot be bounced back to its sender, even with the
/// same key, because the direction is authenticated.
#[test]
fn frame_from_the_other_direction_rejected() {
    let mut s = Sealer::new(&[7u8; 32], C2S, DEFAULT_REKEY_AFTER);
    let mut o = Opener::new(&[7u8; 32], S2C, DEFAULT_REKEY_AFTER);
    assert_eq!(
        o.open_frame(&s.seal(b"x").unwrap()),
        Err(ChannelError::Decrypt)
    );
}

#[test]
fn wrong_key_rejected() {
    let mut s = Sealer::new(&[1u8; 32], C2S, DEFAULT_REKEY_AFTER);
    let mut o = Opener::new(&[2u8; 32], C2S, DEFAULT_REKEY_AFTER);
    assert_eq!(
        o.open_frame(&s.seal(b"x").unwrap()),
        Err(ChannelError::Decrypt)
    );
}

#[test]
fn oversized_and_undersized_lengths_rejected() {
    assert_eq!(
        Opener::check_len(MAX_FRAME as u32 + 1),
        Err(ChannelError::FrameTooLarge(MAX_FRAME + 1))
    );
    assert!(matches!(
        Opener::check_len(u32::MAX),
        Err(ChannelError::FrameTooLarge(_))
    ));
    assert!(Opener::check_len(TAG_LEN as u32 - 1).is_err());
    assert!(Opener::check_len(MAX_FRAME as u32).is_ok());
    let (mut s, mut o) = pair(C2S, DEFAULT_REKEY_AFTER);
    assert!(matches!(
        s.seal(&vec![0u8; MAX_PLAINTEXT + 1]),
        Err(ChannelError::FrameTooLarge(_))
    ));
    assert!(o.open_frame(&[0, 0]).is_err());
    assert!(o.open_frame(&[0, 0, 0, 40, 1, 2, 3]).is_err());
}

/// A6: keys are replaced every `rekey_after` frames; both sides stay in sync
/// and a frame sealed under an old key no longer opens.
#[test]
fn rekey_replaces_the_key_and_stays_in_sync() {
    let (mut s, mut o) = pair(C2S, 3);
    for i in 0..10u8 {
        assert_eq!(o.open_frame(&s.seal(&[i]).unwrap()).unwrap(), [i]);
    }
    assert_eq!(s.rekeys(), 3);

    // A receiver that never rekeys loses sync exactly at the threshold.
    let mut s = Sealer::new(&[7u8; 32], C2S, 3);
    let mut stale = Opener::new(&[7u8; 32], C2S, DEFAULT_REKEY_AFTER);
    for i in 0..3u8 {
        assert!(stale.open_frame(&s.seal(&[i]).unwrap()).is_ok());
    }
    assert_eq!(
        stale.open_frame(&s.seal(b"after rekey").unwrap()),
        Err(ChannelError::Decrypt)
    );
}

fn id(b: u8) -> Identity {
    Identity::from_seed(&[b; SEED_LEN])
}

type Duplex = tokio::io::DuplexStream;

/// Run client and server handshakes against each other in memory.
async fn establish(
    server: &Identity,
    pin: ServerPin,
    client: Option<&Identity>,
    policy: ClientPolicy,
    config: ChannelConfig,
) -> (
    Result<(super::PqReader<Duplex>, super::PqWriter<Duplex>), ChannelError>,
    Result<
        (
            super::PqReader<Duplex>,
            super::PqWriter<Duplex>,
            Option<String>,
        ),
        ChannelError,
    >,
) {
    let (a, b) = tokio::io::duplex(1 << 16);
    let (c, s) = tokio::join!(connect(a, &pin, client, config), async {
        accept(b, server, &policy, config).await
    });
    (
        c.map(|(r, w, _)| (r, w)),
        s.map(|(r, w, pk)| (r, w, pk.map(|k| k.fingerprint_hex()))),
    )
}

#[tokio::test]
async fn channel_end_to_end_with_rekey() {
    let server = id(1);
    let pin = ServerPin::Fingerprint(server.public().fingerprint());
    let config = ChannelConfig { rekey_after: 4 };
    let (c, s) = establish(&server, pin, None, ClientPolicy::AllowAny, config).await;
    let ((mut cr, mut cw), (mut sr, mut sw, who)) = (c.unwrap(), s.unwrap());
    assert_eq!(who, None);
    for i in 0..20u32 {
        let msg = format!(r#"{{"jsonrpc":"2.0","id":{i},"method":"ping"}}"#);
        cw.send(msg.as_bytes()).await.unwrap();
        assert_eq!(sr.recv().await.unwrap().unwrap(), msg.as_bytes());
        sw.send(b"pong").await.unwrap();
        assert_eq!(cr.recv().await.unwrap().unwrap(), b"pong");
    }
    cw.shutdown().await;
    assert_eq!(sr.recv().await, Ok(None));
}

#[tokio::test]
async fn pinned_client_refuses_other_server() {
    let (real, attacker) = (id(1), id(2));
    let pin = ServerPin::Fingerprint(real.public().fingerprint());
    let (c, _) = establish(
        &attacker,
        pin,
        None,
        ClientPolicy::AllowAny,
        ChannelConfig::default(),
    )
    .await;
    assert!(matches!(c, Err(ChannelError::ServerKeyMismatch { .. })));
}

/// A9: with an allowlist, only a client that signs with a listed key gets in.
#[tokio::test]
async fn client_allowlist() {
    let (server, good, other) = (id(1), id(2), id(3));
    let pin = || ServerPin::Fingerprint(server.public().fingerprint());
    let policy = || ClientPolicy::Allowlist(vec![good.public().fingerprint_hex()]);
    let config = ChannelConfig::default();

    let (_, s) = establish(&server, pin(), Some(&good), policy(), config).await;
    assert_eq!(s.unwrap().2, Some(good.public().fingerprint_hex()));
    let (_, s) = establish(&server, pin(), Some(&other), policy(), config).await;
    assert!(matches!(s, Err(ChannelError::Unauthorized(_))));
    let (_, s) = establish(&server, pin(), None, policy(), config).await;
    assert!(matches!(s, Err(ChannelError::Unauthorized(_))));
}

/// Replay and tamper on a live channel: the receiver reports an error and
/// the session is over.
#[tokio::test]
async fn replay_and_tamper_on_the_wire() {
    let server = id(1);
    let pin = || ServerPin::Fingerprint(server.public().fingerprint());
    let config = ChannelConfig::default();

    let (c, s) = establish(&server, pin(), None, ClientPolicy::AllowAny, config).await;
    let ((_cr, mut cw), (mut sr, _sw, _)) = (c.unwrap(), s.unwrap());
    let frame = cw.seal_only(b"pay bob").unwrap();
    cw.send_raw(&frame).await.unwrap();
    assert_eq!(sr.recv().await.unwrap().unwrap(), b"pay bob");
    cw.send_raw(&frame).await.unwrap();
    assert_eq!(sr.recv().await, Err(ChannelError::Decrypt));

    let (c, s) = establish(&server, pin(), None, ClientPolicy::AllowAny, config).await;
    let ((_cr, mut cw), (mut sr, _sw, _)) = (c.unwrap(), s.unwrap());
    let mut frame = cw.seal_only(b"pay bob").unwrap();
    frame[9] ^= 1;
    cw.send_raw(&frame).await.unwrap();
    assert_eq!(sr.recv().await, Err(ChannelError::Decrypt));
}

/// An attacker announcing a 4 GiB frame is refused from the 4-byte prefix
/// alone: nothing is allocated and nothing more is read.
#[tokio::test]
async fn oversized_frame_rejected_before_allocation() {
    let server = id(1);
    let pin = ServerPin::Fingerprint(server.public().fingerprint());
    let (c, s) = establish(
        &server,
        pin,
        None,
        ClientPolicy::AllowAny,
        ChannelConfig::default(),
    )
    .await;
    let ((_cr, mut cw), (mut sr, _sw, _)) = (c.unwrap(), s.unwrap());
    cw.send_raw(&u32::MAX.to_be_bytes()).await.unwrap();
    assert!(matches!(
        sr.recv().await,
        Err(ChannelError::FrameTooLarge(_))
    ));

    // Same for a handshake message.
    let (mut a, b) = tokio::io::duplex(64);
    a.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
    let r = accept(
        b,
        &server,
        &ClientPolicy::AllowAny,
        ChannelConfig::default(),
    )
    .await;
    assert!(matches!(r, Err(ChannelError::FrameTooLarge(_))));
}
