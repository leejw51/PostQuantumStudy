//! The handshake and record layer on an async byte stream.

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};

use super::{
    handshake::{self, ClientHandshake, ServerPin},
    identity::{HybridPublicKey, Identity},
    record::{Direction, Opener, Sealer},
    ChannelError, DEFAULT_REKEY_AFTER, MAX_HANDSHAKE_MSG,
};

#[derive(Debug, Clone, Copy)]
pub struct ChannelConfig {
    /// Messages per direction before the traffic key is replaced.
    pub rekey_after: u64,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            rekey_after: DEFAULT_REKEY_AFTER,
        }
    }
}

/// Which clients a server accepts.
#[derive(Debug, Clone, Default)]
pub enum ClientPolicy {
    /// Anyone, signed or anonymous.
    #[default]
    AllowAny,
    /// Only clients that sign the transcript with a key whose SHA3-256
    /// fingerprint (hex) is listed.
    Allowlist(Vec<String>),
}

/// Write one plaintext handshake message: `len: u32 BE || bytes`.
pub async fn write_msg<W: AsyncWrite + Unpin>(w: &mut W, msg: &[u8]) -> Result<(), ChannelError> {
    w.write_all(&(msg.len() as u32).to_be_bytes()).await?;
    w.write_all(msg).await?;
    w.flush().await?;
    Ok(())
}

/// Read one plaintext handshake message, refusing oversized lengths before
/// allocating.
pub async fn read_msg<R: AsyncRead + Unpin>(r: &mut R) -> Result<Vec<u8>, ChannelError> {
    let len = r.read_u32().await? as usize;
    if len > MAX_HANDSHAKE_MSG {
        return Err(ChannelError::FrameTooLarge(len));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

/// Receiving end of an established channel.
pub struct PqReader<S> {
    inner: ReadHalf<S>,
    opener: Opener,
}

impl<S: AsyncRead + AsyncWrite> PqReader<S> {
    /// Next message, or `Ok(None)` if the peer closed between frames. Any
    /// error is fatal: drop the channel.
    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>, ChannelError> {
        let mut prefix = [0u8; 4];
        match self.inner.read(&mut prefix[..1]).await? {
            0 => return Ok(None),
            _ => self.inner.read_exact(&mut prefix[1..]).await?,
        };
        let len = Opener::check_len(u32::from_be_bytes(prefix))?;
        let mut body = vec![0u8; len];
        self.inner.read_exact(&mut body).await?;
        self.opener.open(&body).map(Some)
    }
}

/// Sending end of an established channel.
pub struct PqWriter<S> {
    inner: WriteHalf<S>,
    sealer: Sealer,
}

impl<S: AsyncRead + AsyncWrite> PqWriter<S> {
    pub async fn send(&mut self, msg: &[u8]) -> Result<(), ChannelError> {
        let frame = self.sealer.seal(msg)?;
        self.inner.write_all(&frame).await?;
        self.inner.flush().await?;
        Ok(())
    }

    /// Seal a frame without sending it (the crack demos capture frames).
    pub fn seal_only(&mut self, msg: &[u8]) -> Result<Vec<u8>, ChannelError> {
        self.sealer.seal(msg)
    }

    /// Write raw bytes, bypassing the record layer (crack demos only).
    pub async fn send_raw(&mut self, bytes: &[u8]) -> Result<(), ChannelError> {
        self.inner.write_all(bytes).await?;
        self.inner.flush().await?;
        Ok(())
    }

    pub async fn shutdown(&mut self) {
        let _ = self.inner.shutdown().await;
    }
}

/// Client side: run the handshake on `stream`. Returns the two halves and the
/// server's public key (compare its fingerprint when using trust-on-first-use).
pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    pin: &ServerPin,
    identity: Option<&Identity>,
    config: ChannelConfig,
) -> Result<(PqReader<S>, PqWriter<S>, HybridPublicKey), ChannelError> {
    let (mut r, mut w) = tokio::io::split(stream);
    let hs = ClientHandshake::start()?;
    write_msg(&mut w, hs.hello_bytes()).await?;
    let server_hello = read_msg(&mut r).await?;
    let (keys, server_pk) = hs.finish(&server_hello, pin)?;

    let mut writer = PqWriter {
        inner: w,
        sealer: Sealer::new(&keys.c2s, Direction::ClientToServer, config.rekey_after),
    };
    let reader = PqReader {
        inner: r,
        opener: Opener::new(&keys.s2c, Direction::ServerToClient, config.rekey_after),
    };
    writer
        .send(&handshake::client_finish(identity, &keys.transcript_hash))
        .await?;
    Ok((reader, writer, server_pk))
}

/// Server side: run the handshake on `stream`. Returns the two halves and the
/// authenticated client key, if the client signed.
pub async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    identity: &Identity,
    policy: &ClientPolicy,
    config: ChannelConfig,
) -> Result<(PqReader<S>, PqWriter<S>, Option<HybridPublicKey>), ChannelError> {
    let (mut r, mut w) = tokio::io::split(stream);
    let client_hello = read_msg(&mut r).await?;
    let (server_hello, keys) = handshake::server_respond(&client_hello, identity)?;
    write_msg(&mut w, &server_hello).await?;

    let mut reader = PqReader {
        inner: r,
        opener: Opener::new(&keys.c2s, Direction::ClientToServer, config.rekey_after),
    };
    let writer = PqWriter {
        inner: w,
        sealer: Sealer::new(&keys.s2c, Direction::ServerToClient, config.rekey_after),
    };
    let finish = reader.recv().await?.ok_or(ChannelError::Closed)?;
    let client = handshake::verify_client_finish(&finish, &keys.transcript_hash)?;
    if let ClientPolicy::Allowlist(allowed) = policy {
        let fp = client
            .as_ref()
            .map(HybridPublicKey::fingerprint_hex)
            .ok_or_else(|| ChannelError::Unauthorized("client did not sign".into()))?;
        if !allowed.iter().any(|a| a.eq_ignore_ascii_case(&fp)) {
            return Err(ChannelError::Unauthorized(format!(
                "key {fp} is not on the allowlist"
            )));
        }
    }
    Ok((reader, writer, client))
}
