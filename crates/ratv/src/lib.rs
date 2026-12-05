//! Pure-Rust Apple TV client library supporting modern tvOS (tvOS 15–26+).
//!
//! `ratv` is the umbrella crate re-exporting the modular protocol crates in this
//! workspace behind Cargo feature flags (`companion`, `airplay`, `discovery`,
//! all enabled by default):
//!
//! - [`opack`] (`ratv-opack`): Apple OPACK binary object encoder/decoder with
//!   back-reference tables.
//! - [`hap`] (`ratv-hap`): HomeKit Accessory Protocol TLV8 codec, SRP-6a
//!   Pair-Setup, X25519/Ed25519 Pair-Verify, `pyatv`-compatible credentials,
//!   and ChaCha20-Poly1305 encrypted transport.
//! - [`companion`] (`ratv-companion`): Companion Link (`_companion-link._tcp`)
//!   HID buttons, touch/swipe, Siri audio streaming, RTI keyboard sessions,
//!   apps, Up Next, profiles, power state, and system controls.
//! - [`mrp`] (`ratv-mrp`): Zero-protoc Media Remote Protocol (MRP) Protobuf
//!   codec, command builders, artwork parser, and `NowPlayingTracker`.
//! - [`airplay`] (`ratv-airplay`): AirPlay 2 (`_airplay._tcp`) RTSP session,
//!   EventChannel, DataStreamChannel MRP tunnel, `/feedback` keepalive, live
//!   `NowPlaying`, artwork, volume, and playback commands.
//! - [`discovery`]: Zero-dependency mDNS discovery for `_companion-link._tcp`
//!   and `_airplay._tcp`.

#[cfg(feature = "discovery")]
pub mod discovery;

#[cfg(feature = "airplay")]
pub use ratv_airplay as airplay;
#[cfg(feature = "companion")]
pub use ratv_companion as companion;
#[cfg(any(feature = "companion", feature = "airplay"))]
pub use ratv_hap as hap;
#[cfg(feature = "airplay")]
pub use ratv_mrp as mrp;
#[cfg(feature = "companion")]
pub use ratv_opack as opack;

#[cfg(feature = "discovery")]
pub use discovery::{
    DiscoveredAtv, DiscoveryError, discover, discover_first, resolve_companion_port,
};
#[cfg(feature = "airplay")]
pub use ratv_airplay::{AirPlayMrpClient, AirPlayPairing};
#[cfg(feature = "companion")]
pub use ratv_companion::rti::{
    KeyboardType, KeyedArchive, ReturnKeyType, RtiPayload, TextInputSession, TextInputTraits,
};
#[cfg(feature = "companion")]
pub use ratv_companion::{
    AppInfo, CaptionSetting, CompanionClient, CompanionEvent, CompanionNowPlaying,
    CompanionPairing, MediaControlCommand, MediaControlFlags, PowerState, RemoteButton,
    SiriRemoteInfo, SupportedActions, TouchAction, UpNextItem, UpNextPage, UserAccount, rti,
};
#[cfg(any(feature = "companion", feature = "airplay"))]
pub use ratv_hap::HapCredentials;
#[cfg(feature = "airplay")]
pub use ratv_mrp::{
    Artwork, MrpCommand, MrpVolumeState, NowPlaying, PlaybackState, TrackerUpdate,
    VolumeCapabilities,
};
