//! MRP Now Playing, artwork, and volume state types and parsers.

use serde::{Deserialize, Serialize};

use crate::wire::{
    EXT_SET_STATE, EXT_UPDATE_CONTENT_ITEM_ARTWORK, MSG_SET_STATE, MSG_UPDATE_CONTENT_ITEM_ARTWORK,
    WireVal, parse_fields,
};

/// Offset in seconds between Unix epoch (1970-01-01) and Apple Cocoa / CFAbsoluteTime epoch (2001-01-01).
pub const APPLE_COCOA_EPOCH_OFFSET: f64 = 978_307_200.0;

/// Playback state reported by MRP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    /// No active playback or unknown state.
    #[default]
    Idle,
    /// Media is actively playing.
    Playing,
    /// Media is paused.
    Paused,
    /// Media playback has stopped or been interrupted.
    Stopped,
    /// Player is seeking through media.
    Seeking,
}

impl PlaybackState {
    pub(crate) fn from_mrp_enum(v: u64) -> Self {
        match v {
            1 => Self::Playing,
            2 => Self::Paused,
            3 | 4 => Self::Stopped,
            5 => Self::Seeking,
            _ => Self::Idle,
        }
    }
}

/// Live Now Playing snapshot synthesized from MRP state messages.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NowPlaying {
    /// Current playback state.
    pub state: PlaybackState,
    /// Title of the currently playing item.
    pub title: Option<String>,
    /// Artist or creator name.
    pub artist: Option<String>,
    /// Album name.
    pub album: Option<String>,
    /// Bundle identifier of the active Now Playing app (e.g. `"com.apple.TVWatchList"`).
    pub app_id: Option<String>,
    /// Human-readable display name of the active Now Playing app.
    pub app_name: Option<String>,
    /// Total duration of the current item in seconds.
    pub duration_secs: Option<f64>,
    /// Last reported playback position in seconds.
    pub elapsed_secs: Option<f64>,
    /// Playback speed reported by `ContentItemMetadata.playbackRate` (e.g. `1.0` playing, `0.0` paused).
    pub playback_rate: Option<f32>,
    /// Reference Unix epoch timestamp (seconds) corresponding to `elapsed_secs`,
    /// converted from Apple's Cocoa/CFAbsoluteTime epoch (`elapsedTimeTimestamp + 978_307_200`).
    pub elapsed_timestamp: Option<f64>,
    /// Whether tvOS indicates artwork is available for the current item.
    pub artwork_available: bool,
    /// Stable artwork / content identifier useful for caching fetched artwork.
    pub artwork_id: Option<String>,
    /// MIME type of artwork bytes (e.g. `"image/jpeg"` or `"image/png"`).
    pub artwork_mime_type: Option<String>,
    /// Optional remote artwork URL reported by the player.
    pub artwork_url: Option<String>,
    /// TV series name, if applicable.
    pub series_name: Option<String>,
    /// TV season number, if applicable.
    pub season_number: Option<u32>,
    /// TV episode number, if applicable.
    pub episode_number: Option<u32>,
}

impl NowPlaying {
    /// Estimate the live scrubber position in seconds at `now_unix_secs` using
    /// `elapsed_secs`, `elapsed_timestamp`, and `playback_rate`.
    pub fn estimated_elapsed_secs(&self, now_unix_secs: f64) -> Option<f64> {
        if !now_unix_secs.is_finite() {
            return None;
        }
        let base = match (self.elapsed_secs, self.elapsed_timestamp) {
            (Some(e), _) => e,
            (None, Some(_)) => 0.0,
            (None, None) => return None,
        };
        let mut pos = base;
        if let (PlaybackState::Playing, Some(ts)) = (self.state, self.elapsed_timestamp) {
            let rate = f64::from(self.playback_rate.unwrap_or(1.0));
            if rate.is_finite() && rate != 0.0 {
                pos += (now_unix_secs - ts) * rate;
            }
        }
        if !pos.is_finite() {
            return None;
        }
        let mut clamped = pos.max(0.0);
        if let Some(dur) = self.duration_secs.filter(|d| d.is_finite() && *d > 0.0) {
            clamped = clamped.min(dur);
        }
        Some(clamped)
    }
}

/// Cover artwork bytes and dimensions fetched or pushed over MRP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artwork {
    /// Raw encoded image bytes (typically JPEG or PNG).
    pub data: Vec<u8>,
    /// Image MIME type (e.g. `"image/jpeg"` or `"image/png"`), if reported.
    pub mime_type: Option<String>,
    /// Artwork width in pixels, if reported.
    pub width: Option<u32>,
    /// Artwork height in pixels, if reported.
    pub height: Option<u32>,
}

/// Volume control capability flags reported by MRP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeCapabilities {
    /// Volume control is not supported.
    #[default]
    None,
    /// Relative step up/down volume control is supported.
    Relative,
    /// Absolute (`0.0..=1.0`) volume control is supported.
    Absolute,
    /// Both relative and absolute volume control are supported.
    Both,
}

impl VolumeCapabilities {
    pub(crate) fn from_mrp_enum(v: u64) -> Self {
        match v {
            1 => Self::Relative,
            2 => Self::Absolute,
            3 => Self::Both,
            _ => Self::None,
        }
    }

    /// Returns `true` if absolute (`0.0..=1.0`) volume control is supported.
    pub fn supports_absolute(self) -> bool {
        matches!(self, Self::Absolute | Self::Both)
    }

    /// Returns `true` if relative step volume control is supported.
    pub fn supports_relative(self) -> bool {
        matches!(self, Self::Relative | Self::Both)
    }
}

/// Volume availability and level reported over tunneled MRP.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MrpVolumeState {
    /// Whether volume control is currently reported as available.
    pub available: bool,
    /// Supported volume control capability flags.
    pub capabilities: VolumeCapabilities,
    /// Current volume level (`0.0..=1.0`), when absolute volume is reported.
    pub volume: Option<f32>,
    /// Target output device UID (`clusterID` or `deviceUID`) for `SetVolumeMessage`.
    pub output_device_uid: Option<String>,
}

/// Summary of state changes produced by [`crate::NowPlayingTracker::apply_message_detailed`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackerUpdate {
    /// `true` if the active [`NowPlaying`] snapshot changed.
    pub now_playing_changed: bool,
    /// `true` if the active [`Artwork`] changed.
    pub artwork_changed: bool,
    /// `true` if [`MrpVolumeState`] changed.
    pub volume_changed: bool,
}

// ---------------------------------------------------------------------------
// Internal Protobuf sub-message parsers
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub(crate) struct ParsedClient {
    pub(crate) bundle_id: Option<String>,
    pub(crate) display_name: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ParsedMetadata {
    pub(crate) title: Option<String>,
    pub(crate) artist: Option<String>,
    pub(crate) album: Option<String>,
    pub(crate) duration: Option<f64>,
    pub(crate) elapsed: Option<f64>,
    pub(crate) playback_rate: Option<f32>,
    pub(crate) elapsed_timestamp: Option<f64>,
    pub(crate) artwork_available: Option<bool>,
    pub(crate) artwork_mime_type: Option<String>,
    pub(crate) artwork_url: Option<String>,
    pub(crate) artwork_identifier: Option<String>,
    pub(crate) content_identifier: Option<String>,
    pub(crate) artwork_width: Option<u32>,
    pub(crate) artwork_height: Option<u32>,
    pub(crate) series_name: Option<String>,
    pub(crate) season_number: Option<u32>,
    pub(crate) episode_number: Option<u32>,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ParsedContentItem {
    pub(crate) identifier: Option<String>,
    pub(crate) metadata: Option<ParsedMetadata>,
    pub(crate) artwork_data: Option<Vec<u8>>,
    pub(crate) artwork_width: Option<u32>,
    pub(crate) artwork_height: Option<u32>,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ParsedPlaybackQueue {
    pub(crate) location: u32,
    pub(crate) active_item: Option<ParsedContentItem>,
}

pub(crate) fn parse_client(data: &[u8]) -> ParsedClient {
    let mut out = ParsedClient::default();
    if let Ok(fields) = parse_fields(data) {
        for (num, val) in fields {
            if let WireVal::Bytes(b) = val {
                let s = String::from_utf8_lossy(b).into_owned();
                match num {
                    2 if !s.is_empty() => out.bundle_id = Some(s),
                    7 if !s.is_empty() => out.display_name = Some(s),
                    _ => {}
                }
            }
        }
    }
    out
}

pub(crate) fn parse_player_path(data: &[u8]) -> (ParsedClient, Option<String>) {
    let mut client = ParsedClient::default();
    let mut player_id = None;
    if let Ok(fields) = parse_fields(data) {
        for (num, val) in fields {
            if let WireVal::Bytes(b) = val {
                match num {
                    2 => client = parse_client(b),
                    3 => {
                        if let Ok(pfields) = parse_fields(b) {
                            for (pnum, pval) in pfields {
                                if let (1, WireVal::Bytes(pb)) = (pnum, pval) {
                                    player_id = Some(String::from_utf8_lossy(pb).into_owned());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    (client, player_id)
}

pub(crate) fn parse_content_item_metadata(data: &[u8]) -> ParsedMetadata {
    let mut meta = ParsedMetadata::default();
    if let Ok(fields) = parse_fields(data) {
        for (num, val) in fields {
            match (num, val) {
                (1, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.title = Some(s);
                    }
                }
                (6, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.album = Some(s);
                    }
                }
                (7, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.artist = Some(s);
                    }
                }
                (8, WireVal::Bytes(b)) if meta.artist.is_none() => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.artist = Some(s);
                    }
                }
                (10, WireVal::Varint(v)) => {
                    if let Ok(n) = u32::try_from(v) {
                        meta.season_number = Some(n);
                    }
                }
                (11, WireVal::Varint(v)) => {
                    if let Ok(n) = u32::try_from(v) {
                        meta.episode_number = Some(n);
                    }
                }
                (14, WireVal::Fixed64(b)) => {
                    let v = f64::from_le_bytes(b);
                    if v.is_finite() && v > 0.0 {
                        meta.duration = Some(v);
                    }
                }
                (19, WireVal::Varint(v)) => {
                    meta.artwork_available = Some(v != 0);
                }
                (31, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.artwork_mime_type = Some(s);
                    }
                }
                (35, WireVal::Fixed64(b)) => {
                    let v = f64::from_le_bytes(b);
                    if v.is_finite() && v >= 0.0 {
                        meta.elapsed = Some(v);
                    }
                }
                (39, WireVal::Fixed32(b)) => {
                    let v = f32::from_le_bytes(b);
                    if v.is_finite() {
                        meta.playback_rate = Some(v);
                    }
                }
                (44, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.content_identifier = Some(s);
                    }
                }
                (63, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.series_name = Some(s);
                    }
                }
                (70, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.artwork_url = Some(s);
                    }
                }
                (74, WireVal::Fixed64(b)) => {
                    let cocoa = f64::from_le_bytes(b);
                    if cocoa.is_finite() && cocoa != 0.0 {
                        meta.elapsed_timestamp = Some(cocoa + APPLE_COCOA_EPOCH_OFFSET);
                    }
                }
                (77, WireVal::Varint(v)) => {
                    if let Some(n) = u32::try_from(v).ok().filter(|&n| n > 0) {
                        meta.artwork_width = Some(n);
                    }
                }
                (78, WireVal::Varint(v)) => {
                    if let Some(n) = u32::try_from(v).ok().filter(|&n| n > 0) {
                        meta.artwork_height = Some(n);
                    }
                }
                (80, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        meta.artwork_identifier = Some(s);
                    }
                }
                _ => {}
            }
        }
    }
    meta
}

pub(crate) fn parse_content_item(item_bytes: &[u8]) -> ParsedContentItem {
    let mut item = ParsedContentItem::default();
    if let Ok(ifields) = parse_fields(item_bytes) {
        for (inum, ival) in ifields {
            match (inum, ival) {
                (1, WireVal::Bytes(b)) => {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        item.identifier = Some(s);
                    }
                }
                (2, WireVal::Bytes(mbytes)) => {
                    item.metadata = Some(parse_content_item_metadata(mbytes));
                }
                (3, WireVal::Bytes(ab)) if !ab.is_empty() => {
                    item.artwork_data = Some(ab.to_vec());
                }
                (13, WireVal::Varint(v)) => {
                    if let Some(n) = u32::try_from(v).ok().filter(|&n| n > 0) {
                        item.artwork_width = Some(n);
                    }
                }
                (14, WireVal::Varint(v)) => {
                    if let Some(n) = u32::try_from(v).ok().filter(|&n| n > 0) {
                        item.artwork_height = Some(n);
                    }
                }
                _ => {}
            }
        }
    }
    item
}

pub(crate) fn parse_playback_queue(queue_bytes: &[u8]) -> Option<ParsedPlaybackQueue> {
    let fields = parse_fields(queue_bytes).ok()?;
    let mut location = 0u32;
    let mut items = Vec::new();
    for (num, val) in fields {
        match (num, val) {
            (1, WireVal::Varint(v)) => {
                location = u32::try_from(v).unwrap_or(0);
            }
            (2, WireVal::Bytes(item_bytes)) => {
                items.push(parse_content_item(item_bytes));
            }
            _ => {}
        }
    }
    let idx = usize::try_from(location).unwrap_or(0);
    let active_item = items.get(idx).cloned().or_else(|| items.into_iter().next());
    Some(ParsedPlaybackQueue {
        location,
        active_item,
    })
}

pub(crate) fn parse_volume_availability(data: &[u8]) -> (Option<bool>, Option<VolumeCapabilities>) {
    let mut available = None;
    let mut capabilities = None;
    if let Ok(fields) = parse_fields(data) {
        for (num, val) in fields {
            match (num, val) {
                (1, WireVal::Varint(v)) => available = Some(v != 0),
                (2, WireVal::Varint(v)) => {
                    capabilities = Some(VolumeCapabilities::from_mrp_enum(v));
                }
                _ => {}
            }
        }
    }
    (available, capabilities)
}

fn artwork_from_content_item(item: ParsedContentItem) -> Option<Artwork> {
    let data = item.artwork_data?;
    let mime_type = item
        .metadata
        .as_ref()
        .and_then(|m| m.artwork_mime_type.clone());
    let width = item
        .artwork_width
        .or_else(|| item.metadata.as_ref().and_then(|m| m.artwork_width));
    let height = item
        .artwork_height
        .or_else(|| item.metadata.as_ref().and_then(|m| m.artwork_height));
    Some(Artwork {
        data,
        mime_type,
        width,
        height,
    })
}

/// Extract cover [`Artwork`] from an MRP `SET_STATE_MESSAGE` (such as a response
/// to `PLAYBACK_QUEUE_REQUEST_MESSAGE`) or `UPDATE_CONTENT_ITEM_ARTWORK_MESSAGE`.
pub fn parse_artwork_from_message(msg_bytes: &[u8]) -> Option<Artwork> {
    let fields = parse_fields(msg_bytes).ok()?;
    let mut msg_type = 0u32;
    for (num, val) in &fields {
        if let (1, WireVal::Varint(v)) = (*num, val) {
            msg_type = *v as u32;
        }
    }

    match msg_type {
        MSG_SET_STATE => {
            for (num, val) in &fields {
                if *num != EXT_SET_STATE {
                    continue;
                }
                let WireVal::Bytes(ext) = val else {
                    continue;
                };
                let Ok(ef) = parse_fields(ext) else {
                    continue;
                };
                for (sf, sval) in ef {
                    if sf != 3 {
                        continue;
                    }
                    let WireVal::Bytes(qb) = sval else {
                        continue;
                    };
                    if let Some(art) = parse_playback_queue(qb)
                        .and_then(|queue| queue.active_item)
                        .and_then(artwork_from_content_item)
                    {
                        return Some(art);
                    }
                }
            }
            None
        }
        MSG_UPDATE_CONTENT_ITEM_ARTWORK => {
            for (num, val) in &fields {
                if *num != EXT_UPDATE_CONTENT_ITEM_ARTWORK {
                    continue;
                }
                let WireVal::Bytes(ext) = val else {
                    continue;
                };
                let Ok(ef) = parse_fields(ext) else {
                    continue;
                };
                for (sf, sval) in ef {
                    if sf != 1 {
                        continue;
                    }
                    let WireVal::Bytes(ib) = sval else {
                        continue;
                    };
                    if let Some(art) = artwork_from_content_item(parse_content_item(ib)) {
                        return Some(art);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimated_elapsed_secs_respects_state_rate_and_bounds() {
        let mut np = NowPlaying {
            state: PlaybackState::Playing,
            duration_secs: Some(100.0),
            elapsed_secs: Some(40.0),
            playback_rate: Some(1.0),
            elapsed_timestamp: Some(1_700_000_000.0),
            ..Default::default()
        };
        assert_eq!(np.estimated_elapsed_secs(1_700_000_010.0), Some(50.0));
        assert_eq!(np.estimated_elapsed_secs(1_700_000_500.0), Some(100.0));
        assert_eq!(np.estimated_elapsed_secs(f64::NAN), None);

        np.state = PlaybackState::Paused;
        assert_eq!(np.estimated_elapsed_secs(1_700_000_050.0), Some(40.0));
    }
}
