//! Zero-protoc Protobuf wire primitives and MRP message framing.

use uuid::Uuid;

use crate::error::{Error, Result};

// ---------------------------------------------------------------------------
// MRP ProtocolMessage.Type values
// ---------------------------------------------------------------------------

/// `SEND_COMMAND_MESSAGE` (`ProtocolMessage.Type = 1`).
pub const MSG_SEND_COMMAND: u32 = 1;
/// `SET_STATE_MESSAGE` (`ProtocolMessage.Type = 4`).
pub const MSG_SET_STATE: u32 = 4;
/// `DEVICE_INFO_MESSAGE` (`ProtocolMessage.Type = 15`).
pub const MSG_DEVICE_INFO: u32 = 15;
/// `CLIENT_UPDATES_CONFIG_MESSAGE` (`ProtocolMessage.Type = 16`).
pub const MSG_CLIENT_UPDATES_CONFIG: u32 = 16;
/// `VOLUME_CONTROL_AVAILABILITY_MESSAGE` (`ProtocolMessage.Type = 17`).
pub const MSG_VOLUME_CONTROL_AVAILABILITY: u32 = 17;
/// `GET_KEYBOARD_SESSION_MESSAGE` (`ProtocolMessage.Type = 24`).
pub const MSG_GET_KEYBOARD_SESSION: u32 = 24;
/// `PLAYBACK_QUEUE_REQUEST_MESSAGE` (`ProtocolMessage.Type = 32`).
pub const MSG_PLAYBACK_QUEUE_REQUEST: u32 = 32;
/// `DEVICE_INFO_UPDATE_MESSAGE` (`ProtocolMessage.Type = 37`).
pub const MSG_DEVICE_INFO_UPDATE: u32 = 37;
/// `SET_CONNECTION_STATE_MESSAGE` (`ProtocolMessage.Type = 38`).
pub const MSG_SET_CONNECTION_STATE: u32 = 38;
/// `WAKE_DEVICE_MESSAGE` (`ProtocolMessage.Type = 41`).
pub const MSG_WAKE_DEVICE: u32 = 41;
/// `GENERIC_MESSAGE` (`ProtocolMessage.Type = 42`).
pub const MSG_GENERIC: u32 = 42;
/// `SET_NOW_PLAYING_CLIENT_MESSAGE` (`ProtocolMessage.Type = 46`).
pub const MSG_SET_NOW_PLAYING_CLIENT: u32 = 46;
/// `SET_NOW_PLAYING_PLAYER_MESSAGE` (`ProtocolMessage.Type = 47`).
pub const MSG_SET_NOW_PLAYING_PLAYER: u32 = 47;
/// `GET_VOLUME_MESSAGE` (`ProtocolMessage.Type = 49`).
pub const MSG_GET_VOLUME: u32 = 49;
/// `GET_VOLUME_RESULT_MESSAGE` (`ProtocolMessage.Type = 50`).
pub const MSG_GET_VOLUME_RESULT: u32 = 50;
/// `SET_VOLUME_MESSAGE` (`ProtocolMessage.Type = 51`).
pub const MSG_SET_VOLUME: u32 = 51;
/// `VOLUME_DID_CHANGE_MESSAGE` (`ProtocolMessage.Type = 52`).
pub const MSG_VOLUME_DID_CHANGE: u32 = 52;
/// `REMOVE_CLIENT_MESSAGE` (`ProtocolMessage.Type = 53`).
pub const MSG_REMOVE_CLIENT: u32 = 53;
/// `REMOVE_PLAYER_MESSAGE` (`ProtocolMessage.Type = 54`).
pub const MSG_REMOVE_PLAYER: u32 = 54;
/// `UPDATE_CLIENT_MESSAGE` (`ProtocolMessage.Type = 55`).
pub const MSG_UPDATE_CLIENT: u32 = 55;
/// `UPDATE_CONTENT_ITEM_MESSAGE` (`ProtocolMessage.Type = 56`).
pub const MSG_UPDATE_CONTENT_ITEM: u32 = 56;
/// `UPDATE_CONTENT_ITEM_ARTWORK_MESSAGE` (`ProtocolMessage.Type = 57`).
pub const MSG_UPDATE_CONTENT_ITEM_ARTWORK: u32 = 57;
/// `VOLUME_CONTROL_CAPABILITIES_DID_CHANGE_MESSAGE` (`ProtocolMessage.Type = 64`).
pub const MSG_VOLUME_CONTROL_CAPABILITIES_DID_CHANGE: u32 = 64;

// ---------------------------------------------------------------------------
// ProtocolMessage extension field numbers
// ---------------------------------------------------------------------------

pub(crate) const EXT_SEND_COMMAND: u32 = 6;
pub(crate) const EXT_SET_STATE: u32 = 9;
pub(crate) const EXT_DEVICE_INFO: u32 = 20;
pub(crate) const EXT_CLIENT_UPDATES_CONFIG: u32 = 21;
pub(crate) const EXT_VOLUME_CONTROL_AVAILABILITY: u32 = 22;
pub(crate) const EXT_PLAYBACK_QUEUE_REQUEST: u32 = 37;
pub(crate) const EXT_SET_CONNECTION_STATE: u32 = 42;
pub(crate) const EXT_SET_NOW_PLAYING_CLIENT: u32 = 50;
pub(crate) const EXT_SET_NOW_PLAYING_PLAYER: u32 = 51;
pub(crate) const EXT_GET_VOLUME: u32 = 53;
pub(crate) const EXT_GET_VOLUME_RESULT: u32 = 54;
pub(crate) const EXT_SET_VOLUME: u32 = 55;
pub(crate) const EXT_VOLUME_DID_CHANGE: u32 = 56;
pub(crate) const EXT_REMOVE_CLIENT: u32 = 57;
pub(crate) const EXT_REMOVE_PLAYER: u32 = 58;
pub(crate) const EXT_UPDATE_CLIENT: u32 = 59;
pub(crate) const EXT_UPDATE_CONTENT_ITEM: u32 = 60;
pub(crate) const EXT_UPDATE_CONTENT_ITEM_ARTWORK: u32 = 61;
pub(crate) const EXT_VOLUME_CONTROL_CAPABILITIES_DID_CHANGE: u32 = 68;

// ---------------------------------------------------------------------------
// Minimal Protobuf wire encoder / decoder (zero protoc dependency)
// ---------------------------------------------------------------------------

/// Append a Protobuf base-128 varint to `out`.
pub fn write_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

/// Decode a Protobuf base-128 varint from `data`, returning `(value, remaining_bytes)`.
pub fn read_varint(data: &[u8]) -> Result<(u64, &[u8])> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for (i, &b) in data.iter().enumerate() {
        val |= u64::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Ok((val, &data[i + 1..]));
        }
        shift += 7;
        if shift >= 64 {
            return Err(Error::VarintOverflow);
        }
    }
    Err(Error::TruncatedVarint)
}

pub(crate) fn write_tag(out: &mut Vec<u8>, field: u32, wire_type: u8) {
    write_varint(out, (u64::from(field) << 3) | u64::from(wire_type));
}

pub(crate) fn write_u64_field(out: &mut Vec<u8>, field: u32, val: u64) {
    write_tag(out, field, 0);
    write_varint(out, val);
}

pub(crate) fn write_bool_field(out: &mut Vec<u8>, field: u32, val: bool) {
    write_u64_field(out, field, u64::from(val));
}

pub(crate) fn write_str_field(out: &mut Vec<u8>, field: u32, val: &str) {
    write_bytes_field(out, field, val.as_bytes());
}

pub(crate) fn write_bytes_field(out: &mut Vec<u8>, field: u32, val: &[u8]) {
    write_tag(out, field, 2);
    write_varint(out, val.len() as u64);
    out.extend_from_slice(val);
}

pub(crate) fn write_f32_field(out: &mut Vec<u8>, field: u32, val: f32) {
    write_tag(out, field, 5);
    out.extend_from_slice(&val.to_le_bytes());
}

pub(crate) fn write_f64_field(out: &mut Vec<u8>, field: u32, val: f64) {
    write_tag(out, field, 1);
    out.extend_from_slice(&val.to_le_bytes());
}

/// Decoded raw Protobuf wire value.
pub(crate) enum WireVal<'a> {
    Varint(u64),
    Fixed64([u8; 8]),
    Bytes(&'a [u8]),
    Fixed32([u8; 4]),
}

/// Parse all top-level Protobuf fields from `data`.
pub(crate) fn parse_fields(mut data: &[u8]) -> Result<Vec<(u32, WireVal<'_>)>> {
    let mut fields = Vec::new();
    while !data.is_empty() {
        let (tag, rest) = read_varint(data)?;
        let field_num = (tag >> 3) as u32;
        let wire_type = (tag & 0x07) as u8;
        match wire_type {
            0 => {
                let (v, next) = read_varint(rest)?;
                fields.push((field_num, WireVal::Varint(v)));
                data = next;
            }
            1 => {
                let Some((arr, next)) = rest.split_first_chunk::<8>() else {
                    return Err(Error::TruncatedFixed64);
                };
                fields.push((field_num, WireVal::Fixed64(*arr)));
                data = next;
            }
            2 => {
                let (len, after_len) = read_varint(rest)?;
                let len = usize::try_from(len).map_err(|_| Error::LengthOverflow(len))?;
                let Some((bytes, next)) = after_len.split_at_checked(len) else {
                    return Err(Error::TruncatedField {
                        field: field_num,
                        expected: len,
                        actual: after_len.len(),
                    });
                };
                fields.push((field_num, WireVal::Bytes(bytes)));
                data = next;
            }
            5 => {
                let Some((arr, next)) = rest.split_first_chunk::<4>() else {
                    return Err(Error::TruncatedFixed32);
                };
                fields.push((field_num, WireVal::Fixed32(*arr)));
                data = next;
            }
            other => {
                return Err(Error::InvalidWireType {
                    field: field_num,
                    wire_type: other,
                });
            }
        }
    }
    Ok(fields)
}

pub(crate) fn wrap_protocol_message_with_id(
    msg_type: u32,
    identifier: Option<&str>,
    ext_field: Option<(u32, &[u8])>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(96);
    write_u64_field(&mut out, 1, u64::from(msg_type));
    if let Some(id) = identifier {
        write_str_field(&mut out, 2, id);
    }
    write_u64_field(&mut out, 4, 0); // errorCode = NoError
    let uid = Uuid::new_v4().to_string().to_uppercase();
    write_str_field(&mut out, 85, &uid);
    if let Some((field, payload)) = ext_field {
        write_bytes_field(&mut out, field, payload);
    }
    out
}

pub(crate) fn wrap_protocol_message(msg_type: u32, ext_field: Option<(u32, &[u8])>) -> Vec<u8> {
    wrap_protocol_message_with_id(msg_type, None, ext_field)
}

/// Extract `ProtocolMessage.identifier` (field 2), used to match MRP request/response pairs.
pub fn extract_message_identifier(msg_bytes: &[u8]) -> Option<String> {
    let fields = parse_fields(msg_bytes).ok()?;
    for (num, val) in fields {
        if let (2, WireVal::Bytes(b)) = (num, val) {
            let s = String::from_utf8_lossy(b).into_owned();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

/// Encode one or more MRP `ProtocolMessage`s into length-delimited wire bytes.
pub fn frame_mrp_messages(messages: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for msg in messages {
        write_varint(&mut out, msg.len() as u64);
        out.extend_from_slice(msg);
    }
    out
}

/// Decode one or more MRP `ProtocolMessage`s from AirPlay DataStream bytes.
pub fn unframe_mrp_messages(mut data: &[u8]) -> Result<Vec<&[u8]>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        // Unprefixed message starts directly with field 1 varint tag 0x08 (e.g. ConfigureConnection).
        if data[0] == 0x08 {
            out.push(data);
            break;
        }
        let (len, rest) = read_varint(data)?;
        let len = usize::try_from(len).map_err(|_| Error::LengthOverflow(len))?;
        let Some((msg, next)) = rest.split_at_checked(len) else {
            return Err(Error::TruncatedFrame {
                expected: len,
                actual: rest.len(),
            });
        };
        out.push(msg);
        data = next;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_roundtrip_and_errors() {
        for &n in &[
            0u64,
            1,
            127,
            128,
            300,
            16_384,
            u64::from(u32::MAX),
            u64::MAX,
        ] {
            let mut buf = Vec::new();
            write_varint(&mut buf, n);
            let (decoded, rest) = read_varint(&buf).unwrap();
            assert_eq!(decoded, n);
            assert!(rest.is_empty());
        }

        assert_eq!(read_varint(&[]), Err(Error::TruncatedVarint));
        assert_eq!(read_varint(&[0x80]), Err(Error::TruncatedVarint));
        assert_eq!(read_varint(&[0x80; 11]), Err(Error::VarintOverflow));
    }

    #[test]
    fn unframe_handles_multiple_messages_unprefixed_and_truncation() {
        let m1 = wrap_protocol_message(MSG_GENERIC, None);
        let m2 = wrap_protocol_message(MSG_WAKE_DEVICE, None);
        let framed = frame_mrp_messages(&[m1.clone(), m2.clone()]);
        let unframed = unframe_mrp_messages(&framed).unwrap();
        assert_eq!(unframed, vec![m1.as_slice(), m2.as_slice()]);

        // Unprefixed ProtocolMessage starts directly with field 1 varint tag 0x08.
        assert_eq!(m1[0], 0x08);
        assert_eq!(unframe_mrp_messages(&m1).unwrap(), vec![m1.as_slice()]);

        // Truncated frame returns typed TruncatedFrame error.
        let err = unframe_mrp_messages(&[0x05, 0x01, 0x02]).unwrap_err();
        assert_eq!(
            err,
            Error::TruncatedFrame {
                expected: 5,
                actual: 2
            }
        );
    }

    #[test]
    fn parse_fields_reports_wire_errors() {
        // Wire type 3 (deprecated start group) on field 1 -> tag = (1 << 3) | 3 = 11.
        assert_eq!(
            parse_fields(&[11]).err(),
            Some(Error::InvalidWireType {
                field: 1,
                wire_type: 3
            })
        );

        // Truncated fixed32 on field 1 -> tag = (1 << 3) | 5 = 13.
        assert_eq!(
            parse_fields(&[13, 1, 2]).err(),
            Some(Error::TruncatedFixed32)
        );

        // Truncated fixed64 on field 1 -> tag = (1 << 3) | 1 = 9.
        assert_eq!(
            parse_fields(&[9, 1, 2, 3]).err(),
            Some(Error::TruncatedFixed64)
        );

        // Truncated length-delimited field 2 -> tag = (2 << 3) | 2 = 18.
        assert_eq!(
            parse_fields(&[18, 4, 0xAA]).err(),
            Some(Error::TruncatedField {
                field: 2,
                expected: 4,
                actual: 1
            })
        );
    }
}
