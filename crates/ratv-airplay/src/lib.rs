//! Pure-Rust AirPlay 2 + Tunneled MRP client (`_airplay._tcp`, TCP port 7000).
//!
//! Implements HAP Pair-Setup (PIN), Pair-Verify, encrypted RTSP control
//! sessions, EventChannel responder, DataStreamChannel MRP tunnel, 2-second
//! `/feedback` keepalive, live `NowPlaying` / artwork / volume state watches,
//! and MRP playback commands.

pub mod error;

mod client;
mod pairing;
mod rtsp;

pub use client::AirPlayMrpClient;
pub use error::{Error, Result};
pub use pairing::AirPlayPairing;
pub use ratv_hap::HapCredentials;
pub use ratv_mrp::{
    Artwork, MrpCommand, MrpVolumeState, NowPlaying, PlaybackState, VolumeCapabilities,
};
