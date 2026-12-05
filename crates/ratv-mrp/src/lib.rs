//! Zero-protoc Media Remote Protocol (MRP) Protobuf codec and [`NowPlayingTracker`]
//! (tunneled over AirPlay 2 on tvOS 15+).
//!
//! This crate is purely synchronous and transport-agnostic: it encodes outbound MRP
//! `ProtocolMessage` payloads, frames and unframes length-delimited message streams,
//! parses cover artwork, and maintains per-client Now Playing and volume state.
//!
//! # Example
//!
//! ```
//! use ratv_mrp::{
//!     MrpCommand, encode_send_command, frame_mrp_messages, unframe_mrp_messages,
//! };
//!
//! let msg = encode_send_command(MrpCommand::TogglePlayPause);
//! let framed = frame_mrp_messages(&[msg.clone()]);
//! let unframed = unframe_mrp_messages(&framed).unwrap();
//! assert_eq!(unframed, vec![msg.as_slice()]);
//! ```

pub mod commands;
pub mod error;
pub mod state;
pub mod tracker;
pub mod wire;

pub use commands::{
    MrpCommand, encode_client_updates_config, encode_client_updates_config_with,
    encode_device_info, encode_get_keyboard_session, encode_get_volume, encode_heartbeat,
    encode_playback_queue_request, encode_send_command, encode_set_connection_state,
    encode_set_playback_position, encode_set_volume, encode_wake_device,
};
pub use error::{Error, Result};
pub use state::{
    APPLE_COCOA_EPOCH_OFFSET, Artwork, MrpVolumeState, NowPlaying, PlaybackState, TrackerUpdate,
    VolumeCapabilities, parse_artwork_from_message,
};
pub use tracker::NowPlayingTracker;
pub use wire::{
    MSG_CLIENT_UPDATES_CONFIG, MSG_DEVICE_INFO, MSG_DEVICE_INFO_UPDATE, MSG_GENERIC,
    MSG_GET_KEYBOARD_SESSION, MSG_GET_VOLUME, MSG_GET_VOLUME_RESULT, MSG_PLAYBACK_QUEUE_REQUEST,
    MSG_REMOVE_CLIENT, MSG_REMOVE_PLAYER, MSG_SEND_COMMAND, MSG_SET_CONNECTION_STATE,
    MSG_SET_NOW_PLAYING_CLIENT, MSG_SET_NOW_PLAYING_PLAYER, MSG_SET_STATE, MSG_SET_VOLUME,
    MSG_UPDATE_CLIENT, MSG_UPDATE_CONTENT_ITEM, MSG_UPDATE_CONTENT_ITEM_ARTWORK,
    MSG_VOLUME_CONTROL_AVAILABILITY, MSG_VOLUME_CONTROL_CAPABILITIES_DID_CHANGE,
    MSG_VOLUME_DID_CHANGE, MSG_WAKE_DEVICE, extract_message_identifier, frame_mrp_messages,
    read_varint, unframe_mrp_messages, write_varint,
};
