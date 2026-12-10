//! Hybrid post-quantum channel (docs/SPEC.md section 6).
//!
//! - [`handshake`]: X25519 + ML-KEM-768 key agreement, authenticated with a
//!   hybrid Ed25519 + ML-DSA-65 signature over the transcript. Pure functions,
//!   no I/O.
//! - [`record`]: ChaCha20-Poly1305 frames with implicit sequence numbers.
//! - [`io`]: the two glued onto any `AsyncRead + AsyncWrite` stream.

pub mod handshake;
pub mod identity;
pub mod io;
pub mod record;

pub use handshake::{ClientHandshake, ServerPin, SessionKeys};
pub use identity::{HybridPublicKey, Identity};
pub use io::{accept, connect, ChannelConfig, ClientPolicy, PqReader, PqWriter};
pub use record::{Direction, Opener, Sealer};

/// Protocol version byte.
pub const VERSION: u8 = 1;
/// The only suite: X25519 + ML-KEM-768, Ed25519 + ML-DSA-65, ChaCha20-Poly1305.
pub const SUITE_X25519_MLKEM768: u8 = 0x11;
/// Classical-only suite id. Defined so a downgrade can be named and refused;
/// never offered, never accepted.
pub const SUITE_X25519_ONLY: u8 = 0x01;

pub const NONCE_LEN: usize = 32;
pub const X25519_LEN: usize = 32;
pub const MLKEM_PK_LEN: usize = 1184;
pub const MLKEM_CT_LEN: usize = 1088;
/// Largest handshake message accepted (bytes after the length prefix).
pub const MAX_HANDSHAKE_MSG: usize = 16 * 1024;
/// Largest record accepted: 1 MiB of ciphertext + tag.
pub const MAX_FRAME: usize = 1024 * 1024;
/// Default rekey interval, messages per direction.
pub const DEFAULT_REKEY_AFTER: u64 = 1 << 20;

/// Everything that can go wrong on the channel. No variant carries secret data.
#[derive(Debug, thiserror::Error, PartialEq, Eq, Clone)]
pub enum ChannelError {
    #[error("message truncated or malformed: {0}")]
    Malformed(&'static str),
    #[error("unsupported protocol version {0}")]
    UnsupportedVersion(u8),
    #[error("no acceptable suite: peer offered {offered:?}, post-quantum suite 0x11 is required")]
    Downgrade { offered: Vec<u8> },
    #[error("invalid peer key: {0}")]
    InvalidKey(&'static str),
    #[error("server key does not match the pinned fingerprint (expected {expected}, got {got})")]
    ServerKeyMismatch { expected: String, got: String },
    #[error("hybrid signature rejected: {0} half failed")]
    BadSignature(&'static str),
    #[error("X25519 shared secret is all zero")]
    ZeroSharedSecret,
    #[error("frame of {0} bytes exceeds the limit")]
    FrameTooLarge(usize),
    #[error("record authentication failed (tampered, replayed or out of order)")]
    Decrypt,
    #[error("sequence number exhausted")]
    SeqExhausted,
    #[error("client is not authorized: {0}")]
    Unauthorized(String),
    #[error("connection closed by peer")]
    Closed,
    #[error("no OS randomness")]
    Random,
    #[error("io: {0}")]
    Io(String),
}

impl From<std::io::Error> for ChannelError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ChannelError::Closed
        } else {
            ChannelError::Io(e.to_string())
        }
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N], ChannelError> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|_| ChannelError::Random)?;
    Ok(out)
}

/// Bounds-checked cursor over untrusted bytes.
pub(crate) struct Cursor<'a> {
    buf: &'a [u8],
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    pub(crate) fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], ChannelError> {
        if self.buf.len() < n {
            return Err(ChannelError::Malformed(what));
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    pub(crate) fn array<const N: usize>(
        &mut self,
        what: &'static str,
    ) -> Result<[u8; N], ChannelError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N, what)?);
        Ok(out)
    }

    pub(crate) fn u8(&mut self, what: &'static str) -> Result<u8, ChannelError> {
        Ok(self.take(1, what)?[0])
    }

    pub(crate) fn u16(&mut self, what: &'static str) -> Result<usize, ChannelError> {
        let b = self.take(2, what)?;
        Ok(usize::from(u16::from_be_bytes([b[0], b[1]])))
    }

    pub(crate) fn finish(self, what: &'static str) -> Result<(), ChannelError> {
        if self.buf.is_empty() {
            Ok(())
        } else {
            Err(ChannelError::Malformed(what))
        }
    }
}

#[cfg(test)]
mod tests_canonical;
#[cfg(test)]
mod tests_handshake;
#[cfg(test)]
mod tests_record;
