//! CLI error type and its mapping to documented process exit codes.

use std::io;

use ratv::{airplay, companion, discovery};

/// A failure that ends a `ratv` invocation, carrying its exit code category.
#[derive(Debug, Clone, thiserror::Error)]
pub enum CliError {
    /// Unexpected or internal failure (exit code 1).
    #[error("{0}")]
    Other(String),
    /// Invalid usage, or an unknown or ambiguous device (exit code 2).
    #[error("{0}")]
    Usage(String),
    /// The device was not found on the network (exit code 3).
    #[error("{0}")]
    NotFound(String),
    /// Credentials are missing, invalid, or were rejected (exit code 4).
    #[error("{0}")]
    NotPaired(String),
    /// Connecting failed, timed out, or the connection dropped (exit code 5).
    #[error("{0}")]
    Connection(String),
    /// The Apple TV rejected the command or sent something unexpected (exit code 6).
    #[error("{0}")]
    Remote(String),
    /// The device is not in a state where the command can run (exit code 7).
    #[error("{0}")]
    Precondition(String),
    /// Stdout was closed by the reader (e.g. `| head`); exits 0 silently.
    #[error("broken pipe")]
    BrokenPipe,
    /// Failures were already reported; exit with this code.
    #[error("exit code {0}")]
    Exit(u8),
}

/// Convenience result alias for CLI operations.
pub type Result<T, E = CliError> = std::result::Result<T, E>;

impl CliError {
    /// Process exit code for this error. See `ratv --help` for the table.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::BrokenPipe => 0,
            Self::Other(_) => 1,
            Self::Usage(_) => 2,
            Self::NotFound(_) => 3,
            Self::NotPaired(_) => 4,
            Self::Connection(_) => 5,
            Self::Remote(_) => 6,
            Self::Precondition(_) => 7,
            Self::Exit(code) => *code,
        }
    }

    /// Classify an error raised while connecting: a failed pair-verify means
    /// the stored credentials are no longer accepted.
    pub fn from_connect_companion(err: companion::Error) -> Self {
        match err {
            companion::Error::Hap(e) => Self::NotPaired(format!(
                "Companion pair-verify failed ({e}); run `ratv pair --protocol companion`"
            )),
            other => other.into(),
        }
    }

    /// Like [`CliError::from_connect_companion`], for AirPlay.
    pub fn from_connect_airplay(err: airplay::Error) -> Self {
        match err {
            airplay::Error::Hap(e) => Self::NotPaired(format!(
                "AirPlay pair-verify failed ({e}); run `ratv pair --protocol airplay`"
            )),
            airplay::Error::HttpStatus { uri, status, .. } if uri.starts_with("/pair-verify") => {
                Self::NotPaired(format!(
                    "AirPlay pair-verify was rejected (status {status}); run `ratv pair --protocol airplay`"
                ))
            }
            other => other.into(),
        }
    }

    /// Prefix a connection failure's message with what was being attempted.
    pub fn context(self, what: &str) -> Self {
        match self {
            Self::Connection(m) => Self::Connection(format!("{what}: {m}")),
            other => other,
        }
    }
}

impl From<io::Error> for CliError {
    fn from(err: io::Error) -> Self {
        if err.kind() == io::ErrorKind::BrokenPipe {
            Self::BrokenPipe
        } else {
            Self::Other(err.to_string())
        }
    }
}

impl From<companion::Error> for CliError {
    fn from(err: companion::Error) -> Self {
        use companion::Error as E;
        let msg = err.to_string();
        match err {
            E::Io(_) | E::Timeout(_) | E::Closed(_) => Self::Connection(msg),
            E::InvalidArgument(_) => Self::Usage(msg),
            E::Opack(_) | E::Hap(_) | E::Plist(_) | E::Protocol(_) | E::RemoteError { .. } => {
                Self::Remote(msg)
            }
            E::Rti(_) => Self::Remote(msg),
        }
    }
}

impl From<airplay::Error> for CliError {
    fn from(err: airplay::Error) -> Self {
        use airplay::Error as E;
        let msg = err.to_string();
        match err {
            E::Io(_) | E::SessionClosed | E::Timeout => Self::Connection(msg),
            E::InvalidArgument(_) => Self::Usage(msg),
            E::Hap(_) | E::Mrp(_) | E::Plist(_) | E::HttpStatus { .. } | E::Protocol(_) => {
                Self::Remote(msg)
            }
        }
    }
}

impl From<discovery::DiscoveryError> for CliError {
    fn from(err: discovery::DiscoveryError) -> Self {
        Self::Connection(format!("mDNS discovery failed: {err}"))
    }
}

impl From<ratv::hap::Error> for CliError {
    fn from(err: ratv::hap::Error) -> Self {
        Self::NotPaired(format!("invalid credentials: {err}"))
    }
}
