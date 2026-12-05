//! MRP outbound command and handshake message encoders.

use uuid::Uuid;

use crate::error::{Error, Result};
use crate::wire::{
    EXT_CLIENT_UPDATES_CONFIG, EXT_DEVICE_INFO, EXT_GET_VOLUME, EXT_PLAYBACK_QUEUE_REQUEST,
    EXT_SEND_COMMAND, EXT_SET_CONNECTION_STATE, EXT_SET_VOLUME, MSG_CLIENT_UPDATES_CONFIG,
    MSG_DEVICE_INFO, MSG_GENERIC, MSG_GET_KEYBOARD_SESSION, MSG_GET_VOLUME,
    MSG_PLAYBACK_QUEUE_REQUEST, MSG_SEND_COMMAND, MSG_SET_CONNECTION_STATE, MSG_SET_VOLUME,
    MSG_WAKE_DEVICE, wrap_protocol_message, wrap_protocol_message_with_id, write_bool_field,
    write_bytes_field, write_f32_field, write_f64_field, write_str_field, write_u64_field,
};

/// High-level MRP playback command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MrpCommand {
    /// Start or resume media playback.
    Play,
    /// Pause media playback.
    Pause,
    /// Toggle between play and pause.
    TogglePlayPause,
    /// Stop media playback.
    Stop,
    /// Advance to the next track or chapter.
    NextTrack,
    /// Return to the previous track or chapter.
    PreviousTrack,
    /// Skip forward by the given number of seconds.
    SkipForward(f32),
    /// Skip backward by the given number of seconds.
    SkipBackward(f32),
    /// Seek to an absolute playback position in seconds.
    SeekToPosition(f64),
}

/// Encode `DEVICE_INFO_MESSAGE` (first message required on MRP startup).
pub fn encode_device_info(client_name: &str, unique_id: &str) -> Vec<u8> {
    let mut inner = Vec::with_capacity(160);
    write_str_field(&mut inner, 1, unique_id);
    write_str_field(&mut inner, 2, client_name);
    write_str_field(&mut inner, 3, "iPhone");
    write_str_field(&mut inner, 4, "21A329");
    write_str_field(&mut inner, 5, "com.apple.TVRemote");
    write_str_field(&mut inner, 6, "344.28");
    write_u64_field(&mut inner, 7, 1); // protocolVersion
    write_u64_field(&mut inner, 8, 108); // lastSupportedMessageType
    write_bool_field(&mut inner, 9, true); // supportsSystemPairing
    write_bool_field(&mut inner, 10, true); // allowsPairing
    write_str_field(&mut inner, 12, "com.apple.TVMusic");
    write_bool_field(&mut inner, 13, true); // supportsACL
    write_bool_field(&mut inner, 14, true); // supportsSharedQueue
    write_bool_field(&mut inner, 15, true); // supportsExtendedMotion
    write_u64_field(&mut inner, 17, 2); // sharedQueueVersion
    write_u64_field(&mut inner, 21, 1); // DeviceClass::iPhone
    write_u64_field(&mut inner, 22, 1); // logicalDeviceCount
    let id = Uuid::new_v4().to_string().to_uppercase();
    wrap_protocol_message_with_id(MSG_DEVICE_INFO, Some(&id), Some((EXT_DEVICE_INFO, &inner)))
}

/// Encode `SET_CONNECTION_STATE_MESSAGE` (`Connected = 2`).
pub fn encode_set_connection_state() -> Vec<u8> {
    let mut inner = Vec::new();
    write_u64_field(&mut inner, 1, 2); // Connected
    wrap_protocol_message(
        MSG_SET_CONNECTION_STATE,
        Some((EXT_SET_CONNECTION_STATE, &inner)),
    )
}

/// Encode `CLIENT_UPDATES_CONFIG_MESSAGE` subscribing to artwork, Now Playing,
/// volume, keyboard, and output device updates.
pub fn encode_client_updates_config() -> Vec<u8> {
    encode_client_updates_config_with(true)
}

/// Encode `CLIENT_UPDATES_CONFIG_MESSAGE` with an explicit artwork subscription toggle.
pub fn encode_client_updates_config_with(artwork_updates: bool) -> Vec<u8> {
    let mut inner = Vec::new();
    write_bool_field(&mut inner, 1, artwork_updates); // artworkUpdates
    write_bool_field(&mut inner, 2, true); // nowPlayingUpdates
    write_bool_field(&mut inner, 3, true); // volumeUpdates
    write_bool_field(&mut inner, 4, true); // keyboardUpdates
    write_bool_field(&mut inner, 5, true); // outputDeviceUpdates
    wrap_protocol_message(
        MSG_CLIENT_UPDATES_CONFIG,
        Some((EXT_CLIENT_UPDATES_CONFIG, &inner)),
    )
}

/// Encode `PLAYBACK_QUEUE_REQUEST_MESSAGE` (type 32, ext 37) to request cover
/// artwork and metadata for the active queue item at `location`.
///
/// Returns `(request_identifier, wire_bytes)`. Pass `-1.0` for `width` or `height`
/// to preserve aspect ratio along that dimension.
pub fn encode_playback_queue_request(
    location: u32,
    width: f64,
    height: f64,
) -> Result<(String, Vec<u8>)> {
    if !width.is_finite() || !height.is_finite() {
        return Err(Error::NonFiniteDimensions { width, height });
    }
    let identifier = Uuid::new_v4().to_string().to_uppercase();
    let mut inner = Vec::new();
    write_u64_field(&mut inner, 1, u64::from(location)); // location
    write_u64_field(&mut inner, 2, 1); // length
    write_bool_field(&mut inner, 3, true); // includeMetadata
    write_f64_field(&mut inner, 4, width); // artworkWidth
    write_f64_field(&mut inner, 5, height); // artworkHeight
    write_bool_field(&mut inner, 13, true); // returnContentItemAssetsInUserCompletion
    let msg = wrap_protocol_message_with_id(
        MSG_PLAYBACK_QUEUE_REQUEST,
        Some(&identifier),
        Some((EXT_PLAYBACK_QUEUE_REQUEST, &inner)),
    );
    Ok((identifier, msg))
}

/// Encode `GET_VOLUME_MESSAGE` (type 49, ext 53) to query volume for an MRP output device.
pub fn encode_get_volume(output_device_uid: &str) -> Vec<u8> {
    let mut inner = Vec::new();
    if !output_device_uid.is_empty() {
        write_str_field(&mut inner, 1, output_device_uid);
    }
    let id = Uuid::new_v4().to_string().to_uppercase();
    wrap_protocol_message_with_id(MSG_GET_VOLUME, Some(&id), Some((EXT_GET_VOLUME, &inner)))
}

/// Encode `SET_VOLUME_MESSAGE` (type 51, ext 55) for an MRP output device.
///
/// Rejects non-finite volume values and clamps finite values to `0.0..=1.0`.
pub fn encode_set_volume(output_device_uid: &str, volume: f32) -> Result<Vec<u8>> {
    if !volume.is_finite() {
        return Err(Error::NonFiniteVolume(volume));
    }
    let clamped = volume.clamp(0.0, 1.0);
    let mut inner = Vec::new();
    write_f32_field(&mut inner, 1, clamped);
    write_str_field(&mut inner, 2, output_device_uid);
    Ok(wrap_protocol_message(
        MSG_SET_VOLUME,
        Some((EXT_SET_VOLUME, &inner)),
    ))
}

/// Encode `GET_KEYBOARD_SESSION_MESSAGE` (type 24).
pub fn encode_get_keyboard_session() -> Vec<u8> {
    wrap_protocol_message(MSG_GET_KEYBOARD_SESSION, None)
}

/// Encode `WAKE_DEVICE_MESSAGE` (type 41).
pub fn encode_wake_device() -> Vec<u8> {
    wrap_protocol_message(MSG_WAKE_DEVICE, None)
}

/// Encode a `GENERIC_MESSAGE` (type 42) keepalive heartbeat.
pub fn encode_heartbeat() -> Vec<u8> {
    wrap_protocol_message(MSG_GENERIC, None)
}

/// Encode `SEND_COMMAND_MESSAGE` (type 1, ext 6) for media playback control.
pub fn encode_send_command(cmd: MrpCommand) -> Vec<u8> {
    let mut inner = Vec::new();
    let mut opts = Vec::new();
    let code: u32 = match cmd {
        MrpCommand::Play => 1,
        MrpCommand::Pause => 2,
        MrpCommand::TogglePlayPause => 3,
        MrpCommand::Stop => 4,
        MrpCommand::NextTrack => 5,
        MrpCommand::PreviousTrack => 6,
        MrpCommand::SkipForward(secs) => {
            write_f32_field(&mut opts, 5, secs);
            18
        }
        MrpCommand::SkipBackward(secs) => {
            write_f32_field(&mut opts, 5, secs);
            19
        }
        MrpCommand::SeekToPosition(pos) => {
            write_f64_field(&mut opts, 9, pos);
            45
        }
    };
    write_u64_field(&mut inner, 1, u64::from(code));
    if !opts.is_empty() {
        write_bytes_field(&mut inner, 2, &opts);
    }
    wrap_protocol_message(MSG_SEND_COMMAND, Some((EXT_SEND_COMMAND, &inner)))
}

/// Encode `SEND_COMMAND_MESSAGE` with `SeekToPosition` for `position_secs`.
pub fn encode_set_playback_position(position_secs: f64) -> Vec<u8> {
    encode_send_command(MrpCommand::SeekToPosition(position_secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{WireVal, extract_message_identifier, parse_fields};

    #[test]
    fn encodes_seek_and_get_volume_messages() {
        let seek = encode_set_playback_position(42.5);
        let fields = parse_fields(&seek).unwrap();
        assert!(fields.iter().any(|(n, v)| {
            *n == 1 && matches!(v, WireVal::Varint(t) if *t == u64::from(MSG_SEND_COMMAND))
        }));

        let get_vol = encode_get_volume("UID-123");
        assert!(extract_message_identifier(&get_vol).is_some());
        let vol_fields = parse_fields(&get_vol).unwrap();
        assert!(vol_fields.iter().any(|(n, v)| {
            *n == 1 && matches!(v, WireVal::Varint(t) if *t == u64::from(MSG_GET_VOLUME))
        }));
    }
}
