//! HAP TLV8 (Type-Length-Value with 8-bit tag/length and >255-byte chunking).

use std::collections::BTreeMap;

use crate::{Error, Result};

/// Standard HAP TLV8 tags plus Apple Companion extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum TlvTag {
    /// Pairing method (`0x00`).
    Method = 0x00,
    /// Pairing identifier (`0x01`).
    Identifier = 0x01,
    /// SRP salt (`0x02`).
    Salt = 0x02,
    /// Public key (`0x03`).
    PublicKey = 0x03,
    /// SRP proof (`0x04`).
    Proof = 0x04,
    /// Encrypted sub-TLV payload (`0x05`).
    EncryptedData = 0x05,
    /// Handshake sequence number / state (`0x06`).
    SeqNo = 0x06,
    /// HAP error code (`0x07`).
    Error = 0x07,
    /// Retry delay (`0x08`).
    BackOff = 0x08,
    /// MFi / device certificate (`0x09`).
    Certificate = 0x09,
    /// Ed25519 signature (`0x0A`).
    Signature = 0x0A,
    /// Controller permissions (`0x0B`).
    Permissions = 0x0B,
    /// Non-final fragment (`0x0C`).
    FragmentData = 0x0C,
    /// Final fragment (`0x0D`).
    FragmentLast = 0x0D,
    /// Client display name extension (`0x11`).
    Name = 0x11,
    /// Pairing flags (`0x13`).
    Flags = 0x13,
}

impl TlvTag {
    /// Return the raw wire tag byte.
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Format a HAP error code byte into a human-readable label.
pub fn format_hap_error(code: u8) -> &'static str {
    match code {
        0x01 => "Unknown",
        0x02 => "Authentication (wrong PIN or invalid credentials)",
        0x03 => "BackOff",
        0x04 => "MaxPeers",
        0x05 => "MaxTries",
        0x06 => "Unavailable",
        0x07 => "Busy",
        _ => "Other",
    }
}

/// Parse TLV8 bytes into a map from raw tag byte to concatenated payload bytes.
pub fn read_tlv(data: &[u8]) -> Result<BTreeMap<u8, Vec<u8>>> {
    let mut map: BTreeMap<u8, Vec<u8>> = BTreeMap::new();
    let mut pos = 0;
    while pos < data.len() {
        if pos + 2 > data.len() {
            return Err(Error::TruncatedTlv(format!(
                "truncated TLV8 header at offset {pos}"
            )));
        }
        let tag = data[pos];
        let len = usize::from(data[pos + 1]);
        pos += 2;
        if pos + len > data.len() {
            return Err(Error::TruncatedTlv(format!(
                "truncated TLV8 value for tag {tag:#04x} (need {len} bytes)"
            )));
        }
        map.entry(tag)
            .or_default()
            .extend_from_slice(&data[pos..pos + len]);
        pos += len;
    }
    Ok(map)
}

/// Encode ordered `(tag, bytes)` entries into TLV8, splitting values >255 bytes.
pub fn write_tlv<'a, I>(entries: I) -> Vec<u8>
where
    I: IntoIterator<Item = (TlvTag, &'a [u8])>,
{
    let mut out = Vec::new();
    for (tag, val) in entries {
        if val.is_empty() {
            out.push(tag.as_u8());
            out.push(0);
            continue;
        }
        for chunk in val.chunks(255) {
            out.push(tag.as_u8());
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
    }
    out
}

/// Return [`Error::HapStatus`] if a decoded TLV8 map contains a HAP Error tag.
pub fn check_tlv_error(tlv: &BTreeMap<u8, Vec<u8>>) -> Result<()> {
    if let Some(err_bytes) = tlv.get(&TlvTag::Error.as_u8()) {
        let code = err_bytes.first().copied().unwrap_or(0);
        return Err(Error::HapStatus {
            code,
            label: format_hap_error(code),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_fragmented_tlv8() {
        let big = vec![0xABu8; 384]; // SRP 3072-bit public key size
        let encoded = write_tlv([
            (TlvTag::SeqNo, &[0x03][..]),
            (TlvTag::PublicKey, big.as_slice()),
        ]);
        let decoded = read_tlv(&encoded).unwrap();
        assert_eq!(decoded.get(&TlvTag::SeqNo.as_u8()).unwrap(), &[0x03]);
        assert_eq!(decoded.get(&TlvTag::PublicKey.as_u8()).unwrap(), &big);
    }
}
