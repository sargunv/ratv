//! Error types for the Media Remote Protocol (MRP) codec.

/// Result alias using [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned while encoding, decoding, or framing MRP messages.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// Unexpected end of input while decoding a Protobuf varint.
    #[error("truncated MRP varint")]
    TruncatedVarint,

    /// A Protobuf varint exceeded 64 bits.
    #[error("MRP varint overflow")]
    VarintOverflow,

    /// Fewer than 4 bytes remained while decoding a Protobuf `fixed32` field.
    #[error("truncated fixed32 in MRP protobuf")]
    TruncatedFixed32,

    /// Fewer than 8 bytes remained while decoding a Protobuf `fixed64` field.
    #[error("truncated fixed64 in MRP protobuf")]
    TruncatedFixed64,

    /// A length-delimited Protobuf field declared more bytes than remained.
    #[error(
        "truncated length-delimited field {field} in MRP protobuf (expected {expected}, got {actual})"
    )]
    TruncatedField {
        /// Protobuf field number.
        field: u32,
        /// Declared byte length of the field.
        expected: usize,
        /// Remaining bytes available in the input slice.
        actual: usize,
    },

    /// A length-delimited MRP message frame declared more bytes than remained.
    #[error("truncated MRP message frame (expected {expected}, got {actual})")]
    TruncatedFrame {
        /// Declared byte length of the frame.
        expected: usize,
        /// Remaining bytes available in the input slice.
        actual: usize,
    },

    /// A varint-encoded length did not fit in `usize`.
    #[error("MRP length {0} overflows usize")]
    LengthOverflow(u64),

    /// Encountered an unsupported Protobuf wire type.
    #[error("unsupported protobuf wire type {wire_type} on field {field}")]
    InvalidWireType {
        /// Protobuf field number.
        field: u32,
        /// Raw 3-bit Protobuf wire type tag.
        wire_type: u8,
    },

    /// Encountered invalid UTF-8 in a string field.
    #[error("invalid UTF-8 in MRP string field: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),

    /// Reached end of input unexpectedly.
    #[error("unexpected end of MRP input")]
    UnexpectedEof,

    /// Artwork dimensions passed to [`crate::encode_playback_queue_request`] were not finite.
    #[error("artwork dimensions must be finite (got {width}x{height})")]
    NonFiniteDimensions {
        /// Requested artwork width.
        width: f64,
        /// Requested artwork height.
        height: f64,
    },

    /// Volume level passed to [`crate::encode_set_volume`] was not finite.
    #[error("MRP volume must be finite (got {0})")]
    NonFiniteVolume(f32),
}
