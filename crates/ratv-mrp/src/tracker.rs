//! Stateful per-client MRP Now Playing, artwork, and volume tracker.

use std::collections::HashMap;

use crate::state::{
    Artwork, MrpVolumeState, NowPlaying, ParsedContentItem, PlaybackState, TrackerUpdate,
    parse_client, parse_content_item, parse_playback_queue, parse_player_path,
    parse_volume_availability,
};
use crate::wire::{
    EXT_DEVICE_INFO, EXT_GET_VOLUME_RESULT, EXT_REMOVE_CLIENT, EXT_REMOVE_PLAYER,
    EXT_SET_NOW_PLAYING_CLIENT, EXT_SET_NOW_PLAYING_PLAYER, EXT_SET_STATE, EXT_UPDATE_CLIENT,
    EXT_UPDATE_CONTENT_ITEM, EXT_UPDATE_CONTENT_ITEM_ARTWORK, EXT_VOLUME_CONTROL_AVAILABILITY,
    EXT_VOLUME_CONTROL_CAPABILITIES_DID_CHANGE, EXT_VOLUME_DID_CHANGE, MSG_DEVICE_INFO,
    MSG_DEVICE_INFO_UPDATE, MSG_GET_VOLUME_RESULT, MSG_REMOVE_CLIENT, MSG_REMOVE_PLAYER,
    MSG_SET_NOW_PLAYING_CLIENT, MSG_SET_NOW_PLAYING_PLAYER, MSG_SET_STATE, MSG_UPDATE_CLIENT,
    MSG_UPDATE_CONTENT_ITEM, MSG_UPDATE_CONTENT_ITEM_ARTWORK, MSG_VOLUME_CONTROL_AVAILABILITY,
    MSG_VOLUME_CONTROL_CAPABILITIES_DID_CHANGE, MSG_VOLUME_DID_CHANGE, WireVal, parse_fields,
};

#[derive(Debug, Default, Clone)]
struct ClientTrackState {
    now_playing: NowPlaying,
    queue_location: u32,
    artwork: Option<Artwork>,
}

fn clear_entry_media(entry: &mut ClientTrackState) {
    entry.now_playing.title = None;
    entry.now_playing.artist = None;
    entry.now_playing.album = None;
    entry.now_playing.duration_secs = None;
    entry.now_playing.elapsed_secs = None;
    entry.now_playing.playback_rate = None;
    entry.now_playing.elapsed_timestamp = None;
    entry.now_playing.artwork_available = false;
    entry.now_playing.artwork_id = None;
    entry.now_playing.artwork_mime_type = None;
    entry.now_playing.artwork_url = None;
    entry.now_playing.series_name = None;
    entry.now_playing.season_number = None;
    entry.now_playing.episode_number = None;
    entry.artwork = None;
}

fn apply_content_item(entry: &mut ClientTrackState, item: ParsedContentItem) {
    let prev_artwork_id = entry.now_playing.artwork_id.clone();
    let prev_title = entry.now_playing.title.clone();

    if let Some(m) = item.metadata {
        if m.title.is_some() {
            entry.now_playing.title = m.title;
        }
        if m.artist.is_some() {
            entry.now_playing.artist = m.artist;
        }
        if m.album.is_some() {
            entry.now_playing.album = m.album;
        }
        if m.duration.is_some() {
            entry.now_playing.duration_secs = m.duration;
        }
        if m.elapsed.is_some() {
            entry.now_playing.elapsed_secs = m.elapsed;
        }
        if m.playback_rate.is_some() {
            entry.now_playing.playback_rate = m.playback_rate;
        }
        if m.elapsed_timestamp.is_some() {
            entry.now_playing.elapsed_timestamp = m.elapsed_timestamp;
        }
        if let Some(avail) = m.artwork_available {
            entry.now_playing.artwork_available = avail;
        }
        if m.artwork_mime_type.is_some() {
            entry.now_playing.artwork_mime_type = m.artwork_mime_type;
        }
        if m.artwork_url.is_some() {
            entry.now_playing.artwork_url = m.artwork_url;
        }
        if m.series_name.is_some() {
            entry.now_playing.series_name = m.series_name;
        }
        if m.season_number.is_some() {
            entry.now_playing.season_number = m.season_number;
        }
        if m.episode_number.is_some() {
            entry.now_playing.episode_number = m.episode_number;
        }
        let next_art_id = m
            .artwork_identifier
            .or(m.content_identifier)
            .or(item.identifier);
        if next_art_id.is_some() {
            entry.now_playing.artwork_id = next_art_id;
        }
        if let Some(data) = item.artwork_data {
            entry.now_playing.artwork_available = true;
            entry.artwork = Some(Artwork {
                data,
                mime_type: entry.now_playing.artwork_mime_type.clone(),
                width: item.artwork_width.or(m.artwork_width),
                height: item.artwork_height.or(m.artwork_height),
            });
            return;
        }
    } else {
        if item.identifier.is_some() && entry.now_playing.artwork_id.is_none() {
            entry.now_playing.artwork_id = item.identifier;
        }
        if let Some(data) = item.artwork_data {
            entry.now_playing.artwork_available = true;
            entry.artwork = Some(Artwork {
                data,
                mime_type: entry.now_playing.artwork_mime_type.clone(),
                width: item.artwork_width,
                height: item.artwork_height,
            });
            return;
        }
    }

    // Clear stale artwork if the item changed without carrying new artwork bytes.
    let item_changed = (entry.now_playing.artwork_id != prev_artwork_id
        && entry.now_playing.artwork_id.is_some())
        || (entry.now_playing.title != prev_title && entry.now_playing.title.is_some());
    if item_changed {
        entry.artwork = None;
    }
}

/// Stateful MRP client/player tracker producing [`NowPlaying`], [`Artwork`], and
/// [`MrpVolumeState`] snapshots.
#[derive(Debug, Default, Clone)]
pub struct NowPlayingTracker {
    active_bundle: Option<String>,
    clients: HashMap<String, ClientTrackState>,
    volume: MrpVolumeState,
}

impl NowPlayingTracker {
    /// Create a new empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a raw MRP `ProtocolMessage` and return `true` if [`NowPlaying`] changed.
    pub fn apply_message(&mut self, msg_bytes: &[u8]) -> bool {
        self.apply_message_detailed(msg_bytes).now_playing_changed
    }

    /// Apply a raw MRP `ProtocolMessage` and report which tracked states changed.
    pub fn apply_message_detailed(&mut self, msg_bytes: &[u8]) -> TrackerUpdate {
        let Ok(fields) = parse_fields(msg_bytes) else {
            return TrackerUpdate::default();
        };
        let mut msg_type = 0u32;
        for (num, val) in &fields {
            if let (1, WireVal::Varint(v)) = (*num, val) {
                msg_type = *v as u32;
            }
        }

        let before_np = self.current();
        let before_art = self.artwork();
        let before_vol = self.volume.clone();

        match msg_type {
            MSG_DEVICE_INFO | MSG_DEVICE_INFO_UPDATE => self.handle_device_info(&fields),
            MSG_VOLUME_CONTROL_AVAILABILITY => self.handle_volume_availability(&fields),
            MSG_VOLUME_CONTROL_CAPABILITIES_DID_CHANGE => {
                self.handle_volume_capabilities_changed(&fields);
            }
            MSG_GET_VOLUME_RESULT => self.handle_get_volume_result(&fields),
            MSG_VOLUME_DID_CHANGE => self.handle_volume_did_change(&fields),
            MSG_SET_NOW_PLAYING_CLIENT => self.handle_set_now_playing_client(&fields),
            MSG_SET_NOW_PLAYING_PLAYER => self.handle_set_now_playing_player(&fields),
            MSG_UPDATE_CLIENT => self.handle_update_client(&fields),
            MSG_SET_STATE => self.handle_set_state(&fields),
            MSG_UPDATE_CONTENT_ITEM => {
                self.handle_content_item_update(&fields, EXT_UPDATE_CONTENT_ITEM);
            }
            MSG_UPDATE_CONTENT_ITEM_ARTWORK => {
                self.handle_content_item_update(&fields, EXT_UPDATE_CONTENT_ITEM_ARTWORK);
            }
            MSG_REMOVE_CLIENT => self.handle_remove_client(&fields),
            MSG_REMOVE_PLAYER => self.handle_remove_player(&fields),
            _ => {}
        }

        TrackerUpdate {
            now_playing_changed: self.current() != before_np,
            artwork_changed: self.artwork() != before_art,
            volume_changed: self.volume != before_vol,
        }
    }

    fn handle_device_info(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_DEVICE_INFO {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            let mut unique_id = None;
            let mut device_uid = None;
            let mut cluster_id = None;
            for (sf, sval) in ef {
                if let WireVal::Bytes(b) = sval {
                    let s = String::from_utf8_lossy(b).into_owned();
                    if !s.is_empty() {
                        match sf {
                            1 => unique_id = Some(s),
                            19 => device_uid = Some(s),
                            35 => cluster_id = Some(s),
                            _ => {}
                        }
                    }
                }
            }
            if let Some(uid) = cluster_id.or(device_uid).or(unique_id) {
                self.volume.output_device_uid = Some(uid);
            }
        }
    }

    fn handle_volume_availability(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_VOLUME_CONTROL_AVAILABILITY {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let (avail, caps) = parse_volume_availability(ext);
            if let Some(a) = avail {
                self.volume.available = a;
            }
            if let Some(c) = caps {
                self.volume.capabilities = c;
            }
        }
    }

    fn handle_volume_capabilities_changed(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_VOLUME_CONTROL_CAPABILITIES_DID_CHANGE {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            let mut caps_bytes = None;
            let mut output_uid = None;
            for (sf, sval) in ef {
                match (sf, sval) {
                    (1, WireVal::Bytes(b)) => caps_bytes = Some(b),
                    (4, WireVal::Bytes(b)) => {
                        let s = String::from_utf8_lossy(b).into_owned();
                        if !s.is_empty() {
                            output_uid = Some(s);
                        }
                    }
                    _ => {}
                }
            }
            let matches_device = match (&self.volume.output_device_uid, &output_uid) {
                (Some(known), Some(uid)) => known == uid,
                _ => true,
            };
            if matches_device {
                if self.volume.output_device_uid.is_none() && output_uid.is_some() {
                    self.volume.output_device_uid = output_uid;
                }
                if let Some(cb) = caps_bytes {
                    let (avail, caps) = parse_volume_availability(cb);
                    if let Some(a) = avail {
                        self.volume.available = a;
                    }
                    if let Some(c) = caps {
                        self.volume.capabilities = c;
                    }
                }
            }
        }
    }

    fn handle_get_volume_result(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_GET_VOLUME_RESULT {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            for (sf, sval) in ef {
                if let (1, WireVal::Fixed32(b)) = (sf, sval) {
                    let v = f32::from_le_bytes(b);
                    if v.is_finite() {
                        self.volume.volume = Some(v.clamp(0.0, 1.0));
                    }
                }
            }
        }
    }

    fn handle_volume_did_change(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_VOLUME_DID_CHANGE {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            let mut vol = None;
            let mut output_uid = None;
            for (sf, sval) in ef {
                match (sf, sval) {
                    (1, WireVal::Fixed32(b)) => {
                        let v = f32::from_le_bytes(b);
                        if v.is_finite() {
                            vol = Some(v.clamp(0.0, 1.0));
                        }
                    }
                    (3, WireVal::Bytes(b)) => {
                        let s = String::from_utf8_lossy(b).into_owned();
                        if !s.is_empty() {
                            output_uid = Some(s);
                        }
                    }
                    _ => {}
                }
            }
            let matches_device = match (&self.volume.output_device_uid, &output_uid) {
                (Some(known), Some(uid)) => known == uid,
                _ => true,
            };
            if let (true, Some(v)) = (matches_device, vol) {
                self.volume.volume = Some(v);
                if self.volume.output_device_uid.is_none() && output_uid.is_some() {
                    self.volume.output_device_uid = output_uid;
                }
            }
        }
    }

    fn handle_set_now_playing_client(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_SET_NOW_PLAYING_CLIENT {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            for (enum_f, eval) in ef {
                if enum_f != 1 {
                    continue;
                }
                let WireVal::Bytes(cb) = eval else {
                    continue;
                };
                let c = parse_client(cb);
                if let Some(bid) = c.bundle_id {
                    self.active_bundle = Some(bid.clone());
                    let entry = self.clients.entry(bid.clone()).or_default();
                    entry.now_playing.app_id = Some(bid);
                    if c.display_name.is_some() {
                        entry.now_playing.app_name = c.display_name;
                    }
                }
            }
        }
    }

    fn handle_set_now_playing_player(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_SET_NOW_PLAYING_PLAYER {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            for (enum_f, eval) in ef {
                if enum_f != 1 {
                    continue;
                }
                let WireVal::Bytes(pp) = eval else {
                    continue;
                };
                let (c, _) = parse_player_path(pp);
                if let Some(bid) = c.bundle_id {
                    self.active_bundle = Some(bid.clone());
                    let entry = self.clients.entry(bid.clone()).or_default();
                    entry.now_playing.app_id = Some(bid);
                    if c.display_name.is_some() {
                        entry.now_playing.app_name = c.display_name;
                    }
                }
            }
        }
    }

    fn handle_update_client(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_UPDATE_CLIENT {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            for (enum_f, eval) in ef {
                if enum_f != 1 {
                    continue;
                }
                let WireVal::Bytes(cb) = eval else {
                    continue;
                };
                let c = parse_client(cb);
                if let Some(bid) = c.bundle_id {
                    let entry = self.clients.entry(bid.clone()).or_default();
                    entry.now_playing.app_id = Some(bid);
                    if c.display_name.is_some() {
                        entry.now_playing.app_name = c.display_name;
                    }
                }
            }
        }
    }

    fn handle_set_state(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_SET_STATE {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            let mut bundle_id = None;
            let mut display_name = None;
            let mut state = None;
            let mut queue = None;
            for (sf, sval) in ef {
                match (sf, sval) {
                    (3, WireVal::Bytes(qb)) => {
                        queue = parse_playback_queue(qb);
                    }
                    (4, WireVal::Bytes(b)) if bundle_id.is_none() => {
                        let s = String::from_utf8_lossy(b).into_owned();
                        if !s.is_empty() {
                            bundle_id = Some(s);
                        }
                    }
                    (5, WireVal::Bytes(b)) if display_name.is_none() => {
                        let s = String::from_utf8_lossy(b).into_owned();
                        if !s.is_empty() {
                            display_name = Some(s);
                        }
                    }
                    (6, WireVal::Varint(v)) => {
                        state = Some(PlaybackState::from_mrp_enum(v));
                    }
                    (9, WireVal::Bytes(pp)) => {
                        let (c, _) = parse_player_path(pp);
                        if c.bundle_id.is_some() {
                            bundle_id = c.bundle_id;
                        }
                        if c.display_name.is_some() {
                            display_name = c.display_name;
                        }
                    }
                    _ => {}
                }
            }
            let key = bundle_id
                .clone()
                .or_else(|| self.active_bundle.clone())
                .unwrap_or_else(|| "default".to_string());
            if self.active_bundle.is_none() || state == Some(PlaybackState::Playing) {
                self.active_bundle = Some(key.clone());
            }
            let entry = self.clients.entry(key).or_default();
            if let Some(bid) = bundle_id {
                entry.now_playing.app_id = Some(bid);
            }
            if let Some(dn) = display_name {
                entry.now_playing.app_name = Some(dn);
            }
            if let Some(st) = state {
                entry.now_playing.state = st;
            }
            if let Some(q) = queue {
                entry.queue_location = q.location;
                if let Some(item) = q.active_item {
                    apply_content_item(entry, item);
                } else {
                    clear_entry_media(entry);
                }
            } else if matches!(state, Some(PlaybackState::Stopped | PlaybackState::Idle)) {
                clear_entry_media(entry);
            }
        }
    }

    fn handle_content_item_update(&mut self, fields: &[(u32, WireVal<'_>)], ext_field: u32) {
        for (num, val) in fields {
            if *num != ext_field {
                continue;
            }
            let WireVal::Bytes(ext) = val else {
                continue;
            };
            let Ok(ef) = parse_fields(ext) else {
                continue;
            };
            let mut bundle_id = None;
            let mut item = None;
            for (sf, sval) in ef {
                match (sf, sval) {
                    (1, WireVal::Bytes(ib)) => {
                        item = Some(parse_content_item(ib));
                    }
                    (2, WireVal::Bytes(pp)) => {
                        let (c, _) = parse_player_path(pp);
                        bundle_id = c.bundle_id;
                    }
                    _ => {}
                }
            }
            if let Some(it) = item {
                let key = bundle_id
                    .or_else(|| self.active_bundle.clone())
                    .unwrap_or_else(|| "default".to_string());
                let entry = self.clients.entry(key).or_default();
                apply_content_item(entry, it);
            }
        }
    }

    fn handle_remove_client(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_REMOVE_CLIENT {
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
                let WireVal::Bytes(cb) = sval else {
                    continue;
                };
                if let Some(bid) = parse_client(cb).bundle_id {
                    self.clients.remove(&bid);
                    if self.active_bundle.as_deref() == Some(&bid) {
                        self.active_bundle = None;
                    }
                }
            }
        }
    }

    fn handle_remove_player(&mut self, fields: &[(u32, WireVal<'_>)]) {
        for (num, val) in fields {
            if *num != EXT_REMOVE_PLAYER {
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
                let WireVal::Bytes(pp) = sval else {
                    continue;
                };
                let (c, _) = parse_player_path(pp);
                if let Some(entry) = c
                    .bundle_id
                    .as_deref()
                    .and_then(|bid| self.clients.get_mut(bid))
                {
                    entry.now_playing.state = PlaybackState::Idle;
                    clear_entry_media(entry);
                }
            }
        }
    }

    fn active_entry(&self) -> Option<&ClientTrackState> {
        if let Some(entry) = self
            .active_bundle
            .as_deref()
            .and_then(|bid| self.clients.get(bid))
        {
            return Some(entry);
        }
        self.clients
            .values()
            .find(|c| c.now_playing.state == PlaybackState::Playing)
    }

    /// Return the current [`NowPlaying`] snapshot for the active player.
    pub fn current(&self) -> NowPlaying {
        self.active_entry()
            .map(|e| e.now_playing.clone())
            .unwrap_or_default()
    }

    /// Return the latest cached cover [`Artwork`] for the active player, if received.
    pub fn artwork(&self) -> Option<Artwork> {
        self.active_entry().and_then(|e| e.artwork.clone())
    }

    /// Return the active playback queue location index (for `PlaybackQueueRequestMessage`).
    pub fn active_queue_location(&self) -> u32 {
        self.active_entry().map_or(0, |e| e.queue_location)
    }

    /// Return the latest MRP volume availability and level state.
    pub fn volume(&self) -> MrpVolumeState {
        self.volume.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{encode_playback_queue_request, encode_set_volume};
    use crate::state::{APPLE_COCOA_EPOCH_OFFSET, VolumeCapabilities, parse_artwork_from_message};
    use crate::wire::{
        extract_message_identifier, frame_mrp_messages, unframe_mrp_messages,
        wrap_protocol_message, write_bool_field, write_bytes_field, write_f32_field,
        write_f64_field, write_str_field, write_u64_field,
    };

    #[test]
    fn encodes_and_decodes_mrp_set_state_now_playing() {
        // Build a synthetic SetStateMessage containing Playing + title + bundle ID + rate + timestamp + artwork.
        let mut meta = Vec::new();
        write_str_field(&mut meta, 1, "Severance S02E01");
        write_str_field(&mut meta, 7, "Apple TV+");
        write_u64_field(&mut meta, 10, 2); // seasonNumber
        write_u64_field(&mut meta, 11, 1); // episodeNumber
        write_f64_field(&mut meta, 14, 3200.0);
        write_bool_field(&mut meta, 19, true); // artworkAvailable
        write_str_field(&mut meta, 31, "image/jpeg");
        write_f64_field(&mut meta, 35, 120.0); // elapsedTime
        write_f32_field(&mut meta, 39, 1.0); // playbackRate
        write_str_field(&mut meta, 63, "Severance"); // seriesName
        write_f64_field(&mut meta, 74, 800_000_000.0); // Cocoa timestamp
        write_str_field(&mut meta, 80, "art-123"); // artworkIdentifier

        let mut item = Vec::new();
        write_str_field(&mut item, 1, "item-1");
        write_bytes_field(&mut item, 2, &meta);
        write_bytes_field(&mut item, 3, &[0xFF, 0xD8, 0xFF, 0xE0]);
        write_u64_field(&mut item, 13, 600);
        write_u64_field(&mut item, 14, 600);

        let mut queue = Vec::new();
        write_u64_field(&mut queue, 1, 0);
        write_bytes_field(&mut queue, 2, &item);

        let mut client = Vec::new();
        write_str_field(&mut client, 2, "com.apple.TVWatchList");
        write_str_field(&mut client, 7, "Apple TV");

        let mut path = Vec::new();
        write_bytes_field(&mut path, 2, &client);

        let mut set_state = Vec::new();
        write_bytes_field(&mut set_state, 3, &queue);
        write_u64_field(&mut set_state, 6, 1); // Playing
        write_bytes_field(&mut set_state, 9, &path);

        let msg = wrap_protocol_message(MSG_SET_STATE, Some((EXT_SET_STATE, &set_state)));
        let framed = frame_mrp_messages(&[msg]);
        let unframed = unframe_mrp_messages(&framed).unwrap();
        assert_eq!(unframed.len(), 1);

        let parsed_art = parse_artwork_from_message(unframed[0]).unwrap();
        assert_eq!(parsed_art.data, vec![0xFF, 0xD8, 0xFF, 0xE0]);
        assert_eq!(parsed_art.mime_type.as_deref(), Some("image/jpeg"));
        assert_eq!(parsed_art.width, Some(600));
        assert_eq!(parsed_art.height, Some(600));

        let mut tracker = NowPlayingTracker::default();
        let upd = tracker.apply_message_detailed(unframed[0]);
        assert!(upd.now_playing_changed);
        assert!(upd.artwork_changed);

        let np = tracker.current();
        assert_eq!(np.state, PlaybackState::Playing);
        assert_eq!(np.title.as_deref(), Some("Severance S02E01"));
        assert_eq!(np.app_id.as_deref(), Some("com.apple.TVWatchList"));
        assert_eq!(np.app_name.as_deref(), Some("Apple TV"));
        assert_eq!(np.duration_secs, Some(3200.0));
        assert_eq!(np.elapsed_secs, Some(120.0));
        assert_eq!(np.playback_rate, Some(1.0));
        assert_eq!(
            np.elapsed_timestamp,
            Some(800_000_000.0 + APPLE_COCOA_EPOCH_OFFSET)
        );
        assert_eq!(
            np.estimated_elapsed_secs(800_000_000.0 + APPLE_COCOA_EPOCH_OFFSET + 15.5),
            Some(135.5)
        );
        assert!(np.artwork_available);
        assert_eq!(np.artwork_id.as_deref(), Some("art-123"));
        assert_eq!(np.artwork_mime_type.as_deref(), Some("image/jpeg"));
        assert_eq!(np.series_name.as_deref(), Some("Severance"));
        assert_eq!(np.season_number, Some(2));
        assert_eq!(np.episode_number, Some(1));

        let art = tracker.artwork().unwrap();
        assert_eq!(art.data, vec![0xFF, 0xD8, 0xFF, 0xE0]);
        assert_eq!(art.mime_type.as_deref(), Some("image/jpeg"));
        assert_eq!(art.width, Some(600));
        assert_eq!(art.height, Some(600));
    }

    #[test]
    fn encodes_playback_queue_request_and_tracks_volume() {
        let (id, bytes) = encode_playback_queue_request(0, 600.0, 600.0).unwrap();
        assert_eq!(
            extract_message_identifier(&bytes).as_deref(),
            Some(id.as_str())
        );
        assert!(encode_playback_queue_request(0, f64::NAN, 600.0).is_err());
        assert!(encode_set_volume("dev-1", f32::INFINITY).is_err());

        let mut dev_info = Vec::new();
        write_str_field(&mut dev_info, 19, "UID-123");
        let dev_msg = wrap_protocol_message(MSG_DEVICE_INFO, Some((EXT_DEVICE_INFO, &dev_info)));

        let mut avail = Vec::new();
        write_bool_field(&mut avail, 1, true);
        write_u64_field(&mut avail, 2, 3); // Both
        let avail_msg = wrap_protocol_message(
            MSG_VOLUME_CONTROL_AVAILABILITY,
            Some((EXT_VOLUME_CONTROL_AVAILABILITY, &avail)),
        );

        let mut vol = Vec::new();
        write_f32_field(&mut vol, 1, 0.42);
        write_str_field(&mut vol, 3, "UID-123");
        let vol_msg =
            wrap_protocol_message(MSG_VOLUME_DID_CHANGE, Some((EXT_VOLUME_DID_CHANGE, &vol)));

        let mut tracker = NowPlayingTracker::default();
        assert!(tracker.apply_message_detailed(&dev_msg).volume_changed);
        assert!(tracker.apply_message_detailed(&avail_msg).volume_changed);
        assert!(tracker.apply_message_detailed(&vol_msg).volume_changed);

        let v = tracker.volume();
        assert!(v.available);
        assert_eq!(v.capabilities, VolumeCapabilities::Both);
        assert_eq!(v.output_device_uid.as_deref(), Some("UID-123"));
        assert!((v.volume.unwrap() - 0.42).abs() < 1e-6);
    }

    #[test]
    fn handles_artwork_update_and_clears_stale_artwork_on_track_change() {
        let mut tracker = NowPlayingTracker::default();

        // Track 1 arrives without inline artwork.
        let mut meta1 = Vec::new();
        write_str_field(&mut meta1, 1, "Track One");
        write_bool_field(&mut meta1, 19, true);
        write_str_field(&mut meta1, 31, "image/png");
        write_str_field(&mut meta1, 80, "art-1");
        let mut item1 = Vec::new();
        write_bytes_field(&mut item1, 2, &meta1);
        let mut queue1 = Vec::new();
        write_bytes_field(&mut queue1, 2, &item1);
        let mut set_state1 = Vec::new();
        write_bytes_field(&mut set_state1, 3, &queue1);
        write_u64_field(&mut set_state1, 6, 1);
        let msg1 = wrap_protocol_message(MSG_SET_STATE, Some((EXT_SET_STATE, &set_state1)));
        assert!(tracker.apply_message_detailed(&msg1).now_playing_changed);
        assert!(tracker.artwork().is_none());

        // Pushed artwork arrives via UPDATE_CONTENT_ITEM_ARTWORK_MESSAGE.
        let mut art_item = Vec::new();
        write_bytes_field(&mut art_item, 3, &[0x89, 0x50, 0x4E, 0x47]);
        write_u64_field(&mut art_item, 13, 512);
        write_u64_field(&mut art_item, 14, 512);
        let mut art_ext = Vec::new();
        write_bytes_field(&mut art_ext, 1, &art_item);
        let art_msg = wrap_protocol_message(
            MSG_UPDATE_CONTENT_ITEM_ARTWORK,
            Some((EXT_UPDATE_CONTENT_ITEM_ARTWORK, &art_ext)),
        );
        assert!(tracker.apply_message_detailed(&art_msg).artwork_changed);
        assert_eq!(
            tracker.artwork().unwrap().data,
            vec![0x89, 0x50, 0x4E, 0x47]
        );

        // Track 2 arrives with a new artwork_id and no artworkData -> clears stale artwork.
        let mut meta2 = Vec::new();
        write_str_field(&mut meta2, 1, "Track Two");
        write_str_field(&mut meta2, 80, "art-2");
        let mut item2 = Vec::new();
        write_bytes_field(&mut item2, 2, &meta2);
        let mut queue2 = Vec::new();
        write_bytes_field(&mut queue2, 2, &item2);
        let mut set_state2 = Vec::new();
        write_bytes_field(&mut set_state2, 3, &queue2);
        let msg2 = wrap_protocol_message(MSG_SET_STATE, Some((EXT_SET_STATE, &set_state2)));
        let upd2 = tracker.apply_message_detailed(&msg2);
        assert!(upd2.now_playing_changed);
        assert!(upd2.artwork_changed);
        assert!(tracker.artwork().is_none());
    }

    #[test]
    fn stopped_state_clears_stale_metadata_and_artwork() {
        let mut tracker = NowPlayingTracker::default();

        let mut meta = Vec::new();
        write_str_field(&mut meta, 1, "Dismissed Video");
        let mut item = Vec::new();
        write_bytes_field(&mut item, 2, &meta);
        write_bytes_field(&mut item, 3, &[1, 2, 3]);
        let mut queue = Vec::new();
        write_bytes_field(&mut queue, 2, &item);
        let mut set_playing = Vec::new();
        write_bytes_field(&mut set_playing, 3, &queue);
        write_u64_field(&mut set_playing, 6, 1); // Playing
        let msg_playing = wrap_protocol_message(MSG_SET_STATE, Some((EXT_SET_STATE, &set_playing)));
        assert!(tracker.apply_message(&msg_playing));
        assert_eq!(tracker.current().title.as_deref(), Some("Dismissed Video"));
        assert!(tracker.artwork().is_some());

        let mut set_stopped = Vec::new();
        write_u64_field(&mut set_stopped, 6, 3); // Stopped
        let msg_stopped = wrap_protocol_message(MSG_SET_STATE, Some((EXT_SET_STATE, &set_stopped)));
        let upd = tracker.apply_message_detailed(&msg_stopped);
        assert!(upd.now_playing_changed);
        assert!(upd.artwork_changed);
        assert_eq!(tracker.current().state, PlaybackState::Stopped);
        assert!(tracker.current().title.is_none());
        assert!(tracker.artwork().is_none());
    }
}
