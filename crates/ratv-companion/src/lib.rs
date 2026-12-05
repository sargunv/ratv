//! Pure-Rust Apple TV Companion Link (`_companion-link._tcp`) and Remote Text Input (RTI) client.
//!
//! Implements the full tvOS 17–26+ Companion Link stack:
//!
//! - [`CompanionPairing`]: Interactive HAP Pair-Setup (4-digit PIN displayed on Apple TV).
//! - [`CompanionClient`]: Authenticated HAP Pair-Verify session over ChaCha20-Poly1305
//!   encrypted OPACK framing (`12-byte` counter nonces), supporting remote HID buttons,
//!   touchpad/swipe gestures, Remote Text Input (RTI) keyboard sessions, Siri push-to-talk
//!   Opus audio streaming, media/volume/caption controls, power/attention state, Up Next
//!   queue management, user profiles, Siri Remote info / Find My, and app listing/launching.
//! - [`frame`]: Low-level 4-byte-header OPACK framing with optional ChaCha20-Poly1305 AEAD.
//! - [`rti`]: `NSKeyedArchiver` / `RTIKeyedArchiver` codec for Apple Remote Text Input.

mod client;
mod decoders;
mod error;
pub mod frame;
mod pairing;
pub mod rti;
mod types;

pub use client::CompanionClient;
pub use decoders::{decode_companion_now_playing, decode_siri_remote_info};
pub use error::{Error, Result};
pub use frame::FrameType;
pub use pairing::CompanionPairing;
pub use rti::TextInputSession;
pub use types::{
    AppInfo, CaptionSetting, CompanionEvent, CompanionNowPlaying, MediaControlCommand,
    MediaControlFlags, PowerState, RemoteButton, SiriRemoteInfo, SupportedActions, TouchAction,
    UpNextItem, UpNextPage, UserAccount,
};
