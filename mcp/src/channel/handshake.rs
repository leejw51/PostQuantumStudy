//! Handshake messages and key schedule (docs/SPEC.md 6.1). No I/O here:
//! bytes in, bytes out, so tests and the crack demos can sit in the middle.

use hkdf::Hkdf;
use ml_kem::{
    array::Array,
    kem::Decapsulate,
    ml_kem_768::{Ciphertext, DecapsulationKey, EncapsulationKey},
    KeyExport, B32,
};
use sha3::{Digest, Sha3_256};
use zeroize::{Zeroize, Zeroizing};

use super::{
    identity::{HybridPublicKey, Identity, HYBRID_PK_LEN, HYBRID_SIG_LEN},
    random, ChannelError, Cursor, MLKEM_CT_LEN, MLKEM_PK_LEN, NONCE_LEN, SUITE_X25519_MLKEM768,
    VERSION, X25519_LEN,
};

pub const SERVER_SIG_LABEL: &[u8] = b"pq-mcp/server/v1";
pub const CLIENT_SIG_LABEL: &[u8] = b"pq-mcp/client/v1";
const KDF_INFO: &[u8] = b"pq-mcp/v1";

/// First message. `suites` and `mlkem_pk` are variable length on the wire so
/// that a downgraded hello (no ML-KEM) is expressible and can be refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHello {
    pub version: u8,
    pub suites: Vec<u8>,
    pub x25519_pk: [u8; X25519_LEN],
    pub mlkem_pk: Vec<u8>,
    pub nonce: [u8; NONCE_LEN],
}

impl ClientHello {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.version, self.suites.len() as u8];
        out.extend_from_slice(&self.suites);
        out.extend_from_slice(&self.x25519_pk);
        out.extend_from_slice(&(self.mlkem_pk.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.mlkem_pk);
        out.extend_from_slice(&self.nonce);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ChannelError> {
        let mut c = Cursor::new(bytes);
        let version = c.u8("ClientHello version")?;
        let n = usize::from(c.u8("ClientHello suite count")?);
        let suites = c.take(n, "ClientHello suites")?.to_vec();
        // Canonical form: strictly ascending, so no duplicates and one byte
        // string per set of suites.
        if !suites.windows(2).all(|w| w[0] < w[1]) {
            return Err(ChannelError::Malformed(
                "ClientHello suites are not in canonical order",
            ));
        }
        let x25519_pk = c.array("ClientHello X25519 key")?;
        let kem_len = c.u16("ClientHello ML-KEM key length")?;
        let mlkem_pk = c.take(kem_len, "ClientHello ML-KEM key")?.to_vec();
        let nonce = c.array("ClientHello nonce")?;
        c.finish("ClientHello has trailing bytes")?;
        Ok(Self {
            version,
            suites,
            x25519_pk,
            mlkem_pk,
            nonce,
        })
    }
}

/// Second message. Carries the server's hybrid public key so the client can
/// check it against the pinned fingerprint and then verify the signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerHello {
    pub version: u8,
    pub suite: u8,
    pub x25519_pk: [u8; X25519_LEN],
    pub mlkem_ct: Vec<u8>,
    pub nonce: [u8; NONCE_LEN],
    pub server_pk: Vec<u8>,
    pub sig: Vec<u8>,
}

impl ServerHello {
    /// Everything except the signature: the part the transcript hash covers.
    pub fn encode_unsigned(&self) -> Vec<u8> {
        let mut out = vec![self.version, self.suite];
        out.extend_from_slice(&self.x25519_pk);
        out.extend_from_slice(&self.mlkem_ct);
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.server_pk);
        out
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.encode_unsigned();
        out.extend_from_slice(&self.sig);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ChannelError> {
        let mut c = Cursor::new(bytes);
        let hello = Self {
            version: c.u8("ServerHello version")?,
            suite: c.u8("ServerHello suite")?,
            x25519_pk: c.array("ServerHello X25519 key")?,
            mlkem_ct: c
                .take(MLKEM_CT_LEN, "ServerHello ML-KEM ciphertext")?
                .to_vec(),
            nonce: c.array("ServerHello nonce")?,
            server_pk: c.take(HYBRID_PK_LEN, "ServerHello server key")?.to_vec(),
            sig: c.take(HYBRID_SIG_LEN, "ServerHello signature")?.to_vec(),
        };
        c.finish("ServerHello has trailing bytes")?;
        Ok(hello)
    }
}

/// `SHA3-256(ClientHello || ServerHello_without_sig)`, over the exact bytes
/// each side saw. Anything an attacker changes in either hello changes this.
pub fn transcript_hash(client_hello: &[u8], server_hello_unsigned: &[u8]) -> [u8; 32] {
    let mut h = Sha3_256::new();
    h.update(client_hello);
    h.update(server_hello_unsigned);
    h.finalize().into()
}

/// Traffic keys, one per direction. Zeroized on drop; no `Debug`.
pub struct SessionKeys {
    pub c2s: Zeroizing<[u8; 32]>,
    pub s2c: Zeroizing<[u8; 32]>,
    pub transcript_hash: [u8; 32],
}

/// `master = HKDF-SHA3-256(salt = nonces, ikm = ss_pq || ss_x, info = label || transcript)`.
/// Both shared secrets are key material, so the output is secret while either
/// X25519 or ML-KEM holds. The transcript in `info` ties the keys to the
/// exact hellos: a modified negotiation yields different keys.
pub(super) fn derive_keys(
    ss_pq: &[u8],
    ss_x: &[u8],
    client_nonce: &[u8; NONCE_LEN],
    server_nonce: &[u8; NONCE_LEN],
    transcript_hash: [u8; 32],
) -> SessionKeys {
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(ss_pq);
    ikm[32..].copy_from_slice(ss_x);
    let salt = [&client_nonce[..], &server_nonce[..]].concat();
    let hk = Hkdf::<sha3_kdf::Sha3_256>::new(Some(&salt), &ikm[..]);
    let mut master = Zeroizing::new([0u8; 32]);
    let info = [KDF_INFO, &transcript_hash[..]].concat();
    // 32 bytes is always a valid HKDF-SHA3-256 output length.
    let _ = hk.expand(&info, &mut master[..]);
    let expand = |label: &[u8]| {
        let mut key = Zeroizing::new([0u8; 32]);
        if let Ok(prk) = Hkdf::<sha3_kdf::Sha3_256>::from_prk(&master[..]) {
            let _ = prk.expand(label, &mut key[..]);
        }
        key
    };
    SessionKeys {
        c2s: expand(b"c2s"),
        s2c: expand(b"s2c"),
        transcript_hash,
    }
}

/// Is this the one canonical encoding of an X25519 public key?
///
/// X25519 (RFC 7748) masks bit 255 and reduces the rest mod p = 2^255 - 19,
/// so every key has a second encoding with the top bit set, and the 19
/// values p..2^255-1 alias 0..18. All of them give the same shared secret.
/// Accepting them would let one logical key appear under several byte
/// strings (the bug class of Abelian ASA-2026-001), so they are refused.
/// The input is public; no secret-dependent branching happens here.
pub fn x25519_is_canonical(pk: &[u8; X25519_LEN]) -> bool {
    let top_bit_clear = pk[31] & 0x80 == 0;
    let at_least_p = pk[31] == 0x7f && pk[1..31].iter().all(|b| *b == 0xff) && pk[0] >= 0xed;
    top_bit_clear && !at_least_p
}

fn x25519_shared(
    secret: &x25519_dalek::StaticSecret,
    peer: &[u8; X25519_LEN],
) -> Result<x25519_dalek::SharedSecret, ChannelError> {
    if !x25519_is_canonical(peer) {
        return Err(ChannelError::InvalidKey("non-canonical X25519 public key"));
    }
    let shared = secret.diffie_hellman(&x25519_dalek::PublicKey::from(*peer));
    // A low-order peer key forces an all-zero secret; refuse it.
    if !shared.was_contributory() {
        return Err(ChannelError::ZeroSharedSecret);
    }
    Ok(shared)
}

/// How the client decides the server key is the right one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerPin {
    /// Accept only the key with this SHA3-256 fingerprint.
    Fingerprint([u8; 32]),
    /// Accept any key and report its fingerprint (trust on first use). This
    /// gives NO protection against a man in the middle on that connection.
    TrustOnFirstUse,
}

/// Client state between sending ClientHello and receiving ServerHello.
pub struct ClientHandshake {
    x25519: x25519_dalek::StaticSecret,
    mlkem: DecapsulationKey,
    hello: ClientHello,
    hello_bytes: Vec<u8>,
}

impl ClientHandshake {
    /// Generate ephemeral keys and the ClientHello.
    pub fn start() -> Result<Self, ChannelError> {
        let x25519 = x25519_dalek::StaticSecret::from(random::<32>()?);
        let seed = Zeroizing::new(random::<64>()?);
        // The array handed to ML-KEM is a second copy of the seed; wipe it too.
        let mut seed_array = Array::try_from(&seed[..]).map_err(|_| ChannelError::Random)?;
        let mlkem = DecapsulationKey::from_seed(seed_array);
        seed_array.as_mut_slice().zeroize();
        let hello = ClientHello {
            version: VERSION,
            suites: vec![SUITE_X25519_MLKEM768],
            x25519_pk: x25519_dalek::PublicKey::from(&x25519).to_bytes(),
            mlkem_pk: mlkem.encapsulation_key().to_bytes().to_vec(),
            nonce: random()?,
        };
        let hello_bytes = hello.encode();
        Ok(Self {
            x25519,
            mlkem,
            hello,
            hello_bytes,
        })
    }

    /// The exact bytes to put on the wire.
    pub fn hello_bytes(&self) -> &[u8] {
        &self.hello_bytes
    }

    /// Process the ServerHello: check version, suite, pin and hybrid
    /// signature, then derive keys. Returns the keys and the server's key.
    pub fn finish(
        self,
        server_hello: &[u8],
        pin: &ServerPin,
    ) -> Result<(SessionKeys, HybridPublicKey), ChannelError> {
        let sh = ServerHello::decode(server_hello)?;
        if sh.version != VERSION {
            return Err(ChannelError::UnsupportedVersion(sh.version));
        }
        if sh.suite != SUITE_X25519_MLKEM768 {
            return Err(ChannelError::Downgrade {
                offered: vec![sh.suite],
            });
        }
        if !x25519_is_canonical(&sh.x25519_pk) {
            return Err(ChannelError::InvalidKey("non-canonical X25519 public key"));
        }
        let server_pk = HybridPublicKey::decode(&sh.server_pk)?;
        if let ServerPin::Fingerprint(expected) = pin {
            use subtle::ConstantTimeEq;
            let got = server_pk.fingerprint();
            if !bool::from(expected.ct_eq(&got)) {
                return Err(ChannelError::ServerKeyMismatch {
                    expected: hex::encode(expected),
                    got: hex::encode(got),
                });
            }
        }
        let th = transcript_hash(&self.hello_bytes, &sh.encode_unsigned());
        server_pk.verify(SERVER_SIG_LABEL, &th, &sh.sig)?;

        let ss_x = x25519_shared(&self.x25519, &sh.x25519_pk)?;
        let ct = Ciphertext::try_from(&sh.mlkem_ct[..])
            .map_err(|_| ChannelError::Malformed("ML-KEM ciphertext"))?;
        // Nothing may return between creating a shared secret and wiping it.
        let mut ss_pq = self.mlkem.decapsulate(&ct);
        let keys = derive_keys(&ss_pq, ss_x.as_bytes(), &self.hello.nonce, &sh.nonce, th);
        ss_pq.as_mut_slice().zeroize();
        Ok((keys, server_pk))
    }
}

/// Server side: process a ClientHello, produce the signed ServerHello and keys.
pub fn server_respond(
    client_hello: &[u8],
    identity: &Identity,
) -> Result<(Vec<u8>, SessionKeys), ChannelError> {
    let ch = ClientHello::decode(client_hello)?;
    if ch.version != VERSION {
        return Err(ChannelError::UnsupportedVersion(ch.version));
    }
    // The only acceptable suite is the hybrid one. A hello that lost it in
    // transit (or never had it) is refused, not negotiated down.
    if !ch.suites.contains(&SUITE_X25519_MLKEM768) {
        return Err(ChannelError::Downgrade { offered: ch.suites });
    }
    if ch.mlkem_pk.len() != MLKEM_PK_LEN {
        return Err(ChannelError::InvalidKey("ML-KEM-768 key length"));
    }
    let ek_bytes = Array::try_from(&ch.mlkem_pk[..])
        .map_err(|_| ChannelError::InvalidKey("ML-KEM-768 key length"))?;
    let ek = EncapsulationKey::new(&ek_bytes)
        .map_err(|_| ChannelError::InvalidKey("ML-KEM-768 key encoding"))?;

    // All randomness is drawn first: once the ML-KEM secrets exist, nothing
    // below can return early, so they are always wiped.
    let nonce = random()?;
    let x25519 = x25519_dalek::StaticSecret::from(random::<32>()?);
    let ss_x = x25519_shared(&x25519, &ch.x25519_pk)?;
    let m_bytes = Zeroizing::new(random::<32>()?);
    let mut m = B32::try_from(&m_bytes[..]).map_err(|_| ChannelError::Random)?;
    let (ct, mut ss_pq) = ek.encapsulate_deterministic(&m);
    // `m` determines the shared secret: it is as secret as `ss_pq`.
    m.as_mut_slice().zeroize();

    let mut sh = ServerHello {
        version: VERSION,
        suite: SUITE_X25519_MLKEM768,
        x25519_pk: x25519_dalek::PublicKey::from(&x25519).to_bytes(),
        mlkem_ct: ct.to_vec(),
        nonce,
        server_pk: identity.public().encode(),
        sig: Vec::new(),
    };
    let th = transcript_hash(client_hello, &sh.encode_unsigned());
    sh.sig = identity.sign(SERVER_SIG_LABEL, &th);
    let keys = derive_keys(&ss_pq, ss_x.as_bytes(), &ch.nonce, &sh.nonce, th);
    ss_pq.as_mut_slice().zeroize();
    Ok((sh.encode(), keys))
}

/// ClientFinish payload: empty (anonymous) or `hybrid_pk || hybrid_sig` over
/// `"pq-mcp/client/v1" || transcript_hash`.
pub fn client_finish(identity: Option<&Identity>, transcript_hash: &[u8; 32]) -> Vec<u8> {
    match identity {
        None => Vec::new(),
        Some(id) => {
            let mut out = id.public().encode();
            out.extend_from_slice(&id.sign(CLIENT_SIG_LABEL, transcript_hash));
            out
        }
    }
}

/// Verify a ClientFinish payload. `Ok(None)` is an anonymous client.
pub fn verify_client_finish(
    payload: &[u8],
    transcript_hash: &[u8; 32],
) -> Result<Option<HybridPublicKey>, ChannelError> {
    if payload.is_empty() {
        return Ok(None);
    }
    let mut c = Cursor::new(payload);
    let pk = HybridPublicKey::decode(c.take(HYBRID_PK_LEN, "ClientFinish key")?)?;
    let sig = c.take(HYBRID_SIG_LEN, "ClientFinish signature")?;
    c.finish("ClientFinish has trailing bytes")?;
    pk.verify(CLIENT_SIG_LABEL, transcript_hash, sig)?;
    Ok(Some(pk))
}
