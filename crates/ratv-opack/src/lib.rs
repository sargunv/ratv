//! Pure-Rust encoder and decoder for Apple's OPACK binary object format.
//!
//! OPACK is the compact binary serialization format used by Apple's Rapport /
//! Companion Link, AirPlay 2, AirDrop, and Continuity protocols. It supports
//! small inline integers, signed little-endian integers, UTF-8 strings, raw
//! bytes, UUIDs, ordered arrays/dictionaries, and back-reference tables for
//! deduplicating repeated values.
//!
//! # Example
//!
//! ```
//! use ratv_opack::{OpackValue, pack, unpack_exact};
//!
//! let msg = OpackValue::dict([
//!     ("_i", OpackValue::from("_systemInfo")),
//!     ("_t", OpackValue::from(2u32)),
//! ]);
//! let bytes = pack(&msg);
//! let decoded = unpack_exact(&bytes).unwrap();
//! assert_eq!(decoded, msg);
//! ```

use std::collections::BTreeMap;

use uuid::Uuid;

/// Errors returned while decoding an OPACK payload.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Input ended before a value or length field could be read.
    #[error("unexpected EOF in OPACK payload")]
    UnexpectedEof,
    /// Input was shorter than required by the tag or length prefix.
    #[error("truncated OPACK {kind} (expected {expected} bytes, got {actual})")]
    Truncated {
        /// Human-readable description of the truncated field.
        kind: &'static str,
        /// Number of bytes required.
        expected: usize,
        /// Number of bytes remaining.
        actual: usize,
    },
    /// A string value was not valid UTF-8.
    #[error("invalid UTF-8 in OPACK string: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),
    /// A back-reference tag pointed past the end of the decode table.
    #[error("OPACK back-reference index {index} out of bounds (table size {table_len})")]
    BackReferenceOutOfBounds {
        /// Referenced index.
        index: usize,
        /// Current number of entries in the back-reference table.
        table_len: usize,
    },
    /// A sentinel-terminated array or dictionary ended without `0x03`.
    #[error("unterminated OPACK {kind}")]
    Unterminated {
        /// `"array"` or `"dict"`.
        kind: &'static str,
    },
    /// Encountered an unknown or unsupported OPACK tag byte.
    #[error("unsupported OPACK tag byte {0:#04x}")]
    UnsupportedTag(u8),
    /// [`unpack_exact`] found unconsumed bytes after the root value.
    #[error("unexpected {0} trailing byte(s) after OPACK value")]
    TrailingBytes(usize),
}

/// Convenience result alias for OPACK operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Dynamically typed OPACK value.
#[derive(Debug, Clone, PartialEq)]
pub enum OpackValue {
    /// Null sentinel (`0x04`).
    Null,
    /// Boolean (`0x01` = true, `0x02` = false).
    Bool(bool),
    /// Signed 64-bit integer.
    Int(i64),
    /// Unsigned 64-bit integer.
    Uint(u64),
    /// IEEE-754 floating-point number (`f32` decoded as `f64`, encoded as `f64`).
    Float(f64),
    /// 16-byte UUID (`0x05`).
    Uuid(Uuid),
    /// UTF-8 string.
    String(String),
    /// Raw byte buffer.
    Bytes(Vec<u8>),
    /// Ordered sequence of OPACK values.
    Array(Vec<OpackValue>),
    /// Ordered key-value dictionary (preserves insertion order, matching Apple/pyatv).
    Dict(Vec<(OpackValue, OpackValue)>),
}

impl OpackValue {
    /// Construct an [`OpackValue::Dict`] from any iterator of key-value pairs.
    pub fn dict<I, K, V>(iter: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OpackValue>,
        V: Into<OpackValue>,
    {
        Self::Dict(
            iter.into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }

    /// View this value as a dictionary entry slice, if it is [`OpackValue::Dict`].
    pub fn as_dict(&self) -> Option<&[(OpackValue, OpackValue)]> {
        match self {
            Self::Dict(entries) => Some(entries),
            _ => None,
        }
    }

    /// View this value as an array slice, if it is [`OpackValue::Array`].
    pub fn as_array(&self) -> Option<&[OpackValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// Look up a string key inside an [`OpackValue::Dict`].
    pub fn get(&self, key: &str) -> Option<&OpackValue> {
        self.as_dict()?.iter().find_map(|(k, v)| match k {
            OpackValue::String(s) if s == key => Some(v),
            _ => None,
        })
    }

    /// Borrow the inner string slice if this value is [`OpackValue::String`].
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Borrow the inner byte slice if this value is [`OpackValue::Bytes`].
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    /// Return this value as `u64` if it is a non-negative integer.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Uint(u) => Some(*u),
            Self::Int(i) if *i >= 0 => Some(*i as u64),
            _ => None,
        }
    }

    /// Return this value as `i64` if it is an integer that fits in `i64`.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            Self::Uint(u) => i64::try_from(*u).ok(),
            _ => None,
        }
    }

    /// Return this value as a finite `f64` if it is a finite float or integer.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(f) if f.is_finite() => Some(*f),
            Self::Int(i) => Some(*i as f64),
            Self::Uint(u) => Some(*u as f64),
            _ => None,
        }
    }

    /// Return this value as `bool` if it is [`OpackValue::Bool`].
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Return this value as a [`Uuid`] if it is [`OpackValue::Uuid`].
    pub fn as_uuid(&self) -> Option<Uuid> {
        match self {
            Self::Uuid(u) => Some(*u),
            _ => None,
        }
    }

    /// Extract all string-to-string entries from an [`OpackValue::Dict`].
    pub fn as_string_map(&self) -> Option<BTreeMap<String, String>> {
        let entries = self.as_dict()?;
        let mut out = BTreeMap::new();
        for (k, v) in entries {
            if let (Some(ks), Some(vs)) = (k.as_str(), v.as_str()) {
                out.insert(ks.to_string(), vs.to_string());
            }
        }
        Some(out)
    }
}

impl From<bool> for OpackValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<i64> for OpackValue {
    fn from(v: i64) -> Self {
        if v >= 0 {
            Self::Uint(v as u64)
        } else {
            Self::Int(v)
        }
    }
}

impl From<i32> for OpackValue {
    fn from(v: i32) -> Self {
        Self::from(i64::from(v))
    }
}

impl From<u32> for OpackValue {
    fn from(v: u32) -> Self {
        Self::Uint(u64::from(v))
    }
}

impl From<u64> for OpackValue {
    fn from(v: u64) -> Self {
        Self::Uint(v)
    }
}

impl From<f64> for OpackValue {
    fn from(v: f64) -> Self {
        Self::Float(v)
    }
}

impl From<f32> for OpackValue {
    fn from(v: f32) -> Self {
        Self::Float(f64::from(v))
    }
}

impl From<&str> for OpackValue {
    fn from(v: &str) -> Self {
        Self::String(v.to_string())
    }
}

impl From<String> for OpackValue {
    fn from(v: String) -> Self {
        Self::String(v)
    }
}

impl From<Vec<u8>> for OpackValue {
    fn from(v: Vec<u8>) -> Self {
        Self::Bytes(v)
    }
}

impl From<&[u8]> for OpackValue {
    fn from(v: &[u8]) -> Self {
        Self::Bytes(v.to_vec())
    }
}

impl From<Uuid> for OpackValue {
    fn from(v: Uuid) -> Self {
        Self::Uuid(v)
    }
}

impl From<Vec<OpackValue>> for OpackValue {
    fn from(v: Vec<OpackValue>) -> Self {
        Self::Array(v)
    }
}

/// Encode an [`OpackValue`] into OPACK binary wire format.
pub fn pack(value: &OpackValue) -> Vec<u8> {
    let mut table: Vec<Vec<u8>> = Vec::new();
    pack_inner(value, &mut table)
}

fn pack_inner(value: &OpackValue, table: &mut Vec<Vec<u8>>) -> Vec<u8> {
    let mut encoded = match value {
        OpackValue::Null => vec![0x04],
        OpackValue::Bool(true) => vec![0x01],
        OpackValue::Bool(false) => vec![0x02],
        OpackValue::Uuid(u) => {
            let mut buf = Vec::with_capacity(17);
            buf.push(0x05);
            buf.extend_from_slice(u.as_bytes());
            buf
        }
        OpackValue::Int(v) => encode_int(*v),
        OpackValue::Uint(v) => encode_uint(*v),
        OpackValue::Float(f) => {
            let mut buf = Vec::with_capacity(9);
            buf.push(0x36);
            buf.extend_from_slice(&f.to_le_bytes());
            buf
        }
        OpackValue::String(s) => {
            let bytes = s.as_bytes();
            let len = bytes.len();
            let mut buf = Vec::with_capacity(len + 5);
            if len <= 0x20 {
                buf.push(0x40 + len as u8);
            } else if len <= 0xFF {
                buf.push(0x61);
                buf.push(len as u8);
            } else if len <= 0xFFFF {
                buf.push(0x62);
                buf.extend_from_slice(&(len as u16).to_le_bytes());
            } else if len <= 0xFF_FFFF {
                buf.push(0x63);
                buf.extend_from_slice(&(len as u32).to_le_bytes()[..3]);
            } else {
                buf.push(0x64);
                buf.extend_from_slice(&(len as u32).to_le_bytes());
            }
            buf.extend_from_slice(bytes);
            buf
        }
        OpackValue::Bytes(bytes) => {
            let len = bytes.len();
            let mut buf = Vec::with_capacity(len + 9);
            if len <= 0x20 {
                buf.push(0x70 + len as u8);
            } else if len <= 0xFF {
                buf.push(0x91);
                buf.push(len as u8);
            } else if len <= 0xFFFF {
                buf.push(0x92);
                buf.extend_from_slice(&(len as u16).to_le_bytes());
            } else if len <= u32::MAX as usize {
                buf.push(0x93);
                buf.extend_from_slice(&(len as u32).to_le_bytes());
            } else {
                buf.push(0x94);
                buf.extend_from_slice(&(len as u64).to_le_bytes());
            }
            buf.extend_from_slice(bytes);
            buf
        }
        OpackValue::Array(items) => {
            let mut buf = Vec::new();
            buf.push(0xD0 + items.len().min(0x0F) as u8);
            for item in items {
                buf.extend_from_slice(&pack_inner(item, table));
            }
            if items.len() >= 0x0F {
                buf.push(0x03);
            }
            return buf;
        }
        OpackValue::Dict(entries) => {
            let mut buf = Vec::new();
            buf.push(0xE0 + entries.len().min(0x0F) as u8);
            for (k, v) in entries {
                buf.extend_from_slice(&pack_inner(k, table));
                buf.extend_from_slice(&pack_inner(v, table));
            }
            if entries.len() >= 0x0F {
                buf.push(0x03);
            }
            return buf;
        }
    };

    if let Some(idx) = table.iter().position(|existing| existing == &encoded) {
        encoded = if idx < 0x21 {
            vec![0xA0 + idx as u8]
        } else if idx <= 0xFF {
            vec![0xC1, idx as u8]
        } else if idx <= 0xFFFF {
            let mut b = vec![0xC2];
            b.extend_from_slice(&(idx as u16).to_le_bytes());
            b
        } else {
            let mut b = vec![0xC3];
            b.extend_from_slice(&(idx as u32).to_le_bytes());
            b
        };
    } else if encoded.len() > 1 {
        table.push(encoded.clone());
    }

    encoded
}

/// Encode a signed integer matching Apple CoreUtils `OPACKEncoderCreateData`:
/// tags `0x30`..=`0x33` carry signed two's-complement little-endian integers
/// (`i8`, `i16`, `i32`, `i64`), `0x07` is `-1`, and `0x08`..=`0x2F` are `0`..=`39`.
fn encode_int(v: i64) -> Vec<u8> {
    if v == -1 {
        vec![0x07]
    } else if (0..0x28).contains(&v) {
        vec![(v as u8) + 8]
    } else if let Ok(v8) = i8::try_from(v) {
        vec![0x30, v8 as u8]
    } else if let Ok(v16) = i16::try_from(v) {
        let mut b = Vec::with_capacity(3);
        b.push(0x31);
        b.extend_from_slice(&v16.to_le_bytes());
        b
    } else if let Ok(v32) = i32::try_from(v) {
        let mut b = Vec::with_capacity(5);
        b.push(0x32);
        b.extend_from_slice(&v32.to_le_bytes());
        b
    } else {
        let mut b = Vec::with_capacity(9);
        b.push(0x33);
        b.extend_from_slice(&v.to_le_bytes());
        b
    }
}

/// Encode an unsigned integer matching Apple CoreUtils `OPACKEncoderCreateData`.
///
/// Values `128..=255` MUST use `0x31` (2-byte signed `i16`), `32768..=65535`
/// MUST use `0x32` (4-byte signed `i32`), and `2^31..=2^32-1` MUST use `0x33`
/// (8-byte `i64`) — otherwise `OPACKDecodeData` sign-extends them as negative.
fn encode_uint(v: u64) -> Vec<u8> {
    if v < 0x28 {
        vec![(v as u8) + 8]
    } else if v <= i8::MAX as u64 {
        vec![0x30, v as u8]
    } else if v <= i16::MAX as u64 {
        let mut b = Vec::with_capacity(3);
        b.push(0x31);
        b.extend_from_slice(&(v as u16).to_le_bytes());
        b
    } else if v <= i32::MAX as u64 {
        let mut b = Vec::with_capacity(5);
        b.push(0x32);
        b.extend_from_slice(&(v as u32).to_le_bytes());
        b
    } else {
        let mut b = Vec::with_capacity(9);
        b.push(0x33);
        b.extend_from_slice(&v.to_le_bytes());
        b
    }
}

/// Decode an OPACK binary buffer into `(OpackValue, remaining_bytes)`.
pub fn unpack(data: &[u8]) -> Result<(OpackValue, &[u8])> {
    let mut table: Vec<OpackValue> = Vec::new();
    unpack_inner(data, &mut table)
}

/// Decode a complete OPACK binary buffer, returning [`Error::TrailingBytes`] if
/// unconsumed bytes remain after the root value.
pub fn unpack_exact(data: &[u8]) -> Result<OpackValue> {
    let (value, rest) = unpack(data)?;
    if !rest.is_empty() {
        return Err(Error::TrailingBytes(rest.len()));
    }
    Ok(value)
}

fn read_le_uint(slice: &[u8]) -> u64 {
    let mut bytes = [0u8; 8];
    bytes[..slice.len()].copy_from_slice(slice);
    u64::from_le_bytes(bytes)
}

fn require_len(data: &[u8], expected: usize, kind: &'static str) -> Result<()> {
    if data.len() < expected {
        return Err(Error::Truncated {
            kind,
            expected,
            actual: data.len(),
        });
    }
    Ok(())
}

fn unpack_inner<'a>(data: &'a [u8], table: &mut Vec<OpackValue>) -> Result<(OpackValue, &'a [u8])> {
    let Some(&tag) = data.first() else {
        return Err(Error::UnexpectedEof);
    };
    let mut add_to_table = true;
    let (value, rest): (OpackValue, &'a [u8]) = match tag {
        0x01 => {
            add_to_table = false;
            (OpackValue::Bool(true), &data[1..])
        }
        0x02 => {
            add_to_table = false;
            (OpackValue::Bool(false), &data[1..])
        }
        0x04 => {
            add_to_table = false;
            (OpackValue::Null, &data[1..])
        }
        0x05 => {
            require_len(data, 17, "UUID")?;
            let bytes: [u8; 16] = data[1..17].try_into().unwrap();
            (OpackValue::Uuid(Uuid::from_bytes(bytes)), &data[17..])
        }
        0x06 => {
            // Apple absolute time (8-byte little-endian)
            require_len(data, 9, "timestamp")?;
            let raw = u64::from_le_bytes(data[1..9].try_into().unwrap());
            (OpackValue::Uint(raw), &data[9..])
        }
        0x07 => {
            add_to_table = false;
            (OpackValue::Int(-1), &data[1..])
        }
        0x08..=0x2F => {
            add_to_table = false;
            (OpackValue::Uint(u64::from(tag - 8)), &data[1..])
        }
        0x30..=0x33 => {
            let nbytes = 1usize << (tag & 0x0F);
            require_len(data, 1 + nbytes, "integer")?;
            let slice = &data[1..1 + nbytes];
            let signed = match nbytes {
                1 => i64::from(i8::from_le_bytes([slice[0]])),
                2 => i64::from(i16::from_le_bytes([slice[0], slice[1]])),
                4 => i64::from(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])),
                8 => i64::from_le_bytes(slice.try_into().unwrap()),
                _ => unreachable!(),
            };
            let val = if signed >= 0 {
                OpackValue::Uint(signed as u64)
            } else {
                OpackValue::Int(signed)
            };
            (val, &data[1 + nbytes..])
        }
        0x35 => {
            require_len(data, 5, "f32")?;
            let f = f32::from_le_bytes(data[1..5].try_into().unwrap());
            (OpackValue::Float(f64::from(f)), &data[5..])
        }
        0x36 => {
            require_len(data, 9, "f64")?;
            let f = f64::from_le_bytes(data[1..9].try_into().unwrap());
            (OpackValue::Float(f), &data[9..])
        }
        0x40..=0x60 => {
            let len = usize::from(tag - 0x40);
            require_len(data, 1 + len, "short string")?;
            if len == 0 {
                add_to_table = false;
            }
            let s = std::str::from_utf8(&data[1..1 + len])?.to_string();
            (OpackValue::String(s), &data[1 + len..])
        }
        0x61..=0x64 => {
            let len_bytes = usize::from(tag & 0x0F);
            require_len(data, 1 + len_bytes, "string length")?;
            let len = read_le_uint(&data[1..1 + len_bytes]) as usize;
            let total = 1usize
                .checked_add(len_bytes)
                .and_then(|v| v.checked_add(len))
                .ok_or(Error::Truncated {
                    kind: "string body",
                    expected: usize::MAX,
                    actual: data.len(),
                })?;
            require_len(data, total, "string body")?;
            let s = std::str::from_utf8(&data[1 + len_bytes..total])?.to_string();
            (OpackValue::String(s), &data[total..])
        }
        0x70..=0x90 => {
            let len = usize::from(tag - 0x70);
            require_len(data, 1 + len, "short bytes")?;
            if len == 0 {
                add_to_table = false;
            }
            (
                OpackValue::Bytes(data[1..1 + len].to_vec()),
                &data[1 + len..],
            )
        }
        0x91..=0x94 => {
            let len_bytes = 1usize << ((tag & 0x0F) - 1);
            require_len(data, 1 + len_bytes, "bytes length")?;
            let len = read_le_uint(&data[1..1 + len_bytes]) as usize;
            let total = 1usize
                .checked_add(len_bytes)
                .and_then(|v| v.checked_add(len))
                .ok_or(Error::Truncated {
                    kind: "bytes body",
                    expected: usize::MAX,
                    actual: data.len(),
                })?;
            require_len(data, total, "bytes body")?;
            (
                OpackValue::Bytes(data[1 + len_bytes..total].to_vec()),
                &data[total..],
            )
        }
        0xA0..=0xC0 => {
            add_to_table = false;
            let idx = usize::from(tag - 0xA0);
            let Some(v) = table.get(idx).cloned() else {
                return Err(Error::BackReferenceOutOfBounds {
                    index: idx,
                    table_len: table.len(),
                });
            };
            (v, &data[1..])
        }
        0xC1..=0xC4 => {
            add_to_table = false;
            let len_bytes = usize::from(tag - 0xC0);
            require_len(data, 1 + len_bytes, "extended back-reference")?;
            let idx = read_le_uint(&data[1..1 + len_bytes]) as usize;
            let Some(v) = table.get(idx).cloned() else {
                return Err(Error::BackReferenceOutOfBounds {
                    index: idx,
                    table_len: table.len(),
                });
            };
            (v, &data[1 + len_bytes..])
        }
        0xD0..=0xDF => {
            add_to_table = false;
            let count = usize::from(tag & 0x0F);
            let mut ptr = &data[1..];
            let mut out = Vec::new();
            if count == 0x0F {
                loop {
                    let Some(&next) = ptr.first() else {
                        return Err(Error::Unterminated { kind: "array" });
                    };
                    if next == 0x03 {
                        ptr = &ptr[1..];
                        break;
                    }
                    let (item, next_ptr) = unpack_inner(ptr, table)?;
                    out.push(item);
                    ptr = next_ptr;
                }
            } else {
                for _ in 0..count {
                    let (item, next_ptr) = unpack_inner(ptr, table)?;
                    out.push(item);
                    ptr = next_ptr;
                }
            }
            (OpackValue::Array(out), ptr)
        }
        0xE0..=0xEF => {
            add_to_table = false;
            let count = usize::from(tag & 0x0F);
            let mut ptr = &data[1..];
            let mut out = Vec::new();
            if count == 0x0F {
                loop {
                    let Some(&next) = ptr.first() else {
                        return Err(Error::Unterminated { kind: "dict" });
                    };
                    if next == 0x03 {
                        ptr = &ptr[1..];
                        break;
                    }
                    let (k, p1) = unpack_inner(ptr, table)?;
                    let (v, p2) = unpack_inner(p1, table)?;
                    out.push((k, v));
                    ptr = p2;
                }
            } else {
                for _ in 0..count {
                    let (k, p1) = unpack_inner(ptr, table)?;
                    let (v, p2) = unpack_inner(p1, table)?;
                    out.push((k, v));
                    ptr = p2;
                }
            }
            (OpackValue::Dict(out), ptr)
        }
        other => return Err(Error::UnsupportedTag(other)),
    };

    if add_to_table && !table.contains(&value) {
        table.push(value.clone());
    }

    Ok((value, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_opack_nested_dict_and_backrefs() {
        let msg = OpackValue::dict([
            ("_i", OpackValue::from("_systemInfo")),
            ("_t", OpackValue::from(2u32)),
            ("_x", OpackValue::from(12345u32)),
            (
                "_c",
                OpackValue::dict([
                    ("name", OpackValue::from("ratv")),
                    ("model", OpackValue::from("ratv")), // triggers back-ref
                    ("flag", OpackValue::from(true)),
                    ("bytes", OpackValue::from(vec![1u8, 2, 3, 4])),
                    (
                        "list",
                        OpackValue::Array(vec![OpackValue::from("a"), OpackValue::from("a")]),
                    ),
                ]),
            ),
        ]);

        let bytes = pack(&msg);
        let decoded = unpack_exact(&bytes).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn roundtrip_large_dict_with_sentinel() {
        let entries: Vec<(OpackValue, OpackValue)> = (0..20)
            .map(|i| {
                (
                    OpackValue::from(format!("key_{i}")),
                    OpackValue::from(i as u64),
                )
            })
            .collect();
        let dict = OpackValue::Dict(entries);
        let bytes = pack(&dict);
        assert_eq!(bytes[0], 0xEF);
        assert_eq!(*bytes.last().unwrap(), 0x03);
        let decoded = unpack_exact(&bytes).unwrap();
        assert_eq!(decoded, dict);
    }

    #[test]
    fn roundtrip_negative_floats_and_signed_ints() {
        let msg = OpackValue::dict([
            ("_skpS", OpackValue::from(-15.5f64)),
            ("_vol", OpackValue::from(0.75f32)),
            ("neg", OpackValue::from(-42i64)),
        ]);
        let bytes = pack(&msg);
        let decoded = unpack_exact(&bytes).unwrap();
        assert_eq!(
            decoded.get("_skpS").and_then(OpackValue::as_f64),
            Some(-15.5)
        );
        assert_eq!(decoded.get("_vol").and_then(OpackValue::as_f64), Some(0.75));
        assert_eq!(decoded.get("neg").and_then(OpackValue::as_i64), Some(-42));
    }

    #[test]
    fn encodes_signed_integer_boundaries_like_apple_coreutils() {
        assert_eq!(pack(&OpackValue::from(-1i64)), vec![0x07]);
        assert_eq!(pack(&OpackValue::from(-128i64)), vec![0x30, 0x80]);
        assert_eq!(pack(&OpackValue::from(-129i64)), vec![0x31, 0x7f, 0xff]);
        assert_eq!(pack(&OpackValue::from(0u64)), vec![0x08]);
        assert_eq!(pack(&OpackValue::from(39u64)), vec![0x2f]);
        assert_eq!(pack(&OpackValue::from(40u64)), vec![0x30, 0x28]);
        assert_eq!(pack(&OpackValue::from(127u64)), vec![0x30, 0x7f]);
        assert_eq!(pack(&OpackValue::from(128u64)), vec![0x31, 0x80, 0x00]);
        assert_eq!(pack(&OpackValue::from(200u64)), vec![0x31, 0xc8, 0x00]);
        assert_eq!(pack(&OpackValue::from(255u64)), vec![0x31, 0xff, 0x00]);
        assert_eq!(pack(&OpackValue::from(32767u64)), vec![0x31, 0xff, 0x7f]);
        assert_eq!(
            pack(&OpackValue::from(32768u64)),
            vec![0x32, 0x00, 0x80, 0x00, 0x00]
        );
        assert_eq!(
            pack(&OpackValue::from(2_147_483_647u64)),
            vec![0x32, 0xff, 0xff, 0xff, 0x7f]
        );
        assert_eq!(
            pack(&OpackValue::from(2_147_483_648u64)),
            vec![0x33, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00]
        );

        for v in [
            -1i64,
            -128,
            -129,
            -32768,
            -32769,
            0,
            39,
            40,
            127,
            128,
            200,
            255,
            256,
            500,
            1000,
            32767,
            32768,
            65535,
            2_147_483_647,
            2_147_483_648,
            15_000_000_000,
        ] {
            let encoded = pack(&OpackValue::from(v));
            let decoded = unpack_exact(&encoded).unwrap();
            assert_eq!(decoded.as_i64(), Some(v), "failed roundtrip for {v}");
        }
    }

    #[test]
    fn rejects_trailing_bytes_in_unpack_exact() {
        let mut bytes = pack(&OpackValue::from(42u64));
        bytes.push(0x00);
        assert!(matches!(unpack_exact(&bytes), Err(Error::TrailingBytes(1))));
    }
}
