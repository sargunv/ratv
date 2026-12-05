//! Error types for Apple TV Companion Link and Remote Text Input (RTI).

/// Errors returned by Companion Link pairing, transport, commands, and RTI codecs.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Underlying TCP or I/O failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// OPACK decoding failure.
    #[error(transparent)]
    Opack(#[from] ratv_opack::Error),
    /// HAP TLV8, SRP-6a, Pair-Verify, or ChaCha20-Poly1305 error.
    #[error(transparent)]
    Hap(#[from] ratv_hap::Error),
    /// Binary plist (`NSKeyedArchiver` / `RTIKeyedArchiver`) error.
    #[error(transparent)]
    Plist(#[from] plist::Error),
    /// An operation timed out waiting for the Apple TV.
    #[error("Companion operation timed out: {0}")]
    Timeout(String),
    /// The Companion Link connection was closed or disconnected.
    #[error("Companion connection closed: {0}")]
    Closed(String),
    /// Unexpected frame, malformed response, or protocol violation.
    #[error("Companion protocol error: {0}")]
    Protocol(String),
    /// Apple TV returned an error response (`_em`, optional `_ec` / `_ed`).
    #[error("Companion remote error (code {code}, domain {domain:?}): {message}")]
    RemoteError {
        /// Numeric error code (`_ec`), or `0` when omitted.
        code: i64,
        /// Error domain (`_ed`), or empty when omitted.
        domain: String,
        /// Human-readable error message (`_em`).
        message: String,
    },
    /// Caller supplied an invalid argument (e.g. non-finite float, empty ID, bad UUID length).
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// Remote Text Input (RTI) session or archive error.
    #[error("RTI error: {0}")]
    Rti(String),
}

/// Convenience result alias for Companion Link operations.
pub type Result<T> = std::result::Result<T, Error>;
