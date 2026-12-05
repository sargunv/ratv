//! HomeKit Accessory Protocol (HAP) pairing, credentials, and encrypted transport.
//!
//! Provides the cryptographic building blocks shared by Apple's Companion Link
//! and AirPlay 2 protocols:
//!
//! - [`tlv8`]: HAP TLV8 codec with 255-byte fragmentation.
//! - [`srp`]: RFC 5054 3072-bit SRP-6a (SHA-512), HAP Pair-Setup (M1–M6),
//!   X25519/Ed25519 Pair-Verify (M1–M4), and HKDF-SHA512 key derivation.
//! - [`HapCredentials`]: Persistent Ed25519 credentials in `pyatv`-compatible
//!   `ltpk:ltsk:atv_id:client_id` hex format.
//! - [`HapCipher`]: Bidirectional ChaCha20-Poly1305 cipher supporting both
//!   8-byte and 12-byte counter nonces.
//! - [`HapStream`] *(requires `tokio` feature, enabled by default)*: 1024-byte
//!   framed encrypted TCP session used by AirPlay 2 channels.

pub mod srp;
pub mod tlv8;

use std::fmt;
use std::str::FromStr;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use cipher::Array;

/// Errors returned by HAP credential parsing, TLV8 decoding, pairing, and encryption.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Credential string did not contain four colon-separated hex fields or had wrong key sizes.
    #[error("invalid HAP credentials: {0}")]
    InvalidCredentials(String),
    /// Hex decoding failed while parsing credentials.
    #[error("invalid hex in HAP credentials: {0}")]
    InvalidHex(#[from] hex::FromHexError),
    /// TLV8 payload ended mid-header or mid-value.
    #[error("truncated TLV8 payload: {0}")]
    TruncatedTlv(String),
    /// Peer returned a HAP TLV8 error tag (`0x07`).
    #[error("HAP error {code:#04x}: {label}")]
    HapStatus {
        /// Raw HAP error code byte.
        code: u8,
        /// Human-readable description of the error code.
        label: &'static str,
    },
    /// Required TLV8 field was missing from a handshake message.
    #[error("missing required TLV8 field: {0}")]
    MissingField(&'static str),
    /// Handshake field had an unexpected byte length.
    #[error("invalid length for {field}: expected {expected} bytes, got {actual}")]
    InvalidLength {
        /// Field name.
        field: &'static str,
        /// Expected byte length.
        expected: usize,
        /// Actual byte length received.
        actual: usize,
    },
    /// SRP-6a parameter validation or proof check failed.
    #[error("SRP authentication failed: {0}")]
    Srp(String),
    /// Pair-Setup or Pair-Verify method called out of state-machine order.
    #[error("invalid HAP handshake state: {0}")]
    InvalidState(&'static str),
    /// Ed25519 key or signature verification failed.
    #[error("Ed25519 verification failed: {0}")]
    Signature(String),
    /// Peer's verified identifier did not match stored credentials.
    #[error("HAP device identifier mismatch")]
    DeviceIdMismatch,
    /// ChaCha20-Poly1305 AEAD encryption or decryption failed.
    #[error("HAP ChaCha20-Poly1305 {operation} failed")]
    Crypto {
        /// `"encrypt"` or `"decrypt"`.
        operation: &'static str,
    },
    /// Underlying stream reached EOF unexpectedly.
    #[error("unexpected EOF on HAP stream")]
    UnexpectedEof,
    /// Underlying I/O error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Convenience result alias for HAP operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Persistent HAP Ed25519 credentials (`ltpk:ltsk:atv_id:client_id` hex format,
/// compatible with `pyatv` and Home Assistant's `apple_tv` integration).
#[derive(Clone, PartialEq, Eq)]
pub struct HapCredentials {
    /// Device's Ed25519 long-term public key (32 bytes).
    pub ltpk: [u8; 32],
    /// Client's Ed25519 long-term secret key (32 bytes).
    pub ltsk: [u8; 32],
    /// Device pairing identifier bytes.
    pub atv_id: Vec<u8>,
    /// Client pairing identifier bytes.
    pub client_id: Vec<u8>,
}

impl fmt::Debug for HapCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HapCredentials")
            .field("ltpk", &hex::encode(self.ltpk))
            .field("ltsk", &"<redacted>")
            .field("atv_id", &String::from_utf8_lossy(&self.atv_id))
            .field("client_id", &String::from_utf8_lossy(&self.client_id))
            .finish()
    }
}

impl HapCredentials {
    /// Parse a `pyatv` / Home Assistant colon-separated hex credential string.
    pub fn parse(raw: &str) -> Result<Self> {
        let parts: Vec<&str> = raw.trim().split(':').collect();
        if parts.len() != 4 {
            return Err(Error::InvalidCredentials(format!(
                "expected 4 colon-separated hex fields (ltpk:ltsk:atv_id:client_id), got {}",
                parts.len()
            )));
        }
        let ltpk_vec = hex::decode(parts[0])?;
        let ltsk_vec = hex::decode(parts[1])?;
        let atv_id = hex::decode(parts[2])?;
        let client_id = hex::decode(parts[3])?;
        let ltpk: [u8; 32] = ltpk_vec.try_into().map_err(|v: Vec<u8>| {
            Error::InvalidCredentials(format!("ltpk must be 32 bytes, got {}", v.len()))
        })?;
        let ltsk: [u8; 32] = ltsk_vec.try_into().map_err(|v: Vec<u8>| {
            Error::InvalidCredentials(format!("ltsk must be 32 bytes, got {}", v.len()))
        })?;
        Ok(Self {
            ltpk,
            ltsk,
            atv_id,
            client_id,
        })
    }

    /// Format as `pyatv`-compatible `ltpk:ltsk:atv_id:client_id` lowercase hex.
    pub fn to_credential_string(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            hex::encode(self.ltpk),
            hex::encode(self.ltsk),
            hex::encode(&self.atv_id),
            hex::encode(&self.client_id),
        )
    }

    /// Return the client pairing identifier decoded as lossy UTF-8.
    pub fn client_id_str(&self) -> String {
        String::from_utf8_lossy(&self.client_id).to_string()
    }
}

impl FromStr for HapCredentials {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl fmt::Display for HapCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_credential_string())
    }
}

/// Bidirectional ChaCha20-Poly1305 cipher with counter nonces.
///
/// - **8-byte nonce mode** (`[0, 0, 0, 0] || le_u64(counter)`): HAP Pair-Setup,
///   Pair-Verify, and AirPlay 2 channels.
/// - **12-byte nonce mode** (`le_u64(counter) || [0, 0, 0, 0]`): Companion Link
///   encrypted frames.
pub struct HapCipher {
    out_cipher: ChaCha20Poly1305,
    in_cipher: ChaCha20Poly1305,
    out_counter: u64,
    in_counter: u64,
    nonce_12byte_le: bool,
}

impl fmt::Debug for HapCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HapCipher")
            .field("out_counter", &self.out_counter)
            .field("in_counter", &self.in_counter)
            .field("nonce_12byte_le", &self.nonce_12byte_le)
            .finish_non_exhaustive()
    }
}

impl HapCipher {
    /// Construct a cipher using 8-byte little-endian counter nonces right-aligned in 12 bytes.
    pub fn new_8byte_nonce(out_key: [u8; 32], in_key: [u8; 32]) -> Self {
        Self {
            out_cipher: ChaCha20Poly1305::new(&Array::from(out_key)),
            in_cipher: ChaCha20Poly1305::new(&Array::from(in_key)),
            out_counter: 0,
            in_counter: 0,
            nonce_12byte_le: false,
        }
    }

    /// Construct a cipher using 12-byte little-endian counter nonces left-aligned in 12 bytes.
    pub fn new_12byte_nonce(out_key: [u8; 32], in_key: [u8; 32]) -> Self {
        Self {
            out_cipher: ChaCha20Poly1305::new(&Array::from(out_key)),
            in_cipher: ChaCha20Poly1305::new(&Array::from(in_key)),
            out_counter: 0,
            in_counter: 0,
            nonce_12byte_le: true,
        }
    }

    fn counter_nonce(&self, counter: u64) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        if self.nonce_12byte_le {
            nonce[..8].copy_from_slice(&counter.to_le_bytes());
        } else {
            nonce[4..12].copy_from_slice(&counter.to_le_bytes());
        }
        nonce
    }

    fn pad_explicit_nonce(raw: &[u8]) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        if raw.len() >= 12 {
            nonce.copy_from_slice(&raw[..12]);
        } else {
            let start = 12 - raw.len();
            nonce[start..].copy_from_slice(raw);
        }
        nonce
    }

    /// Encrypt `plaintext` with associated data `aad`, advancing the outbound counter.
    pub fn encrypt(&mut self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let n = self.counter_nonce(self.out_counter);
        self.out_counter = self.out_counter.wrapping_add(1);
        self.out_cipher
            .encrypt(
                &Nonce::from(n),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| Error::Crypto {
                operation: "encrypt",
            })
    }

    /// Decrypt `ciphertext` with associated data `aad`, advancing the inbound counter.
    pub fn decrypt(&mut self, ciphertext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let n = self.counter_nonce(self.in_counter);
        self.in_counter = self.in_counter.wrapping_add(1);
        self.in_cipher
            .decrypt(
                &Nonce::from(n),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| Error::Crypto {
                operation: "decrypt",
            })
    }

    /// Encrypt `plaintext` using an explicit nonce (e.g. `b"PS-Msg05"`), without touching counters.
    pub fn encrypt_with_nonce(
        &mut self,
        plaintext: &[u8],
        nonce_bytes: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>> {
        let n = Self::pad_explicit_nonce(nonce_bytes);
        self.out_cipher
            .encrypt(
                &Nonce::from(n),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| Error::Crypto {
                operation: "encrypt",
            })
    }

    /// Decrypt `ciphertext` using an explicit nonce (e.g. `b"PV-Msg02"`), without touching counters.
    pub fn decrypt_with_nonce(
        &mut self,
        ciphertext: &[u8],
        nonce_bytes: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>> {
        let n = Self::pad_explicit_nonce(nonce_bytes);
        self.in_cipher
            .decrypt(
                &Nonce::from(n),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| Error::Crypto {
                operation: "decrypt",
            })
    }
}

#[cfg(feature = "tokio")]
mod stream {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::{Error, HapCipher, Result};

    /// HAP-IP 1024-byte framed encrypted TCP stream (used by AirPlay 2 control,
    /// event, and data channels after Pair-Verify).
    pub struct HapStream {
        stream: TcpStream,
        cipher: Option<HapCipher>,
        read_buf: Vec<u8>,
    }

    impl HapStream {
        /// Wrap a connected [`TcpStream`] in plaintext mode until [`Self::enable_encryption`] is called.
        pub fn new(stream: TcpStream) -> Self {
            Self {
                stream,
                cipher: None,
                read_buf: Vec::new(),
            }
        }

        /// Switch this stream into HAP 1024-byte ChaCha20-Poly1305 framed encryption.
        pub fn enable_encryption(&mut self, out_key: [u8; 32], in_key: [u8; 32]) {
            self.cipher = Some(HapCipher::new_8byte_nonce(out_key, in_key));
        }

        /// Local IP address as a string (falling back to `"127.0.0.1"` if unavailable).
        pub fn local_ip(&self) -> String {
            self.stream
                .local_addr()
                .map(|a| a.ip().to_string())
                .unwrap_or_else(|_| "127.0.0.1".to_string())
        }

        /// Remote peer IP address as a string (falling back to `"127.0.0.1"` if unavailable).
        pub fn peer_ip(&self) -> String {
            self.stream
                .peer_addr()
                .map(|a| a.ip().to_string())
                .unwrap_or_else(|_| "127.0.0.1".to_string())
        }

        /// Write `data`, encrypting in 1024-byte HAP frames once encryption is active.
        pub async fn write_all_encrypted(&mut self, data: &[u8]) -> Result<()> {
            let Some(ref mut cipher) = self.cipher else {
                self.stream.write_all(data).await?;
                return Ok(());
            };
            let mut out = Vec::with_capacity(data.len() + (data.len() / 1024 + 1) * 18);
            for chunk in data.chunks(1024) {
                let len_bytes = (chunk.len() as u16).to_le_bytes();
                let enc = cipher.encrypt(chunk, &len_bytes)?;
                out.extend_from_slice(&len_bytes);
                out.extend_from_slice(&enc);
            }
            self.stream.write_all(&out).await?;
            Ok(())
        }

        /// Read at least one decrypted chunk into the internal buffer and return bytes added.
        pub async fn read_more(&mut self) -> Result<usize> {
            if let Some(ref mut cipher) = self.cipher {
                let mut len_bytes = [0u8; 2];
                self.stream.read_exact(&mut len_bytes).await?;
                let plain_len = usize::from(u16::from_le_bytes(len_bytes));
                let mut block = vec![0u8; plain_len + 16];
                self.stream.read_exact(&mut block).await?;
                let plain = cipher.decrypt(&block, &len_bytes)?;
                let n = plain.len();
                self.read_buf.extend_from_slice(&plain);
                Ok(n)
            } else {
                let mut tmp = [0u8; 4096];
                let n = self.stream.read(&mut tmp).await?;
                if n == 0 {
                    return Err(Error::UnexpectedEof);
                }
                self.read_buf.extend_from_slice(&tmp[..n]);
                Ok(n)
            }
        }

        /// View buffered plaintext bytes read so far.
        pub fn buffer(&self) -> &[u8] {
            &self.read_buf
        }

        /// Remove and return the first `n` bytes from the internal read buffer.
        pub fn drain_prefix(&mut self, n: usize) -> Vec<u8> {
            self.read_buf.drain(..n).collect()
        }
    }
}

#[cfg(feature = "tokio")]
pub use stream::HapStream;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_hap_credentials_string() {
        let creds = HapCredentials {
            ltpk: [0x11; 32],
            ltsk: [0x22; 32],
            atv_id: b"AA:BB:CC:DD:EE:FF".to_vec(),
            client_id: b"12345678-1234-1234-1234-1234567890ab".to_vec(),
        };
        let encoded = creds.to_string();
        let parsed: HapCredentials = encoded.parse().unwrap();
        assert_eq!(parsed, creds);
    }

    #[test]
    fn roundtrip_chacha20_8byte_and_12byte_nonces() {
        let key = [0x42; 32];
        let mut c1 = HapCipher::new_8byte_nonce(key, key);
        let ct1 = c1.encrypt(b"hello hap", b"aad1").unwrap();
        assert_eq!(c1.decrypt(&ct1, b"aad1").unwrap(), b"hello hap");

        let mut c2 = HapCipher::new_12byte_nonce(key, key);
        let ct2 = c2.encrypt(b"hello companion", b"hdr4").unwrap();
        assert_eq!(c2.decrypt(&ct2, b"hdr4").unwrap(), b"hello companion");
    }
}
