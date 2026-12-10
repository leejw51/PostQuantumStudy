//! Canonical-encoding tests: the bug class of Abelian ASA-2026-001
//! (ABEL-001), where a decoder accepted a lattice element with a coefficient
//! shifted by q. Verification worked mod q, the double-spend tag was a hash
//! of the bytes, so one coin had several tags.
//!
//! Rule under test: every value this code decodes has exactly one accepted
//! byte encoding. Anything keyed on bytes (transcript hash, fingerprint,
//! replay protection) therefore cannot be made to disagree with what the
//! cryptography verifies.

use super::{
    handshake::{
        server_respond, verify_client_finish, x25519_is_canonical, ClientHandshake, ClientHello,
        ServerHello,
    },
    identity::{HybridPublicKey, Identity, ED25519_PK_LEN, ED25519_SIG_LEN, SEED_LEN},
    record::{Direction, Opener, Sealer},
    ChannelError, ServerPin, DEFAULT_REKEY_AFTER, SUITE_X25519_MLKEM768, SUITE_X25519_ONLY,
};

fn id(b: u8) -> Identity {
    Identity::from_seed(&[b; SEED_LEN])
}

const MLKEM_Q: u16 = 3329;

/// Read / write coefficient `i` of an ML-KEM ByteEncode_12 string.
fn kem_coeff(bytes: &[u8], i: usize) -> u16 {
    let at = i / 2 * 3;
    let (b0, b1, b2) = (bytes[at] as u16, bytes[at + 1] as u16, bytes[at + 2] as u16);
    if i.is_multiple_of(2) {
        b0 | (b1 & 0x0f) << 8
    } else {
        b1 >> 4 | b2 << 4
    }
}

fn set_kem_coeff(bytes: &mut [u8], i: usize, v: u16) {
    let at = i / 2 * 3;
    if i.is_multiple_of(2) {
        bytes[at] = v as u8;
        bytes[at + 1] = (bytes[at + 1] & 0xf0) | (v >> 8) as u8;
    } else {
        bytes[at + 1] = (bytes[at + 1] & 0x0f) | ((v & 0x0f) << 4) as u8;
        bytes[at + 2] = (v >> 4) as u8;
    }
}

/// ABEL-001 itself, on our lattice key: shift one coefficient of the ML-KEM
/// public key by +q. It is the same polynomial mod q, in different bytes.
/// The decoder must refuse it.
#[test]
fn mlkem_key_with_coefficient_shifted_by_q_is_rejected() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let ch = ClientHello::decode(hs.hello_bytes()).unwrap();
    assert!(server_respond(&ch.encode(), &server).is_ok(), "control");

    let mut shifted = 0;
    for i in 0..768 {
        let c = kem_coeff(&ch.mlkem_pk, i);
        assert!(c < MLKEM_Q, "an honest key is already reduced");
        // Only coefficients below 4096 - q still fit in 12 bits after +q.
        if c + MLKEM_Q < 4096 {
            let mut alias = ch.clone();
            set_kem_coeff(&mut alias.mlkem_pk, i, c + MLKEM_Q);
            assert_eq!(
                kem_coeff(&alias.mlkem_pk, i) % MLKEM_Q,
                c,
                "same value mod q"
            );
            assert_ne!(alias.mlkem_pk, ch.mlkem_pk, "different bytes");
            assert_eq!(
                server_respond(&alias.encode(), &server).err(),
                Some(ChannelError::InvalidKey("ML-KEM-768 key encoding")),
                "coefficient {i} shifted by q was accepted"
            );
            shifted += 1;
        }
    }
    assert!(shifted > 50, "only {shifted} coefficients could be shifted");
}

/// X25519 ignores bit 255 of a public key, so `pk` and `pk | 0x80` are the
/// same key and give the same shared secret. Only one may be accepted.
#[test]
fn x25519_key_with_top_bit_set_is_rejected() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let ch = ClientHello::decode(hs.hello_bytes()).unwrap();
    let mut alias = ch.clone();
    alias.x25519_pk[31] |= 0x80;

    // Proof that it IS the same logical key: identical Diffie-Hellman output.
    let secret = x25519_dalek::StaticSecret::from([9u8; 32]);
    assert_eq!(
        secret.diffie_hellman(&ch.x25519_pk.into()).as_bytes(),
        secret.diffie_hellman(&alias.x25519_pk.into()).as_bytes()
    );
    assert!(x25519_is_canonical(&ch.x25519_pk));
    assert!(!x25519_is_canonical(&alias.x25519_pk));
    assert!(server_respond(&ch.encode(), &server).is_ok());
    assert_eq!(
        server_respond(&alias.encode(), &server).err(),
        Some(ChannelError::InvalidKey("non-canonical X25519 public key"))
    );
}

/// u and u + p are the same field element. p = 2^255 - 19.
#[test]
fn x25519_key_not_reduced_mod_p_is_rejected() {
    let mut p = [0xffu8; 32];
    p[0] = 0xed;
    p[31] = 0x7f;
    // u = 9 is the base point; 9 + p is its alias.
    let mut nine = [0u8; 32];
    nine[0] = 9;
    let mut nine_plus_p = p;
    nine_plus_p[0] = 0xed + 9;
    let secret = x25519_dalek::StaticSecret::from([7u8; 32]);
    assert_eq!(
        secret.diffie_hellman(&nine.into()).as_bytes(),
        secret.diffie_hellman(&nine_plus_p.into()).as_bytes(),
        "same key, two encodings"
    );
    assert!(x25519_is_canonical(&nine));
    assert!(!x25519_is_canonical(&nine_plus_p));
    assert!(!x25519_is_canonical(&p), "p itself aliases 0");
    let mut max = [0xffu8; 32];
    max[31] = 0x7f;
    assert!(!x25519_is_canonical(&max));
    let mut p_minus_1 = p;
    p_minus_1[0] = 0xec;
    assert!(x25519_is_canonical(&p_minus_1), "largest reduced value");

    // And the client applies the same rule to the server's share.
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let (sh, _) = server_respond(hs.hello_bytes(), &server).unwrap();
    let mut sh = ServerHello::decode(&sh).unwrap();
    sh.x25519_pk[31] |= 0x80;
    assert_eq!(
        hs.finish(&sh.encode(), &ServerPin::TrustOnFirstUse).err(),
        Some(ChannelError::InvalidKey("non-canonical X25519 public key"))
    );
}

/// The fingerprint a client pins is SHA3(key bytes). An Ed25519 key with a
/// second encoding would have a second fingerprint, so aliases and
/// small-order points are refused at decode.
#[test]
fn ed25519_key_aliases_are_rejected() {
    let good = id(1).public().encode();
    assert!(HybridPublicKey::decode(&good).is_ok());
    let with_ed = |ed: [u8; ED25519_PK_LEN]| {
        let mut bytes = good.clone();
        bytes[..ED25519_PK_LEN].copy_from_slice(&ed);
        HybridPublicKey::decode(&bytes)
    };
    // Identity point (y = 1): small order.
    let mut identity = [0u8; 32];
    identity[0] = 1;
    assert!(with_ed(identity).is_err());
    // The same point written as y = p + 1: non-canonical AND small order.
    let mut alias = [0xffu8; 32];
    alias[0] = 0xee;
    alias[31] = 0x7f;
    assert!(with_ed(alias).is_err());
    // y = 0 with the sign bit set / clear: order 4.
    assert!(with_ed([0u8; 32]).is_err());
    // y = p (aliases y = 0).
    let mut p = [0xffu8; 32];
    p[0] = 0xed;
    p[31] = 0x7f;
    assert!(with_ed(p).is_err());
    // Not on the curve at all.
    let mut off = [0u8; 32];
    off[0] = 2;
    assert!(with_ed(off).is_err());
}

/// Signature malleability: no second byte string verifies for the same
/// message. Ed25519: S + L is the classic alias. ML-DSA: the hint section at
/// the end has unused bits and an ordering rule that decoders must enforce.
#[test]
fn signatures_have_one_accepted_encoding() {
    let signer = id(3);
    let sig = signer.sign(b"label", b"message");
    assert!(signer.public().verify(b"label", b"message", &sig).is_ok());

    // Ed25519 S -> S + L (L = group order), little-endian add on bytes 32..64.
    const L: [u8; 32] = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let mut malleated = sig.clone();
    let mut carry = 0u16;
    for i in 0..32 {
        let sum = malleated[32 + i] as u16 + L[i] as u16 + carry;
        malleated[32 + i] = sum as u8;
        carry = sum >> 8;
    }
    assert_ne!(malleated, sig);
    assert!(signer
        .public()
        .verify(b"label", b"message", &malleated)
        .is_err());

    // ML-DSA-65 hint section: the last omega + k = 55 + 6 bytes. Every single
    // bit flip there must be refused (padding must be zero, indices sorted).
    let hint_start = sig.len() - 61;
    for byte in hint_start..sig.len() {
        for bit in 0..8 {
            let mut bad = sig.clone();
            bad[byte] ^= 1 << bit;
            assert!(
                signer.public().verify(b"label", b"message", &bad).is_err(),
                "hint byte {byte} bit {bit}: a second encoding verified"
            );
        }
    }
    // And a sample across the rest of the ML-DSA half.
    for byte in (ED25519_SIG_LEN..hint_start).step_by(53) {
        let mut bad = sig.clone();
        bad[byte] ^= 0x80;
        assert!(signer.public().verify(b"label", b"message", &bad).is_err());
    }
}

/// One logical offer, one encoding: duplicated or reordered suite lists are
/// refused at decode, before they reach the transcript hash.
#[test]
fn suite_list_has_one_encoding() {
    let server = id(1);
    let hs = ClientHandshake::start().unwrap();
    let base = ClientHello::decode(hs.hello_bytes()).unwrap();
    for (suites, ok) in [
        (vec![SUITE_X25519_MLKEM768], true),
        (vec![SUITE_X25519_ONLY, SUITE_X25519_MLKEM768], true),
        (vec![SUITE_X25519_MLKEM768, SUITE_X25519_MLKEM768], false),
        (vec![SUITE_X25519_MLKEM768, SUITE_X25519_ONLY], false),
        (
            vec![SUITE_X25519_ONLY, SUITE_X25519_ONLY, SUITE_X25519_MLKEM768],
            false,
        ),
    ] {
        let mut ch = base.clone();
        ch.suites = suites.clone();
        assert_eq!(
            server_respond(&ch.encode(), &server).is_ok(),
            ok,
            "suites {suites:?}"
        );
    }
}

/// Decoding then encoding gives back the same bytes for every message type,
/// and every message refuses trailing bytes.
#[test]
fn decode_encode_is_the_identity_and_trailing_bytes_are_rejected() {
    let (server, client) = (id(1), id(2));
    let hs = ClientHandshake::start().unwrap();
    let ch = hs.hello_bytes().to_vec();
    let (sh, keys) = server_respond(&ch, &server).unwrap();
    assert_eq!(ClientHello::decode(&ch).unwrap().encode(), ch);
    assert_eq!(ServerHello::decode(&sh).unwrap().encode(), sh);
    let pk = server.public().encode();
    assert_eq!(HybridPublicKey::decode(&pk).unwrap().encode(), pk);

    let finish = super::handshake::client_finish(Some(&client), &keys.transcript_hash);
    assert!(verify_client_finish(&finish, &keys.transcript_hash).is_ok());
    for msg in [&ch, &sh, &pk, &finish] {
        let mut long = msg.clone();
        long.push(0);
        assert!(ClientHello::decode(&long).is_err());
        assert!(ServerHello::decode(&long).is_err());
        assert!(HybridPublicKey::decode(&long).is_err());
        assert!(verify_client_finish(&long, &keys.transcript_hash).is_err());
    }
}

/// "A replay cache keyed by frame hash cannot be bypassed by re-encoding."
/// This channel has no such cache to bypass: a frame is accepted only at its
/// own position in the stream, whatever its bytes are. Every re-encoding of
/// an already accepted frame is refused, and so is the original.
#[test]
fn replay_protection_does_not_depend_on_frame_bytes() {
    let key = [7u8; 32];
    let mut sealer = Sealer::new(&key, Direction::ClientToServer, DEFAULT_REKEY_AFTER);
    let mut opener = Opener::new(&key, Direction::ClientToServer, DEFAULT_REKEY_AFTER);
    let frame = sealer.seal(b"spend coin 1").unwrap();
    assert!(opener.open_frame(&frame).is_ok());

    let mut variants = vec![frame.clone()];
    // Trailing byte, with and without the length prefix adjusted.
    let mut v = frame.clone();
    v.push(0);
    variants.push(v.clone());
    let len = (v.len() - 4) as u32;
    v[..4].copy_from_slice(&len.to_be_bytes());
    variants.push(v);
    // Any single-bit change.
    for byte in 0..frame.len() {
        let mut v = frame.clone();
        v[byte] ^= 1;
        variants.push(v);
    }
    for (i, v) in variants.iter().enumerate() {
        assert!(
            opener.open_frame(v).is_err(),
            "variant {i} was accepted twice"
        );
    }
    assert_eq!(opener.seq(), 1, "no variant advanced the stream");
}
