//! Hybrid post-quantum key envelope: secp256k1 ECDH **and** ML-KEM-1024.
//!
//! Drop-in shape for the messenger's `crypto::seal` / `crypto::open`
//! (ECDH + HKDF-SHA256 + XChaCha20-Poly1305), with ML-KEM added. The AEAD key
//! is derived from BOTH shared secrets, so the envelope stays confidential as
//! long as EITHER secp256k1 ECDH or ML-KEM is unbroken: a quantum computer
//! that breaks the curve still has to break ML-KEM, and a flaw in ML-KEM
//! still leaves today's ECDH.
//!
//! ```text
//! recipient public bundle (1601 bytes) = secp256k1 SEC1 (33) || ML-KEM-1024 ek (1568)
//!
//! envelope = 0x77                      version marker (v3)
//!         || ephemeral secp256k1 pub   33
//!         || ML-KEM ciphertext         1568
//!         || XChaCha20 nonce           24
//!         || ciphertext || tag         len(plaintext) + 16
//!
//! key = HKDF-SHA256(salt = "test-quantum hybrid envelope v3",
//!                   ikm  = ecdh_shared (32) || mlkem_shared (32),
//!                   info = ephemeral pub || recipient bundle || ML-KEM ciphertext || context)
//! aad = context
//! ```

use chacha20poly1305::{
    aead::{Aead, Payload},
    KeyInit, XChaCha20Poly1305, XNonce,
};
use ml_kem::{
    array::Array,
    kem::Decapsulate,
    ml_kem_1024::{Ciphertext, DecapsulationKey, EncapsulationKey},
    KeyExport, B32,
};
use sha2::Sha256;
use sha3::{Digest, Sha3_256, Sha3_512};
use zeroize::{Zeroize, Zeroizing};

/// First byte of a hybrid envelope (the messenger's v2 uses 0x76).
pub const ENVELOPE_V3: u8 = 0x77;
pub const ECDH_PUBLIC_LEN: usize = 33;
pub const KEM_PUBLIC_LEN: usize = 1568;
pub const KEM_CIPHERTEXT_LEN: usize = 1568;
/// secp256k1 public key || ML-KEM-1024 encapsulation key.
pub const PUBLIC_BUNDLE_LEN: usize = ECDH_PUBLIC_LEN + KEM_PUBLIC_LEN;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Bytes an envelope adds to its plaintext (1642).
pub const OVERHEAD: usize = 1 + ECDH_PUBLIC_LEN + KEM_CIPHERTEXT_LEN + NONCE_LEN + TAG_LEN;
/// Fresh randomness one `seal` consumes: ECDH ephemeral (32), ML-KEM m (32), nonce (24).
pub const SEAL_ENTROPY_LEN: usize = 32 + 32 + NONCE_LEN;

const HKDF_SALT: &[u8] = b"test-quantum hybrid envelope v3";
const ECDH_DOMAIN: &[u8] = b"test-quantum/envelope/secp256k1/v1";
const KEM_DOMAIN: &[u8] = b"test-quantum/envelope/ml-kem-1024/v1";

/// A recipient's decryption keys (both halves of the hybrid).
pub struct EnvelopeKeys {
    ecdh: k256::SecretKey,
    kem: DecapsulationKey,
}

impl EnvelopeKeys {
    /// Derive both keys from secret seed material (here: the 64-byte BIP-39
    /// seed). Each key gets its own domain-separated hash, so neither key,
    /// nor the ML-DSA signing key, reveals another.
    pub fn from_seed(seed: &[u8]) -> Self {
        // secp256k1 scalar: rehash in the ~2^-128 case the hash is out of range.
        let mut scalar = Sha3_256::new()
            .chain_update(ECDH_DOMAIN)
            .chain_update(seed)
            .finalize();
        let ecdh = loop {
            if let Ok(key) = k256::SecretKey::from_slice(&scalar) {
                break key;
            }
            scalar = Sha3_256::digest(scalar);
        };
        scalar.as_mut_slice().zeroize();
        // ML-KEM takes a 64-byte seed (d || z, FIPS 203).
        let mut kem_seed = Sha3_512::new()
            .chain_update(KEM_DOMAIN)
            .chain_update(seed)
            .finalize();
        let mut kem_seed_array = Array::try_from(&kem_seed[..]).expect("64 bytes");
        kem_seed.as_mut_slice().zeroize();
        let kem = DecapsulationKey::from_seed(kem_seed_array);
        kem_seed_array.as_mut_slice().zeroize();
        Self { ecdh, kem }
    }

    /// The 1601-byte public bundle other people seal to.
    pub fn public_bundle(&self) -> Vec<u8> {
        let mut out = self.ecdh.public_key().to_sec1_bytes().to_vec();
        out.extend_from_slice(&self.kem.encapsulation_key().to_bytes());
        out
    }

    /// Open an envelope sealed to this key pair for `context`.
    pub fn open(&self, context: &str, envelope: &[u8]) -> Result<Vec<u8>, String> {
        if envelope.first() != Some(&ENVELOPE_V3) {
            return Err("not a hybrid (v3) envelope".into());
        }
        if envelope.len() < OVERHEAD {
            return Err("envelope too short".into());
        }
        let (ephemeral, rest) = envelope[1..].split_at(ECDH_PUBLIC_LEN);
        let (kem_ct, sealed) = rest.split_at(KEM_CIPHERTEXT_LEN);

        let ephemeral_key =
            k256::PublicKey::from_sec1_bytes(ephemeral).map_err(|_| "invalid ephemeral key")?;
        let ecdh_shared =
            k256::ecdh::diffie_hellman(self.ecdh.to_nonzero_scalar(), ephemeral_key.as_affine());
        let ct = Ciphertext::try_from(kem_ct).map_err(|_| "invalid ML-KEM ciphertext")?;
        // ML-KEM never fails here: a wrong ciphertext yields a pseudorandom
        // key (implicit rejection), and the AEAD tag check below refuses it.
        let mut kem_shared = self.kem.decapsulate(&ct);

        let key = derive_key(
            ecdh_shared.raw_secret_bytes(),
            &kem_shared,
            ephemeral,
            &self.public_bundle(),
            kem_ct,
            context,
        );
        kem_shared.as_mut_slice().zeroize();
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        XChaCha20Poly1305::new_from_slice(&key[..])
            .map_err(|_| "invalid key")?
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| "envelope authentication failed".to_string())
    }
}

/// Seal `plaintext` to `recipient_bundle` for `context`, using OS randomness.
pub fn seal(recipient_bundle: &[u8], context: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let mut entropy = [0u8; SEAL_ENTROPY_LEN];
    crate::wallet::fill_random(&mut entropy)?;
    seal_with_entropy(recipient_bundle, context, plaintext, &entropy)
}

/// [`seal`] with caller-supplied randomness. `entropy` MUST be fresh,
/// uniformly random and never reused; exposed for tests.
pub fn seal_with_entropy(
    recipient_bundle: &[u8],
    context: &str,
    plaintext: &[u8],
    entropy: &[u8; SEAL_ENTROPY_LEN],
) -> Result<Vec<u8>, String> {
    if recipient_bundle.len() != PUBLIC_BUNDLE_LEN {
        return Err(format!(
            "recipient key must be {PUBLIC_BUNDLE_LEN} bytes, got {}",
            recipient_bundle.len()
        ));
    }
    let (ecdh_pub, kem_pub) = recipient_bundle.split_at(ECDH_PUBLIC_LEN);
    let (eph_bytes, rest) = entropy.split_at(32);
    let (kem_m, nonce) = rest.split_at(32);

    // Classical half: ephemeral-static ECDH on secp256k1.
    let recipient_ecdh = k256::PublicKey::from_sec1_bytes(ecdh_pub)
        .map_err(|_| "invalid recipient secp256k1 key")?;
    let ephemeral = k256::SecretKey::from_slice(eph_bytes).map_err(|_| "bad randomness, retry")?;
    let ephemeral_public = ephemeral.public_key().to_sec1_bytes();
    let ecdh_shared =
        k256::ecdh::diffie_hellman(ephemeral.to_nonzero_scalar(), recipient_ecdh.as_affine());

    // Post-quantum half: ML-KEM-1024 encapsulation.
    let ek = EncapsulationKey::new(
        &Array::try_from(kem_pub).map_err(|_| "invalid recipient ML-KEM key")?,
    )
    .map_err(|_| "invalid recipient ML-KEM key")?;
    let mut m = B32::try_from(kem_m).expect("32 bytes");
    let (kem_ct, mut kem_shared) = ek.encapsulate_deterministic(&m);
    m.as_mut_slice().zeroize();

    let key = derive_key(
        ecdh_shared.raw_secret_bytes(),
        &kem_shared,
        &ephemeral_public,
        recipient_bundle,
        &kem_ct,
        context,
    );
    kem_shared.as_mut_slice().zeroize();
    let ciphertext = XChaCha20Poly1305::new_from_slice(&key[..])
        .map_err(|_| "invalid key")?
        .encrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| "encryption failed")?;

    let mut out = Vec::with_capacity(OVERHEAD + plaintext.len());
    out.push(ENVELOPE_V3);
    out.extend_from_slice(&ephemeral_public);
    out.extend_from_slice(&kem_ct);
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Both shared secrets go in as key material; everything public that the
/// two sides must agree on goes into `info`, so altering any of it (the
/// ephemeral key, the recipient, the ML-KEM ciphertext, the context) changes
/// the key.
fn derive_key(
    ecdh_shared: &[u8],
    kem_shared: &[u8],
    ephemeral_public: &[u8],
    recipient_bundle: &[u8],
    kem_ciphertext: &[u8],
    context: &str,
) -> Zeroizing<[u8; 32]> {
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(ecdh_shared);
    ikm[32..].copy_from_slice(kem_shared);
    let mut info = Vec::with_capacity(
        ephemeral_public.len() + recipient_bundle.len() + kem_ciphertext.len() + context.len(),
    );
    info.extend_from_slice(ephemeral_public);
    info.extend_from_slice(recipient_bundle);
    info.extend_from_slice(kem_ciphertext);
    info.extend_from_slice(context.as_bytes());
    let mut key = Zeroizing::new([0u8; 32]);
    hkdf::Hkdf::<Sha256>::new(Some(HKDF_SALT), &ikm[..])
        .expand(&info, key.as_mut_slice())
        .expect("32 bytes is a valid HKDF-SHA256 length");
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(b: u8) -> EnvelopeKeys {
        EnvelopeKeys::from_seed(&[b; 64])
    }
    const CTX: &str = "room-1:7";

    #[test]
    fn sizes() {
        let k = keys(1);
        assert_eq!(k.public_bundle().len(), PUBLIC_BUNDLE_LEN);
        assert_eq!(PUBLIC_BUNDLE_LEN, 1601);
        let env = seal(&k.public_bundle(), CTX, &[0u8; 32]).unwrap();
        assert_eq!(env.len(), 32 + OVERHEAD);
        assert_eq!(env[0], ENVELOPE_V3);
    }

    #[test]
    fn round_trip() {
        let k = keys(2);
        let room_key = [9u8; 32];
        let env = seal(&k.public_bundle(), CTX, &room_key).unwrap();
        assert_eq!(k.open(CTX, &env).unwrap(), room_key);
        // Empty and large plaintexts too.
        assert_eq!(
            k.open(CTX, &seal(&k.public_bundle(), CTX, b"").unwrap())
                .unwrap(),
            b""
        );
        let big = vec![7u8; 10_000];
        assert_eq!(
            k.open(CTX, &seal(&k.public_bundle(), CTX, &big).unwrap())
                .unwrap(),
            big
        );
    }

    #[test]
    fn sealing_is_randomized() {
        let k = keys(3);
        let a = seal(&k.public_bundle(), CTX, b"same").unwrap();
        let b = seal(&k.public_bundle(), CTX, b"same").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn wrong_recipient_or_context_fails() {
        let (a, b) = (keys(4), keys(5));
        let env = seal(&a.public_bundle(), CTX, b"secret").unwrap();
        assert!(b.open(CTX, &env).is_err());
        assert!(a.open("room-1:8", &env).is_err());
        assert!(a.open("room-2:7", &env).is_err());
    }

    /// One flipped bit anywhere in the envelope must be refused.
    #[test]
    fn every_region_is_authenticated() {
        let k = keys(6);
        let env = seal(&k.public_bundle(), CTX, b"secret room key").unwrap();
        let kem_at = 1 + ECDH_PUBLIC_LEN;
        let nonce_at = kem_at + KEM_CIPHERTEXT_LEN;
        for at in [
            0,
            1,
            2,
            33,
            kem_at,
            kem_at + 700,
            nonce_at - 1,
            nonce_at,
            nonce_at + NONCE_LEN,
            env.len() - 1,
        ] {
            let mut bad = env.clone();
            bad[at] ^= 1;
            assert!(k.open(CTX, &bad).is_err(), "flip at byte {at} was accepted");
        }
        assert!(k.open(CTX, &env[..env.len() - 1]).is_err());
        assert!(k.open(CTX, &env[..100]).is_err());
        assert!(k.open(CTX, &[]).is_err());
    }

    /// The hybrid property: the key depends on BOTH shared secrets. A
    /// recipient holding only the right ECDH key, or only the right ML-KEM
    /// key, cannot open the envelope.
    #[test]
    fn both_halves_are_required() {
        let (right, other) = (keys(7), keys(8));
        let env = seal(&right.public_bundle(), CTX, b"secret").unwrap();
        let only_ecdh = EnvelopeKeys {
            ecdh: right.ecdh.clone(),
            kem: other.kem.clone(),
        };
        let only_kem = EnvelopeKeys {
            ecdh: other.ecdh.clone(),
            kem: right.kem.clone(),
        };
        // (Public bundle differs too, so rebuild the key the attacker would
        // compute if they also knew the true bundle.)
        assert!(only_ecdh.open(CTX, &env).is_err());
        assert!(only_kem.open(CTX, &env).is_err());
        assert!(right.open(CTX, &env).is_ok());

        let ss = [1u8; 32];
        let base = derive_key(&ss, &ss, b"e", b"r", b"c", CTX);
        assert_ne!(base, derive_key(&[2u8; 32], &ss, b"e", b"r", b"c", CTX));
        assert_ne!(base, derive_key(&ss, &[2u8; 32], b"e", b"r", b"c", CTX));
    }

    #[test]
    fn bad_recipient_keys_are_refused() {
        assert!(seal(&[0u8; 10], CTX, b"x").is_err());
        assert!(seal(&[0u8; PUBLIC_BUNDLE_LEN], CTX, b"x").is_err());
        // Valid secp256k1 half, ML-KEM half with out-of-range coefficients.
        let mut bundle = keys(9).public_bundle();
        for b in &mut bundle[ECDH_PUBLIC_LEN..ECDH_PUBLIC_LEN + 64] {
            *b = 0xff;
        }
        assert!(seal(&bundle, CTX, b"x").is_err());
    }

    #[test]
    fn deterministic_with_fixed_entropy_and_keys_from_seed() {
        let k = keys(10);
        assert_eq!(k.public_bundle(), keys(10).public_bundle());
        assert_ne!(k.public_bundle(), keys(11).public_bundle());
        let e = [5u8; SEAL_ENTROPY_LEN];
        let a = seal_with_entropy(&k.public_bundle(), CTX, b"x", &e).unwrap();
        assert_eq!(
            a,
            seal_with_entropy(&k.public_bundle(), CTX, b"x", &e).unwrap()
        );
        assert_eq!(k.open(CTX, &a).unwrap(), b"x");
    }

    /// Known answer: an envelope sealed with fixed randomness to a fixed
    /// recipient. Its bytes depend on the key derivation (`HKDF_SALT`, the
    /// order of the two shared secrets, the `info` layout) and on the layout
    /// of the envelope. A change to any of them makes every envelope sealed
    /// before unreadable, and nothing else would notice: seal and open would
    /// still agree with each other. This value was produced by this code
    /// once and must never change.
    #[test]
    fn known_answer_envelope() {
        let recipient = crate::wallet::Wallet::from_entropy(&[1; 32]);
        let entropy = [5u8; SEAL_ENTROPY_LEN];
        let sealed = seal_with_entropy(
            &recipient.encryption_public_key(),
            "kat-context",
            b"known answer",
            &entropy,
        )
        .unwrap();
        assert_eq!(sealed.len(), OVERHEAD + 12);
        assert_eq!(
            hex::encode(Sha3_256::digest(&sealed)),
            "461e84f76a77c2764f8d181a4fe2c9ae0ab69ede388a8ed28a0604b2d1eff3da"
        );
        assert_eq!(
            recipient.open_envelope("kat-context", &sealed).unwrap(),
            b"known answer"
        );
    }
}
