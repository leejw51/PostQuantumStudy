//! Hybrid identity: Ed25519 + ML-DSA-65. A signature is valid only if BOTH
//! halves verify, so forging one needs a break of both schemes.

use ed25519_dalek::Signer as _;
use ml_dsa::{
    signature::{Keypair, Signer, Verifier},
    EncodedVerifyingKey, MlDsa65, Signature, SigningKey, VerifyingKey,
};
use sha3::{Digest, Sha3_256};
use zeroize::{Zeroize, Zeroizing};

use super::{random, ChannelError, Cursor};

pub const ED25519_PK_LEN: usize = 32;
pub const ED25519_SIG_LEN: usize = 64;
pub const MLDSA65_PK_LEN: usize = 1952;
pub const MLDSA65_SIG_LEN: usize = 3309;
pub const HYBRID_PK_LEN: usize = ED25519_PK_LEN + MLDSA65_PK_LEN;
pub const HYBRID_SIG_LEN: usize = ED25519_SIG_LEN + MLDSA65_SIG_LEN;
/// Secret seed: 32 bytes for Ed25519 || 32 bytes for ML-DSA-65.
pub const SEED_LEN: usize = 64;

/// A hybrid signing identity. Holds only the 64-byte seed; keys are expanded
/// per use. No `Debug`: the seed must not reach logs.
pub struct Identity {
    seed: Zeroizing<[u8; SEED_LEN]>,
    public: HybridPublicKey,
}

impl Identity {
    pub fn generate() -> Result<Self, ChannelError> {
        Ok(Self::from_seed(&Zeroizing::new(random::<SEED_LEN>()?)))
    }

    pub fn from_seed(seed: &[u8; SEED_LEN]) -> Self {
        let (ed, pq) = Self::expand(seed);
        let mut mldsa = [0u8; MLDSA65_PK_LEN];
        mldsa.copy_from_slice(&pq.verifying_key().encode());
        Self {
            seed: Zeroizing::new(*seed),
            public: HybridPublicKey {
                ed25519: ed.verifying_key().to_bytes(),
                mldsa: Box::new(mldsa),
            },
        }
    }

    fn expand(seed: &[u8; SEED_LEN]) -> (ed25519_dalek::SigningKey, SigningKey<MlDsa65>) {
        let mut ed_seed = Zeroizing::new([0u8; 32]);
        ed_seed.copy_from_slice(&seed[..32]);
        let mut pq_seed = ml_dsa::Seed::default();
        pq_seed.copy_from_slice(&seed[32..]);
        let pq = SigningKey::<MlDsa65>::from_seed(&pq_seed);
        // The ML-DSA half of the seed is a plain array: wipe this copy. The
        // expanded keys wipe themselves when dropped.
        pq_seed.as_mut_slice().zeroize();
        (ed25519_dalek::SigningKey::from_bytes(&ed_seed), pq)
    }

    /// The secret seed, for persisting the identity.
    pub fn seed(&self) -> &[u8; SEED_LEN] {
        &self.seed
    }

    pub fn public(&self) -> &HybridPublicKey {
        &self.public
    }

    /// `Ed25519(label || msg) || ML-DSA-65(label || msg)`.
    pub fn sign(&self, label: &[u8], msg: &[u8]) -> Vec<u8> {
        let (ed, pq) = Self::expand(&self.seed);
        let input = [label, msg].concat();
        let mut out = Vec::with_capacity(HYBRID_SIG_LEN);
        out.extend_from_slice(&ed.sign(&input).to_bytes());
        let sig: Signature<MlDsa65> = pq.sign(&input);
        out.extend_from_slice(&sig.encode());
        out
    }
}

/// Public half of an [`Identity`].
#[derive(Clone, PartialEq, Eq)]
pub struct HybridPublicKey {
    ed25519: [u8; ED25519_PK_LEN],
    mldsa: Box<[u8; MLDSA65_PK_LEN]>,
}

impl std::fmt::Debug for HybridPublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HybridPublicKey({})", self.fingerprint_hex())
    }
}

impl HybridPublicKey {
    pub fn encode(&self) -> Vec<u8> {
        [&self.ed25519[..], &self.mldsa[..]].concat()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ChannelError> {
        let mut c = Cursor::new(bytes);
        let ed25519 = c.array::<ED25519_PK_LEN>("hybrid public key")?;
        let mldsa = Box::new(c.array::<MLDSA65_PK_LEN>("hybrid public key")?);
        c.finish("hybrid public key has trailing bytes")?;
        // The fingerprint is a hash of these bytes, so each key must have
        // exactly one encoding (Abelian ASA-2026-001). Ed25519 decompression
        // accepts y >= p and a few other aliases; re-encode and compare, and
        // refuse small-order points. The ML-DSA-65 half is rho (any 32 bytes)
        // and t1 packed in 10 bits per coefficient with every pattern in
        // range, so its fixed-length encoding is already unique.
        let point = ed25519_dalek::VerifyingKey::from_bytes(&ed25519)
            .map_err(|_| ChannelError::InvalidKey("Ed25519 public key"))?;
        if point.is_weak() || point.to_edwards().compress().to_bytes() != ed25519 {
            return Err(ChannelError::InvalidKey(
                "non-canonical or small-order Ed25519 public key",
            ));
        }
        Ok(Self { ed25519, mldsa })
    }

    /// SHA3-256 of the encoded key. This is what a client pins.
    pub fn fingerprint(&self) -> [u8; 32] {
        Sha3_256::digest(self.encode()).into()
    }

    pub fn fingerprint_hex(&self) -> String {
        hex::encode(self.fingerprint())
    }

    /// Verify a hybrid signature. BOTH halves must verify (AND, not OR): with
    /// OR, breaking the weaker scheme would be enough to forge.
    pub fn verify(&self, label: &[u8], msg: &[u8], sig: &[u8]) -> Result<(), ChannelError> {
        if sig.len() != HYBRID_SIG_LEN {
            return Err(ChannelError::Malformed("hybrid signature length"));
        }
        let (ed_sig, pq_sig) = sig.split_at(ED25519_SIG_LEN);
        let input = [label, msg].concat();

        let ed_key = ed25519_dalek::VerifyingKey::from_bytes(&self.ed25519)
            .map_err(|_| ChannelError::InvalidKey("Ed25519 public key"))?;
        let ed_sig = ed25519_dalek::Signature::from_slice(ed_sig)
            .map_err(|_| ChannelError::BadSignature("Ed25519"))?;
        // Evaluate both halves before deciding, so the outcome does not reveal
        // which half an attacker got right first.
        // verify_strict: also refuses non-canonical R and small-order points,
        // so a signature has one accepted encoding.
        let ed_ok = ed_key.verify_strict(&input, &ed_sig).is_ok();

        let enc = EncodedVerifyingKey::<MlDsa65>::try_from(&self.mldsa[..])
            .map_err(|_| ChannelError::InvalidKey("ML-DSA-65 public key"))?;
        let pq_key = VerifyingKey::<MlDsa65>::decode(&enc);
        let pq_ok = match Signature::<MlDsa65>::try_from(pq_sig) {
            Ok(sig) => pq_key.verify(&input, &sig).is_ok(),
            Err(_) => false,
        };

        match (ed_ok, pq_ok) {
            (true, true) => Ok(()),
            (false, _) => Err(ChannelError::BadSignature("Ed25519")),
            (true, false) => Err(ChannelError::BadSignature("ML-DSA-65")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_verify_and_sizes() {
        let id = Identity::from_seed(&[7u8; SEED_LEN]);
        let sig = id.sign(b"label", b"msg");
        assert_eq!(sig.len(), HYBRID_SIG_LEN);
        assert_eq!(id.public().encode().len(), HYBRID_PK_LEN);
        assert!(id.public().verify(b"label", b"msg", &sig).is_ok());
        assert!(id.public().verify(b"other", b"msg", &sig).is_err());
        assert!(id.public().verify(b"label", b"msG", &sig).is_err());
        let again = HybridPublicKey::decode(&id.public().encode()).unwrap();
        assert_eq!(&again, id.public());
        assert!(HybridPublicKey::decode(&[0u8; 10]).is_err());
    }

    /// AND, not OR: a signature with only one valid half is refused, and the
    /// error names the half that failed.
    #[test]
    fn each_half_is_required() {
        let (a, b) = (
            Identity::from_seed(&[1u8; SEED_LEN]),
            Identity::from_seed(&[2u8; SEED_LEN]),
        );
        let (sa, sb) = (a.sign(b"l", b"m"), b.sign(b"l", b"m"));
        // Valid Ed25519 half from A, ML-DSA half from B.
        let ed_only = [&sa[..ED25519_SIG_LEN], &sb[ED25519_SIG_LEN..]].concat();
        let pq_only = [&sb[..ED25519_SIG_LEN], &sa[ED25519_SIG_LEN..]].concat();
        assert_eq!(
            a.public().verify(b"l", b"m", &ed_only),
            Err(ChannelError::BadSignature("ML-DSA-65"))
        );
        assert_eq!(
            a.public().verify(b"l", b"m", &pq_only),
            Err(ChannelError::BadSignature("Ed25519"))
        );
        assert!(a.public().verify(b"l", b"m", &sa[..100]).is_err());
    }
}
