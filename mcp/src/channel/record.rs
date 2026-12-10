//! AEAD record layer (docs/SPEC.md 6.2).
//!
//! ```text
//! frame = len: u32 BE || ciphertext || tag (16)     len = bytes that follow
//! nonce = 4 zero bytes || seq: u64 BE               seq starts at 0, per direction
//! aad   = len || direction byte
//! ```
//!
//! `seq` is never sent. Each side counts frames; the receiver decrypts with
//! the number it expects next. A replayed, dropped, reordered or modified
//! frame therefore fails the tag check, and the caller closes the session.

use chacha20poly1305::{
    aead::{Aead, Payload},
    ChaCha20Poly1305, KeyInit, Nonce,
};
use hkdf::Hkdf;
use zeroize::Zeroizing;

use super::{ChannelError, MAX_FRAME};

pub const TAG_LEN: usize = 16;
/// Largest plaintext that fits in one frame.
pub const MAX_PLAINTEXT: usize = MAX_FRAME - TAG_LEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ClientToServer,
    ServerToClient,
}

impl Direction {
    fn byte(self) -> u8 {
        match self {
            Direction::ClientToServer => 0x01,
            Direction::ServerToClient => 0x02,
        }
    }
}

/// Key, counter and rekey schedule shared by [`Sealer`] and [`Opener`].
struct State {
    key: Zeroizing<[u8; 32]>,
    seq: u64,
    direction: Direction,
    rekey_after: u64,
    rekeys: u64,
}

impl State {
    fn new(key: &[u8; 32], direction: Direction, rekey_after: u64) -> Self {
        Self {
            key: Zeroizing::new(*key),
            seq: 0,
            direction,
            rekey_after: rekey_after.max(1),
            rekeys: 0,
        }
    }

    fn nonce(&self) -> Nonce {
        let mut n = [0u8; 12];
        n[4..].copy_from_slice(&self.seq.to_be_bytes());
        Nonce::from(n)
    }

    fn aad(&self, len: u32) -> [u8; 5] {
        let l = len.to_be_bytes();
        [l[0], l[1], l[2], l[3], self.direction.byte()]
    }

    fn cipher(&self) -> ChaCha20Poly1305 {
        ChaCha20Poly1305::new((&*self.key).into())
    }

    /// Count one processed frame; every `rekey_after` frames replace the key
    /// with `HKDF(old key, "rekey" || counter)`. Both sides do this at the
    /// same frame, so no message is needed. The old key is zeroized.
    fn advance(&mut self) -> Result<(), ChannelError> {
        self.seq = self.seq.checked_add(1).ok_or(ChannelError::SeqExhausted)?;
        if self.seq.is_multiple_of(self.rekey_after) {
            self.rekeys += 1;
            let mut next = Zeroizing::new([0u8; 32]);
            let info = [b"rekey".as_slice(), &self.rekeys.to_be_bytes()].concat();
            if let Ok(prk) = Hkdf::<sha3_kdf::Sha3_256>::from_prk(&self.key[..]) {
                let _ = prk.expand(&info, &mut next[..]);
            }
            self.key = next;
        }
        Ok(())
    }
}

/// Sending half of one direction.
pub struct Sealer(State);

impl Sealer {
    pub fn new(key: &[u8; 32], direction: Direction, rekey_after: u64) -> Self {
        Self(State::new(key, direction, rekey_after))
    }

    /// Encrypt one message into a complete frame (length prefix included).
    pub fn seal(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, ChannelError> {
        if plaintext.len() > MAX_PLAINTEXT {
            return Err(ChannelError::FrameTooLarge(plaintext.len() + TAG_LEN));
        }
        let len = (plaintext.len() + TAG_LEN) as u32;
        let body = self
            .0
            .cipher()
            .encrypt(
                &self.0.nonce(),
                Payload {
                    msg: plaintext,
                    aad: &self.0.aad(len),
                },
            )
            .map_err(|_| ChannelError::Decrypt)?;
        self.0.advance()?;
        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&len.to_be_bytes());
        frame.extend_from_slice(&body);
        Ok(frame)
    }

    pub fn seq(&self) -> u64 {
        self.0.seq
    }

    /// Jump to a sequence number, to test the end of the counter without
    /// sending 2^64 frames.
    #[cfg(test)]
    pub(crate) fn set_seq(&mut self, seq: u64) {
        self.0.seq = seq;
    }

    pub fn rekeys(&self) -> u64 {
        self.0.rekeys
    }
}

/// Receiving half of one direction.
pub struct Opener(State);

impl Opener {
    pub fn new(key: &[u8; 32], direction: Direction, rekey_after: u64) -> Self {
        Self(State::new(key, direction, rekey_after))
    }

    /// Validate a length prefix BEFORE the body is read or allocated.
    pub fn check_len(len: u32) -> Result<usize, ChannelError> {
        let len = len as usize;
        if len > MAX_FRAME {
            return Err(ChannelError::FrameTooLarge(len));
        }
        if len < TAG_LEN {
            return Err(ChannelError::Malformed("frame shorter than its tag"));
        }
        Ok(len)
    }

    /// Decrypt the body of a frame (the bytes after the length prefix). On
    /// any failure the state does not advance and the caller must close.
    pub fn open(&mut self, body: &[u8]) -> Result<Vec<u8>, ChannelError> {
        let len = u32::try_from(body.len()).map_err(|_| ChannelError::FrameTooLarge(body.len()))?;
        Self::check_len(len)?;
        let plaintext = self
            .0
            .cipher()
            .decrypt(
                &self.0.nonce(),
                Payload {
                    msg: body,
                    aad: &self.0.aad(len),
                },
            )
            .map_err(|_| ChannelError::Decrypt)?;
        self.0.advance()?;
        Ok(plaintext)
    }

    /// Decrypt a complete frame, length prefix included.
    pub fn open_frame(&mut self, frame: &[u8]) -> Result<Vec<u8>, ChannelError> {
        if frame.len() < 4 {
            return Err(ChannelError::Malformed("frame length prefix"));
        }
        let (prefix, body) = frame.split_at(4);
        let len = Self::check_len(u32::from_be_bytes([
            prefix[0], prefix[1], prefix[2], prefix[3],
        ]))?;
        if body.len() != len {
            return Err(ChannelError::Malformed("frame length mismatch"));
        }
        self.open(body)
    }

    pub fn seq(&self) -> u64 {
        self.0.seq
    }

    /// See [`Sealer::set_seq`].
    #[cfg(test)]
    pub(crate) fn set_seq(&mut self, seq: u64) {
        self.0.seq = seq;
    }
}
