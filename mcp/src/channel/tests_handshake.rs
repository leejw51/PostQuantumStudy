//! Handshake tests (docs/SPEC.md section 8), including the downgrade and
//! man-in-the-middle crack attempts.

use super::{
    handshake::{
        client_finish, server_respond, verify_client_finish, ClientHandshake, ClientHello,
        ServerHello,
    },
    identity::{Identity, ED25519_SIG_LEN, SEED_LEN},
    ChannelError, ServerPin, MLKEM_PK_LEN, SUITE_X25519_MLKEM768, SUITE_X25519_ONLY,
};

fn id(b: u8) -> Identity {
    Identity::from_seed(&[b; SEED_LEN])
}

fn pin(identity: &Identity) -> ServerPin {
    ServerPin::Fingerprint(identity.public().fingerprint())
}

#[test]
fn round_trip_gives_equal_keys() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let (sh, server_keys) = server_respond(hs.hello_bytes(), &server).unwrap();
    let (client_keys, server_pk) = hs.finish(&sh, &pin(&server)).unwrap();
    assert_eq!(*client_keys.c2s, *server_keys.c2s);
    assert_eq!(*client_keys.s2c, *server_keys.s2c);
    assert_eq!(client_keys.transcript_hash, server_keys.transcript_hash);
    assert_ne!(*client_keys.c2s, *client_keys.s2c);
    assert_ne!(*client_keys.c2s, [0u8; 32]);
    assert_eq!(&server_pk, server.public());
}

#[test]
fn every_handshake_has_fresh_keys() {
    let server = id(1);
    let run = || {
        let hs = ClientHandshake::start().unwrap();
        let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
        *hs.finish(&sh, &pin(&server)).unwrap().0.c2s
    };
    assert_ne!(run(), run());
}

/// MITM: an attacker answers with their own identity. The pin refuses it.
#[test]
fn wrong_server_key_rejected() {
    let (real, attacker) = (id(1), id(2));
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &attacker).unwrap();
    assert!(matches!(
        hs.finish(&sh, &pin(&real)),
        Err(ChannelError::ServerKeyMismatch { .. })
    ));
}

/// MITM: the attacker presents the real server's public key but can only
/// sign with their own. The pin passes, the signature does not.
#[test]
fn real_key_with_attacker_signature_rejected() {
    let (real, attacker) = (id(1), id(2));
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &attacker).unwrap();
    let mut sh = ServerHello::decode(&sh).unwrap();
    sh.server_pk = real.public().encode();
    assert!(matches!(
        hs.finish(&sh.encode(), &pin(&real)),
        Err(ChannelError::BadSignature(_))
    ));
}

/// Trust-on-first-use accepts any correctly signed key and reports it.
#[test]
fn tofu_reports_the_key_it_saw() {
    let server = id(3);
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
    let (_, pk) = hs.finish(&sh, &ServerPin::TrustOnFirstUse).unwrap();
    assert_eq!(pk.fingerprint(), server.public().fingerprint());
}

/// Downgrade: a hello without the ML-KEM suite is refused.
#[test]
fn hello_without_pq_suite_rejected() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let mut ch = ClientHello::decode(hs.hello_bytes()).unwrap();

    // Classical-only client: X25519 suite, no ML-KEM key at all.
    ch.suites = vec![SUITE_X25519_ONLY];
    ch.mlkem_pk.clear();
    assert_eq!(
        server_respond(&ch.encode(), &server).err(),
        Some(ChannelError::Downgrade {
            offered: vec![SUITE_X25519_ONLY]
        })
    );
    // No suites.
    ch.suites.clear();
    assert!(matches!(
        server_respond(&ch.encode(), &server),
        Err(ChannelError::Downgrade { .. })
    ));
    // Claims the hybrid suite but ships no / a short ML-KEM key.
    ch.suites = vec![SUITE_X25519_MLKEM768];
    assert!(matches!(
        server_respond(&ch.encode(), &server),
        Err(ChannelError::InvalidKey(_))
    ));
    ch.mlkem_pk = vec![0xff; MLKEM_PK_LEN];
    assert!(matches!(
        server_respond(&ch.encode(), &server),
        Err(ChannelError::InvalidKey(_))
    ));
}

/// Downgrade in the other direction: a ServerHello choosing the classical
/// suite is refused by the client before anything else.
#[test]
fn server_choosing_classical_suite_rejected() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
    let mut sh = ServerHello::decode(&sh).unwrap();
    sh.suite = SUITE_X25519_ONLY;
    assert!(matches!(
        hs.finish(&sh.encode(), &pin(&server)),
        Err(ChannelError::Downgrade { .. })
    ));
}

#[test]
fn unknown_version_rejected() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let mut ch = ClientHello::decode(hs.hello_bytes()).unwrap();
    ch.version = 2;
    assert_eq!(
        server_respond(&ch.encode(), &server).err(),
        Some(ChannelError::UnsupportedVersion(2))
    );
    let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
    let mut sh = ServerHello::decode(&sh).unwrap();
    sh.version = 9;
    assert_eq!(
        hs.finish(&sh.encode(), &pin(&server)).err(),
        Some(ChannelError::UnsupportedVersion(9))
    );
}

/// Either half of the signature being wrong is enough to refuse.
#[test]
fn tampered_server_signature_rejected() {
    let server = id(1);
    for (offset, half) in [(3, "Ed25519"), (ED25519_SIG_LEN + 500, "ML-DSA-65")] {
        let hs = ClientHandshake::start().unwrap();
        let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
        let mut sh = ServerHello::decode(&sh).unwrap();
        sh.sig[offset] ^= 1;
        assert_eq!(
            hs.finish(&sh.encode(), &pin(&server)).err(),
            Some(ChannelError::BadSignature(half))
        );
    }
}

/// Anything changed in either hello changes the transcript hash, so the
/// server's signature no longer matches what the client computes.
#[test]
fn tampered_transcript_rejected() {
    let server = id(1);

    // Attacker changes the server nonce in transit.
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
    let mut sh = ServerHello::decode(&sh).unwrap();
    sh.nonce[0] ^= 1;
    assert!(matches!(
        hs.finish(&sh.encode(), &pin(&server)),
        Err(ChannelError::BadSignature(_))
    ));

    // Attacker swaps in their own X25519 / ML-KEM values.
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
    let mut sh = ServerHello::decode(&sh).unwrap();
    sh.x25519_pk = [9u8; 32];
    assert!(hs.finish(&sh.encode(), &pin(&server)).is_err());
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
    let mut sh = ServerHello::decode(&sh).unwrap();
    sh.mlkem_ct[10] ^= 1;
    assert!(hs.finish(&sh.encode(), &pin(&server)).is_err());

    // Attacker changes the ClientHello on its way to the server (here: the
    // nonce; the same holds for the suite list). The server signs what it
    // saw, the client verifies against what it sent.
    let hs = ClientHandshake::start().unwrap();
    let mut ch = ClientHello::decode(hs.hello_bytes()).unwrap();
    ch.nonce[0] ^= 1;
    let (sh, _) = server_respond(&ch.encode(), &server).unwrap();
    assert!(matches!(
        hs.finish(&sh, &pin(&server)),
        Err(ChannelError::BadSignature(_))
    ));
    let hs = ClientHandshake::start().unwrap();
    let mut ch = ClientHello::decode(hs.hello_bytes()).unwrap();
    ch.suites.insert(0, SUITE_X25519_ONLY);
    let (sh, _) = server_respond(&ch.encode(), &server).unwrap();
    assert!(matches!(
        hs.finish(&sh, &pin(&server)),
        Err(ChannelError::BadSignature(_))
    ));
}

#[test]
fn low_order_x25519_key_rejected() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let mut ch = ClientHello::decode(hs.hello_bytes()).unwrap();
    ch.x25519_pk = [0u8; 32];
    assert_eq!(
        server_respond(&ch.encode(), &server).err(),
        Some(ChannelError::ZeroSharedSecret)
    );
}

/// Length checks: every truncation of a valid message is an error, never a
/// panic, and so is trailing garbage.
#[test]
fn truncated_messages_are_errors_not_panics() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let ch = hs.hello_bytes().to_vec();
    let (sh, _) = server_respond(&ch, &server).unwrap();
    for n in (0..ch.len()).step_by(7) {
        assert!(
            server_respond(&ch[..n], &server).is_err(),
            "ClientHello[..{n}]"
        );
    }
    for n in (0..sh.len()).step_by(41) {
        assert!(ServerHello::decode(&sh[..n]).is_err(), "ServerHello[..{n}]");
    }
    let mut long = ch.clone();
    long.push(0);
    assert!(server_respond(&long, &server).is_err());
    let mut long = sh.clone();
    long.push(0);
    assert!(hs.finish(&long, &pin(&server)).is_err());
    assert!(server_respond(&[0xff; 64], &server).is_err());
}

#[test]
fn client_finish_binds_identity_to_transcript() {
    let client = id(5);
    let th = [7u8; 32];
    assert_eq!(
        verify_client_finish(&client_finish(None, &th), &th),
        Ok(None)
    );
    let signed = client_finish(Some(&client), &th);
    let pk = verify_client_finish(&signed, &th).unwrap().unwrap();
    assert_eq!(&pk, client.public());
    // A finish captured from another handshake does not verify here.
    assert!(verify_client_finish(&signed, &[8u8; 32]).is_err());
    assert!(verify_client_finish(&signed[..signed.len() - 1], &th).is_err());
    assert!(verify_client_finish(&[1, 2, 3], &th).is_err());
}
