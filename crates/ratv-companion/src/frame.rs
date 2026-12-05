//! Low-level Companion Link framing (4-byte header + optional ChaCha20-Poly1305 AEAD).

use ratv_hap::HapCipher;
use ratv_hap::tlv8::{check_tlv_error, read_tlv};
use ratv_opack::OpackValue;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{Error, Result};

/// Maximum accepted Companion Link frame payload length (16 MiB).
pub const MAX_COMPANION_FRAME: usize = 16 * 1024 * 1024;

/// Companion Link wire frame type byte (first byte of the 4-byte frame header).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameType {
    /// HAP Pair-Setup start (`3`).
    PsStart = 3,
    /// HAP Pair-Setup continuation (`4`).
    PsNext = 4,
    /// HAP Pair-Verify start (`5`).
    PvStart = 5,
    /// HAP Pair-Verify continuation (`6`).
    PvNext = 6,
    /// Unencrypted OPACK message (`7`).
    UnencryptedOpack = 7,
    /// ChaCha20-Poly1305 encrypted OPACK message (`8`).
    EncryptedOpack = 8,
    /// Packed OPACK message (`9`).
    PackedOpack = 9,
}

impl FrameType {
    /// Convert a raw wire frame type byte into a known [`FrameType`].
    pub const fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            3 => Some(Self::PsStart),
            4 => Some(Self::PsNext),
            5 => Some(Self::PvStart),
            6 => Some(Self::PvNext),
            7 => Some(Self::UnencryptedOpack),
            8 => Some(Self::EncryptedOpack),
            9 => Some(Self::PackedOpack),
            _ => None,
        }
    }

    /// Return `true` if `byte` is one of the OPACK payload frame types (`7`, `8`, or `9`).
    pub const fn is_opack(byte: u8) -> bool {
        matches!(byte, 7..=9)
    }

    /// Return the raw wire frame type byte.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Build an encrypted Companion Link frame (`4-byte header || ciphertext || 16-byte tag`).
///
/// The 4-byte header (`[frame_type, len_hi, len_mid, len_lo]`) is passed as AAD
/// to ChaCha20-Poly1305, matching Apple `rapportd`.
pub fn encrypt_frame(
    cipher: &mut HapCipher,
    frame_type: FrameType,
    payload: &[u8],
) -> Result<Vec<u8>> {
    let wire_len = if payload.is_empty() {
        0
    } else {
        payload.len() + 16
    };
    if wire_len > 0x00FF_FFFF {
        return Err(Error::Protocol(format!(
            "Companion frame too large ({wire_len} bytes)"
        )));
    }
    let len_bytes = (wire_len as u32).to_be_bytes();
    let header = [frame_type.as_u8(), len_bytes[1], len_bytes[2], len_bytes[3]];

    let mut out = Vec::with_capacity(4 + wire_len);
    out.extend_from_slice(&header);
    if !payload.is_empty() {
        out.extend_from_slice(&cipher.encrypt(payload, &header)?);
    }
    Ok(out)
}

/// Write a single Companion Link frame (plaintext when `cipher` is `None`,
/// ChaCha20-Poly1305 encrypted when `cipher` is `Some`).
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    cipher: Option<&mut HapCipher>,
    frame_type: FrameType,
    payload: &[u8],
) -> Result<()> {
    let packet = if let Some(c) = cipher {
        encrypt_frame(c, frame_type, payload)?
    } else {
        let wire_len = payload.len();
        if wire_len > 0x00FF_FFFF {
            return Err(Error::Protocol(format!(
                "Companion frame too large ({wire_len} bytes)"
            )));
        }
        let len_bytes = (wire_len as u32).to_be_bytes();
        let header = [frame_type.as_u8(), len_bytes[1], len_bytes[2], len_bytes[3]];
        let mut out = Vec::with_capacity(4 + wire_len);
        out.extend_from_slice(&header);
        out.extend_from_slice(payload);
        out
    };
    writer.write_all(&packet).await?;
    Ok(())
}

/// Read a single Companion Link frame, decrypting with `cipher` when provided.
///
/// Returns `(raw_frame_type, payload_bytes)`.
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    cipher: Option<&mut HapCipher>,
) -> Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).await?;
    let frame_type = header[0];
    let payload_len =
        usize::from(header[1]) << 16 | usize::from(header[2]) << 8 | usize::from(header[3]);
    if payload_len > MAX_COMPANION_FRAME {
        return Err(Error::Protocol(format!(
            "Companion frame too large ({payload_len} bytes)"
        )));
    }
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        reader.read_exact(&mut payload).await?;
        if let Some(c) = cipher {
            payload = c.decrypt(&payload, &header)?;
        }
    }
    Ok((frame_type, payload))
}

/// Extract and validate the `_pd` HAP TLV8 bytes from a Companion auth OPACK message.
pub(crate) fn extract_pairing_tlv(msg: &OpackValue) -> Result<Vec<u8>> {
    let pd = msg
        .get("_pd")
        .and_then(OpackValue::as_bytes)
        .ok_or_else(|| Error::Protocol("Companion auth frame missing `_pd` bytes".into()))?;
    let tlv = read_tlv(pd)?;
    check_tlv_error(&tlv)?;
    Ok(pd.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_plaintext_and_encrypted_frames() {
        let (mut client, mut server) = tokio::io::duplex(4096);

        write_frame(&mut client, None, FrameType::PvStart, b"hello plain")
            .await
            .unwrap();
        let (ft, payload) = read_frame(&mut server, None).await.unwrap();
        assert_eq!(ft, FrameType::PvStart.as_u8());
        assert_eq!(payload, b"hello plain");

        let key = [0x5Au8; 32];
        let mut out_cipher = HapCipher::new_12byte_nonce(key, key);
        let mut in_cipher = HapCipher::new_12byte_nonce(key, key);

        write_frame(
            &mut client,
            Some(&mut out_cipher),
            FrameType::EncryptedOpack,
            b"secret opack payload",
        )
        .await
        .unwrap();
        let (ft, plain) = read_frame(&mut server, Some(&mut in_cipher)).await.unwrap();
        assert_eq!(ft, FrameType::EncryptedOpack.as_u8());
        assert_eq!(plain, b"secret opack payload");
    }
}
