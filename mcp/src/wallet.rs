//! Post-quantum wallet demo using ML-DSA-87 (FIPS 204) from RustCrypto `ml-dsa`.
//!
//! Derivation (demo-specific, there is no standard HD path for ML-DSA yet):
//!
//! ```text
//! 32 bytes entropy -> 24-word BIP-39 mnemonic
//! mnemonic (+ empty passphrase) -> 64-byte BIP-39 seed (PBKDF2-HMAC-SHA512)
//! SHA3-256(DOMAIN || bip39_seed) -> 32-byte ML-DSA seed (xi)
//! ML-DSA-87.KeyGen(xi) -> signing key / 2592-byte public key
//! address = last 20 bytes of keccak256(public key), EIP-55 checksummed
//! ```
//!
//! The address has the same *shape* as a Cronos / Ethereum address, but it is
//! NOT a normal secp256k1 account. See README.

use bip39::Mnemonic;
use ml_dsa::{
    signature::{Keypair, Signer, Verifier},
    EncodedVerifyingKey, MlDsa87, Seed, Signature, SigningKey, VerifyingKey,
};
use sha3::{Digest, Keccak256, Sha3_256};
use zeroize::{Zeroize, Zeroizing};

use crate::envelope;

/// Fill `buf` from the platform CSPRNG (OS, or Web Crypto under WASM).
pub fn fill_random(buf: &mut [u8]) -> Result<(), String> {
    getrandom::fill(buf).map_err(|e| format!("no OS randomness: {e}"))
}

/// A fresh 24-word BIP-39 mnemonic from 256 bits of operating-system
/// randomness (`getrandom`: the kernel's generator, not a seeded or
/// user-space one). The entropy is wiped; the phrase wipes itself when
/// dropped.
pub fn random_mnemonic() -> Result<Zeroizing<String>, String> {
    let mut entropy = Zeroizing::new([0u8; 32]);
    fill_random(entropy.as_mut_slice())?;
    let mut mnemonic = Mnemonic::from_entropy(entropy.as_slice())
        .map_err(|e| format!("could not build a mnemonic: {e}"))?;
    let phrase = Zeroizing::new(mnemonic.to_string());
    mnemonic.zeroize();
    Ok(phrase)
}

/// Cronos EVM mainnet chain id.
pub const CRONOS_MAINNET_CHAIN_ID: u64 = 25;
/// ML-DSA-87 public key size in bytes.
pub const PUBLIC_KEY_LEN: usize = 2592;
/// ML-DSA-87 signature size in bytes.
pub const SIGNATURE_LEN: usize = 4627;

/// Domain separator for mnemonic-seed -> ML-DSA-seed derivation.
const SEED_DOMAIN: &[u8] = b"test-quantum/ml-dsa-87/seed/v1";
/// Domain separator for mnemonic-seed + index -> per-wallet seed.
const INDEX_DOMAIN: &[u8] = b"pq-mcp/wallet-index/v1";

/// A post-quantum wallet: mnemonic + ML-DSA-87 key pair.
///
/// No `Debug`. Dropping it wipes the mnemonic here; the signing key and the
/// envelope keys wipe themselves (`ZeroizeOnDrop` in `ml-dsa`, `ml-kem`,
/// `k256`).
pub struct Wallet {
    mnemonic: Mnemonic,
    index: u32,
    signing_key: SigningKey<MlDsa87>,
    envelope_keys: envelope::EnvelopeKeys,
}

impl Drop for Wallet {
    fn drop(&mut self) {
        self.mnemonic.zeroize();
    }
}

impl Wallet {
    /// Create a new random wallet from OS entropy.
    pub fn random() -> Result<Self, String> {
        let mut entropy = Zeroizing::new([0u8; 32]);
        fill_random(entropy.as_mut_slice())?;
        Ok(Self::from_entropy(&entropy))
    }

    /// Create a new wallet from 32 bytes of entropy (24-word mnemonic).
    pub fn from_entropy(entropy: &[u8; 32]) -> Self {
        let mnemonic = Mnemonic::from_entropy(entropy).expect("32 bytes is valid entropy");
        Self::from_parsed(mnemonic, 0)
    }

    /// Restore the first wallet (index 0) of a BIP-39 mnemonic phrase.
    pub fn from_mnemonic(phrase: &str) -> Result<Self, String> {
        Self::from_mnemonic_index(phrase, 0)
    }

    /// Restore wallet number `index` of a mnemonic. One mnemonic gives many
    /// wallets: index 0 is the first, index 1 the second, and so on. Each has
    /// its own keys and address, and none reveals another.
    pub fn from_mnemonic_index(phrase: &str, index: u32) -> Result<Self, String> {
        let mnemonic =
            Mnemonic::parse(phrase.trim()).map_err(|e| format!("invalid mnemonic: {e}"))?;
        // BIP-39 also allows 12 to 21 words. Those carry 128 to 224 bits,
        // too little for an ML-DSA-87 key, so only 24 words are accepted.
        if mnemonic.word_count() != 24 {
            return Err(format!(
                "invalid mnemonic: {} words, this wallet needs 24",
                mnemonic.word_count()
            ));
        }
        Ok(Self::from_parsed(mnemonic, index))
    }

    /// Which wallet of its mnemonic this is.
    pub fn index(&self) -> u32 {
        self.index
    }

    fn from_parsed(mnemonic: Mnemonic, index: u32) -> Self {
        // Every intermediate secret is wiped before this function returns.
        // Index 0 uses the BIP-39 seed itself (so wallets made before indexes
        // existed keep their keys). Any other index first hashes the seed
        // with the index, one way, under its own domain.
        let root_seed = Zeroizing::new(mnemonic.to_seed(""));
        let mut bip39_seed = Zeroizing::new([0u8; 64]);
        if index == 0 {
            bip39_seed.copy_from_slice(&root_seed[..]);
        } else {
            let mut digest = sha3::Sha3_512::new()
                .chain_update(INDEX_DOMAIN)
                .chain_update(&root_seed[..])
                .chain_update(index.to_be_bytes())
                .finalize();
            bip39_seed.copy_from_slice(&digest);
            digest.as_mut_slice().zeroize();
        }
        let mut h = Sha3_256::new();
        h.update(SEED_DOMAIN);
        h.update(&bip39_seed[..]);
        let mut digest = h.finalize();
        let mut xi = Seed::default();
        xi.copy_from_slice(&digest);
        digest.as_mut_slice().zeroize();
        let signing_key = SigningKey::<MlDsa87>::from_seed(&xi);
        xi.as_mut_slice().zeroize();
        Self {
            mnemonic,
            index,
            signing_key,
            envelope_keys: envelope::EnvelopeKeys::from_seed(&bip39_seed[..]),
        }
    }

    /// The secret phrase. The returned copy wipes itself when dropped.
    pub fn mnemonic(&self) -> Zeroizing<String> {
        Zeroizing::new(self.mnemonic.to_string())
    }

    /// Encoded ML-DSA-87 public key (2592 bytes).
    pub fn public_key(&self) -> Vec<u8> {
        self.signing_key.verifying_key().encode().to_vec()
    }

    /// EIP-55 checksummed 0x address derived from the public key.
    pub fn address(&self) -> String {
        address_from_public_key(&self.public_key()).expect("own public key is valid")
    }

    /// Public encryption bundle (secp256k1 || ML-KEM-1024, 1601 bytes) that
    /// others seal envelopes to.
    pub fn encryption_public_key(&self) -> Vec<u8> {
        self.envelope_keys.public_bundle()
    }

    /// Open a hybrid envelope sealed to this wallet for `context`.
    pub fn open_envelope(&self, context: &str, envelope: &[u8]) -> Result<Vec<u8>, String> {
        self.envelope_keys.open(context, envelope)
    }

    /// Sign a message (deterministic ML-DSA.Sign, empty context). 4627 bytes.
    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        let sig: Signature<MlDsa87> = self.signing_key.sign(message);
        sig.encode().to_vec()
    }
}

/// address = EIP-55( keccak256(public_key)[12..32] )
pub fn address_from_public_key(public_key: &[u8]) -> Result<String, String> {
    if public_key.len() != PUBLIC_KEY_LEN {
        return Err(format!(
            "public key must be {PUBLIC_KEY_LEN} bytes, got {}",
            public_key.len()
        ));
    }
    let hash = Keccak256::digest(public_key);
    Ok(to_eip55(&hash[12..]))
}

fn to_eip55(addr20: &[u8]) -> String {
    let lower = hex::encode(addr20);
    let hash = Keccak256::digest(lower.as_bytes());
    let mut out = String::with_capacity(42);
    out.push_str("0x");
    for (i, c) in lower.chars().enumerate() {
        let nibble = (hash[i / 2] >> (if i % 2 == 0 { 4 } else { 0 })) & 0x0f;
        if c.is_ascii_alphabetic() && nibble >= 8 {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Verify an ML-DSA-87 signature over `message` with `public_key`.
pub fn verify_signature(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let Ok(enc) = EncodedVerifyingKey::<MlDsa87>::try_from(public_key) else {
        return false;
    };
    let vk = VerifyingKey::<MlDsa87>::decode(&enc);
    let Ok(sig) = Signature::<MlDsa87>::try_from(signature) else {
        return false;
    };
    vk.verify(message, &sig).is_ok()
}

/// Does `public_key` hash to `address`? (case-insensitive, 0x optional)
pub fn address_matches(public_key: &[u8], address: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_start_matches("0x")
            .trim_start_matches("0X")
            .to_ascii_lowercase()
    };
    match address_from_public_key(public_key) {
        Ok(derived) => norm(&derived) == norm(address),
        Err(_) => false,
    }
}

/// Result of a full check: ML-DSA has no public-key recovery (unlike ECDSA
/// `ecrecover`), so a verifier needs the public key alongside the signature
/// and checks BOTH that the signature is valid and that the key hashes to
/// the claimed address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    pub signature_valid: bool,
    pub address_matches: bool,
    pub derived_address: String,
}

pub fn verify_all(
    public_key: &[u8],
    message: &[u8],
    signature: &[u8],
    address: &str,
) -> Verification {
    Verification {
        signature_valid: verify_signature(public_key, message, signature),
        address_matches: address_matches(public_key, address),
        derived_address: address_from_public_key(public_key).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wallet(b: u8) -> Wallet {
        Wallet::from_entropy(&[b; 32])
    }

    #[test]
    fn sizes() {
        let w = wallet(1);
        assert_eq!(w.public_key().len(), PUBLIC_KEY_LEN);
        assert_eq!(w.sign(b"hi").len(), SIGNATURE_LEN);
        assert_eq!(w.mnemonic().split_whitespace().count(), 24);
        assert_eq!(w.address().len(), 42);
    }

    #[test]
    fn round_trip() {
        let w = wallet(2);
        let sig = w.sign(b"hello cronos");
        let v = verify_all(&w.public_key(), b"hello cronos", &sig, &w.address());
        assert!(v.signature_valid && v.address_matches);
    }

    #[test]
    fn tampered_message_or_signature_fails() {
        let w = wallet(3);
        let mut sig = w.sign(b"hello");
        assert!(!verify_signature(&w.public_key(), b"hellO", &sig));
        sig[10] ^= 1;
        assert!(!verify_signature(&w.public_key(), b"hello", &sig));
        assert!(!verify_signature(&w.public_key(), b"hello", &sig[..100]));
    }

    #[test]
    fn wrong_key_or_address_fails() {
        let (a, b) = (wallet(4), wallet(5));
        let sig = a.sign(b"msg");
        assert!(!verify_signature(&b.public_key(), b"msg", &sig));
        let v = verify_all(&a.public_key(), b"msg", &sig, &b.address());
        assert!(v.signature_valid && !v.address_matches);
    }

    #[test]
    fn random_mnemonics_are_24_valid_words_and_differ() {
        let a = random_mnemonic().unwrap();
        let b = random_mnemonic().unwrap();
        assert_eq!(a.split(' ').count(), 24);
        assert_ne!(*a, *b, "two draws from the OS must not repeat");
        // It is a mnemonic the wallet accepts, checksum included.
        assert!(Wallet::from_mnemonic(&a).is_ok());
        // Many draws, no repeats, and the words vary (not a stuck generator).
        let many: std::collections::HashSet<String> = (0..64)
            .map(|_| random_mnemonic().unwrap().to_string())
            .collect();
        assert_eq!(many.len(), 64);
        let first_words: std::collections::HashSet<&str> =
            many.iter().filter_map(|m| m.split(' ').next()).collect();
        assert!(first_words.len() > 32, "{}", first_words.len());
    }

    #[test]
    fn one_mnemonic_many_wallets_by_index() {
        let first = wallet(9);
        let phrase = first.mnemonic();
        // Index 0 is the wallet the mnemonic always gave.
        let zero = Wallet::from_mnemonic_index(&phrase, 0).unwrap();
        assert_eq!(zero.address(), first.address());
        assert_eq!(zero.index(), 0);
        // The second wallet: same words, different keys, and repeatable.
        let second = Wallet::from_mnemonic_index(&phrase, 1).unwrap();
        let again = Wallet::from_mnemonic_index(&phrase, 1).unwrap();
        assert_eq!(second.index(), 1);
        assert_eq!(second.mnemonic(), phrase);
        assert_eq!(second.address(), again.address());
        assert_ne!(second.address(), first.address());
        assert_ne!(second.public_key(), first.public_key());
        assert_ne!(
            second.encryption_public_key(),
            first.encryption_public_key()
        );
        let third = Wallet::from_mnemonic_index(&phrase, 2).unwrap();
        assert_ne!(third.address(), second.address());
        // A signature by the second wallet verifies only under its own key.
        let sig = second.sign(b"hi");
        assert!(verify_signature(&second.public_key(), b"hi", &sig));
        assert!(!verify_signature(&first.public_key(), b"hi", &sig));
        // An envelope for the second wallet opens only with the second.
        let env = envelope::seal(&second.encryption_public_key(), "ctx", b"secret").unwrap();
        assert_eq!(second.open_envelope("ctx", &env).unwrap(), b"secret");
        assert!(first.open_envelope("ctx", &env).is_err());
        assert!(third.open_envelope("ctx", &env).is_err());
    }

    #[test]
    fn mnemonic_restores_same_wallet() {
        let a = wallet(6);
        let b = Wallet::from_mnemonic(&a.mnemonic()).unwrap();
        assert_eq!(a.address(), b.address());
        assert_eq!(a.public_key(), b.public_key());
        assert_eq!(a.sign(b"x"), b.sign(b"x"));
        assert!(Wallet::from_mnemonic("not a real mnemonic").is_err());
        // A valid 12-word phrase is still refused: 128 bits is too few here.
        let twelve = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let refused = Wallet::from_mnemonic(twelve).err().unwrap_or_default();
        assert!(refused.contains("needs 24"), "{refused}");
    }

    #[test]
    fn eip55_known_vector() {
        let raw = hex::decode("5aaeb6053f3e94c9b9a09f33669435e7ef1beaed").unwrap();
        assert_eq!(to_eip55(&raw), "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed");
    }

    #[test]
    fn address_match_is_case_insensitive() {
        let w = wallet(7);
        assert!(address_matches(
            &w.public_key(),
            &w.address().to_lowercase()
        ));
    }

    /// Known answers for entropy `[1; 32]`. Wallets are derived from a
    /// mnemonic by rules of this program alone (the two domain strings above
    /// and the two in `envelope.rs`), so nothing outside would notice if a
    /// rule changed: every existing mnemonic would quietly give other keys
    /// and another address. These values were produced by this code once and
    /// must never change. If this test fails, the derivation was changed.
    #[test]
    fn known_answer_vectors() {
        let first = wallet(1);
        assert_eq!(
            first.mnemonic().as_str(),
            "absurd amount doctor acoustic avoid letter advice cage \
             absurd amount doctor acoustic avoid letter advice cage \
             absurd amount doctor acoustic avoid letter advice comic"
        );
        let second = Wallet::from_mnemonic_index(&first.mnemonic(), 1).unwrap();
        let digest = |bytes: &[u8]| hex::encode(Sha3_256::digest(bytes));
        // (index, address, SHA3-256 of the ML-DSA-87 public key, SHA3-256 of
        // the public encryption bundle, SHA3-256 of a signature)
        let expected = [
            (
                &first,
                "0xe7c7a8c96f237bF78006aA9aE18bE29399bbF99c",
                "53234bb51c35d9b748e8de68f36ed4e26de25b3da95965cd3b9c6414230be889",
                "86c18f95e99da27865e094754e0dc7688278773227c90644c8e2e0a046a9eb9a",
                "e5e860e749e4f1e70185005bfaab88c51928db8f4a11066040c269e3302b5628",
            ),
            (
                &second,
                "0xdF8f95345cb52D49752a7E0a64DC23F8cD6E5386",
                "a9b248d318d88c56d0077d1df6c9cb1bbf33204024fc5f3af5ad90e902e2de9a",
                "5cb05439ca86879129ff1c93698153bb902fdb97bb99b336f04a7996e5b74250",
                "907033599b873993145ea9209ddc5f511e9ed8ad7c295f7b7b973412daec10fc",
            ),
        ];
        for (i, (wallet, address, public_key, encryption_key, signature)) in
            expected.into_iter().enumerate()
        {
            assert_eq!(wallet.index() as usize, i);
            assert_eq!(wallet.address(), address, "address, index {i}");
            assert_eq!(
                digest(&wallet.public_key()),
                public_key,
                "public key, index {i}"
            );
            assert_eq!(
                digest(&wallet.encryption_public_key()),
                encryption_key,
                "encryption key, index {i}"
            );
            // Signing is deterministic (FIPS 204 with an all-zero rnd).
            assert_eq!(
                digest(&wallet.sign(b"known answer")),
                signature,
                "signature, index {i}"
            );
        }
    }
}
