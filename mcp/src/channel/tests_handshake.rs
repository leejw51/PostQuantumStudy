//! Handshake tests (docs/SPEC.md section 8), including the downgrade and
//! man-in-the-middle crack attempts.

use super::{
    accept, connect,
    handshake::{
        client_finish, derive_keys, server_respond, transcript_hash, verify_client_finish,
        ClientHandshake, ClientHello, ServerHello, SERVER_SIG_LABEL,
    },
    identity::{Identity, ED25519_SIG_LEN, HYBRID_PK_LEN, SEED_LEN},
    ChannelConfig, ChannelError, ClientPolicy, ServerPin, MLKEM_PK_LEN, SUITE_X25519_MLKEM768,
    SUITE_X25519_ONLY,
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

/// The client makes the same check as the server. Here the ServerHello is
/// one the pinned server really signed (a compromised or buggy server, not a
/// man in the middle), so the pin and the signature both pass, and only the
/// contributory check stands between the client and a key that half
/// depends on a known all-zero secret.
#[test]
fn low_order_x25519_share_from_the_pinned_server_rejected_by_client() {
    let server = id(1);
    for low_order in [[0u8; 32], {
        // The point of order 1 (u = 1).
        let mut one = [0u8; 32];
        one[0] = 1;
        one
    }] {
        let hs = ClientHandshake::start().unwrap();
        let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
        let mut sh = ServerHello::decode(&sh).unwrap();
        sh.x25519_pk = low_order;
        let th = transcript_hash(hs.hello_bytes(), &sh.encode_unsigned());
        sh.sig = server.sign(SERVER_SIG_LABEL, &th);
        // Control: the signature is good, so that is not what refuses it.
        assert!(server
            .public()
            .verify(SERVER_SIG_LABEL, &th, &sh.sig)
            .is_ok());
        assert_eq!(
            hs.finish(&sh.encode(), &pin(&server)).err(),
            Some(ChannelError::ZeroSharedSecret)
        );
    }
    // Control: re-signing an untouched hello the same way is accepted.
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
    let mut sh = ServerHello::decode(&sh).unwrap();
    let th = transcript_hash(hs.hello_bytes(), &sh.encode_unsigned());
    sh.sig = server.sign(SERVER_SIG_LABEL, &th);
    assert!(hs.finish(&sh.encode(), &pin(&server)).is_ok());
}

/// A client identity needs both halves too: a ClientFinish with either half
/// of its signature wrong is refused, and the error names the half.
#[test]
fn client_finish_with_one_bad_signature_half_rejected() {
    let client = id(5);
    let th = [7u8; 32];
    let signed = client_finish(Some(&client), &th);
    assert!(verify_client_finish(&signed, &th).is_ok());
    for (offset, half) in [(3, "Ed25519"), (ED25519_SIG_LEN + 500, "ML-DSA-65")] {
        let mut bad = signed.clone();
        bad[HYBRID_PK_LEN + offset] ^= 1;
        assert_eq!(
            verify_client_finish(&bad, &th).err(),
            Some(ChannelError::BadSignature(half))
        );
    }
    // One half from another identity, the other genuine.
    let other = client_finish(Some(&id(6)), &th);
    let sig = HYBRID_PK_LEN..signed.len();
    let split = HYBRID_PK_LEN + ED25519_SIG_LEN;
    let mut ed_only = signed.clone();
    ed_only[split..].copy_from_slice(&other[split..]);
    assert_eq!(
        verify_client_finish(&ed_only, &th).err(),
        Some(ChannelError::BadSignature("ML-DSA-65"))
    );
    let mut pq_only = signed.clone();
    pq_only[sig.start..split].copy_from_slice(&other[sig.start..split]);
    assert_eq!(
        verify_client_finish(&pq_only, &th).err(),
        Some(ChannelError::BadSignature("Ed25519"))
    );
}

/// A fingerprint is hex, and people paste it in either case: `--allow-client`
/// matches without regard to case. Anything else about it must be exact.
#[tokio::test]
async fn allowlist_fingerprint_matches_in_any_case() {
    let (server, client) = (id(1), id(2));
    let fingerprint = client.public().fingerprint_hex();
    assert_ne!(fingerprint, fingerprint.to_uppercase());
    let run = |entry: String| {
        let (server, client) = (&server, &client);
        async move {
            let (a, b) = tokio::io::duplex(1 << 16);
            let policy = ClientPolicy::Allowlist(vec![entry]);
            let config = ChannelConfig::default();
            let pin = pin(server);
            let (_, accepted) = tokio::join!(
                connect(a, &pin, Some(client), config),
                accept(b, server, &policy, config)
            );
            accepted.map(|(_, _, who)| who.map(|k| k.fingerprint_hex()))
        }
    };
    assert_eq!(
        run(fingerprint.clone()).await,
        Ok(Some(fingerprint.clone()))
    );
    assert_eq!(
        run(fingerprint.to_uppercase()).await,
        Ok(Some(fingerprint.clone()))
    );
    // Not a prefix match, and no trimming or 0x prefix.
    for entry in [
        fingerprint[..32].to_string(),
        format!("0x{fingerprint}"),
        format!(" {fingerprint}"),
        String::new(),
    ] {
        assert!(matches!(
            run(entry).await,
            Err(ChannelError::Unauthorized(_))
        ));
    }
}

/// The hybrid property of the key schedule: both traffic keys depend on
/// BOTH shared secrets. An attacker who learns one of them (X25519 by Shor,
/// or ML-KEM by a lattice break) and not the other gets different keys from
/// every guess of the missing one. Nonces and transcript also enter, and
/// the two directions never share a key.
#[test]
fn keys_depend_on_both_shared_secrets() {
    let (pq, x) = ([1u8; 32], [2u8; 32]);
    let (cn, sn, th) = ([3u8; 32], [4u8; 32], [5u8; 32]);
    let base = derive_keys(&pq, &x, &cn, &sn, th);
    assert_ne!(*base.c2s, *base.s2c);
    let variants = [
        ("ML-KEM secret", derive_keys(&[9u8; 32], &x, &cn, &sn, th)),
        ("X25519 secret", derive_keys(&pq, &[9u8; 32], &cn, &sn, th)),
        ("client nonce", derive_keys(&pq, &x, &[9u8; 32], &sn, th)),
        ("server nonce", derive_keys(&pq, &x, &cn, &[9u8; 32], th)),
        ("transcript", derive_keys(&pq, &x, &cn, &sn, [9u8; 32])),
        // The two secrets are not interchangeable either.
        ("swapped secrets", derive_keys(&x, &pq, &cn, &sn, th)),
    ];
    for (what, keys) in variants {
        assert_ne!(*keys.c2s, *base.c2s, "{what}");
        assert_ne!(*keys.s2c, *base.s2c, "{what}");
    }
    // Deterministic: the same inputs give the same keys on both sides.
    let again = derive_keys(&pq, &x, &cn, &sn, th);
    assert_eq!(*again.c2s, *base.c2s);
    assert_eq!(*again.s2c, *base.s2c);
}
