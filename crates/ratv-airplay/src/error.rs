//! Error types for AirPlay 2 pairing, RTSP control, and tunneled MRP sessions.

/// Errors returned by [`crate::AirPlayPairing`] and [`crate::AirPlayMrpClient`].
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Underlying TCP/network I/O error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// HAP pairing, TLV8, or ChaCha20-Poly1305 encryption error.
    #[error(transparent)]
    Hap(#[from] ratv_hap::Error),
    /// MRP protobuf encoding or decoding error.
    #[error(transparent)]
    Mrp(#[from] ratv_mrp::Error),
    /// Binary plist encoding or decoding error.
    #[error("AirPlay binary plist error: {0}")]
    Plist(#[from] plist::Error),
    /// Peer returned a non-200 HTTP or RTSP status code.
    #[error("AirPlay {method} {uri} failed with status {status}")]
    HttpStatus {
        /// HTTP or RTSP method (e.g. `"POST"`, `"SETUP"`).
        method: String,
        /// Request URI.
        uri: String,
        /// Numeric status code returned by the device.
        status: u16,
    },
    /// Malformed HTTP/RTSP/DataStream frame or missing required response field.
    #[error("AirPlay protocol error: {0}")]
    Protocol(String),
    /// Caller supplied an invalid argument (e.g. non-finite seek interval).
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// Background AirPlay/MRP session has closed.
    #[error("AirPlay MRP session closed")]
    SessionClosed,
    /// Timed out waiting for a tunneled MRP response.
    #[error("timed out waiting for AirPlay MRP response")]
    Timeout,
}

/// Convenience result alias for AirPlay 2 operations.
pub type Result<T> = std::result::Result<T, Error>;
