//! Public data types, command enums, and events for Apple TV Companion Link.

use std::ops::{BitAnd, BitOr};

use serde::{Deserialize, Serialize};

use crate::rti::TextInputSession;

/// Remote control HID buttons supported by Companion Link (`_hidC`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u64)]
pub enum RemoteButton {
    /// Directional pad Up (`1`).
    Up = 1,
    /// Directional pad Down (`2`).
    Down = 2,
    /// Directional pad Left (`3`).
    Left = 3,
    /// Directional pad Right (`4`).
    Right = 4,
    /// Menu / Back button (`5`).
    Menu = 5,
    /// Select / Click button (`6`).
    Select = 6,
    /// Home / TV button (`7`).
    Home = 7,
    /// Volume Up (`8`).
    VolumeUp = 8,
    /// Volume Down (`9`).
    VolumeDown = 9,
    /// Siri microphone button (`10`).
    Siri = 10,
    /// Start screensaver (`11`).
    Screensaver = 11,
    /// Put Apple TV to sleep (`12`).
    Sleep = 12,
    /// Wake Apple TV (`13`).
    Wake = 13,
    /// Toggle Play / Pause (`14`).
    PlayPause = 14,
    /// Channel Up / Page Up (`15`, `TVRCButtonTypePageUp = 26`).
    ChannelIncrement = 15,
    /// Channel Down / Page Down (`16`, `TVRCButtonTypePageDown = 27`).
    ChannelDecrement = 16,
    /// Live TV Guide (`17`, `TVRCButtonTypeGuide = 28`).
    Guide = 17,
    /// Toggle audio mute (`18`, `TVRCButtonTypeMute = 29`).
    Mute = 18,
    /// Power / Control Center (`19`, `TVRCButtonTypePower = 30`; tap opens
    /// Control Center, hold sleeps).
    Power = 19,
}

impl RemoteButton {
    /// Parse a case-insensitive button name or common alias (such as `"back"`,
    /// `"ok"`, `"tv"`, `"power_on"`, `"play"`, or `"mute"`).
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "menu" | "back" => Some(Self::Menu),
            "select" | "ok" | "enter" => Some(Self::Select),
            "home" | "tv" => Some(Self::Home),
            "volume_up" | "vol_up" => Some(Self::VolumeUp),
            "volume_down" | "vol_down" => Some(Self::VolumeDown),
            "siri" => Some(Self::Siri),
            "screensaver" => Some(Self::Screensaver),
            "sleep" | "power_off" | "off" => Some(Self::Sleep),
            "wake" | "power_on" | "on" => Some(Self::Wake),
            "play_pause" | "play" | "pause" => Some(Self::PlayPause),
            "channel_up" | "page_up" => Some(Self::ChannelIncrement),
            "channel_down" | "page_down" => Some(Self::ChannelDecrement),
            "guide" => Some(Self::Guide),
            "mute" => Some(Self::Mute),
            "power" | "control_center" => Some(Self::Power),
            _ => None,
        }
    }
}

/// Companion Media Control commands (`_mcc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum MediaControlCommand {
    /// Start or resume playback (`1`).
    Play = 1,
    /// Pause playback (`2`).
    Pause = 2,
    /// Advance to the next track (`3`).
    NextTrack = 3,
    /// Return to the previous track (`4`).
    PreviousTrack = 4,
    /// Query current volume level (`5`).
    GetVolume = 5,
    /// Set volume level (`6`).
    SetVolume = 6,
    /// Skip forward or backward by seconds (`7`).
    SkipBy = 7,
    /// Begin fast-forwarding (`8`).
    FastForwardBegin = 8,
    /// End fast-forwarding (`9`).
    FastForwardEnd = 9,
    /// Begin rewinding (`10`).
    RewindBegin = 10,
    /// End rewinding (`11`).
    RewindEnd = 11,
    /// Query closed caption / subtitle settings (`12`).
    GetCaptionSettings = 12,
    /// Update closed caption / subtitle settings (`13`).
    SetCaptionSettings = 13,
}

/// Bitflags reported by Companion `_iMC` (`_mcF`) indicating available media controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaControlFlags(pub u64);

impl MediaControlFlags {
    /// No media controls available (`0x0000`).
    pub const NO_CONTROLS: Self = Self(0x0000);
    /// Play command supported (`0x0001`).
    pub const PLAY: Self = Self(0x0001);
    /// Pause command supported (`0x0002`).
    pub const PAUSE: Self = Self(0x0002);
    /// Next track command supported (`0x0004`).
    pub const NEXT_TRACK: Self = Self(0x0004);
    /// Previous track command supported (`0x0008`).
    pub const PREVIOUS_TRACK: Self = Self(0x0008);
    /// Fast-forward command supported (`0x0010`).
    pub const FAST_FORWARD: Self = Self(0x0010);
    /// Rewind command supported (`0x0020`).
    pub const REWIND: Self = Self(0x0020);
    /// Volume control supported (`0x0100`).
    pub const VOLUME: Self = Self(0x0100);
    /// Skip forward command supported (`0x0200`).
    pub const SKIP_FORWARD: Self = Self(0x0200);
    /// Skip backward command supported (`0x0400`).
    pub const SKIP_BACKWARD: Self = Self(0x0400);

    /// Construct [`MediaControlFlags`] from raw wire bits.
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    /// Return the underlying raw bitmask.
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Return `true` if all bits in `other` are set in `self`.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Return `true` if no media control bits are set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl From<u64> for MediaControlFlags {
    fn from(bits: u64) -> Self {
        Self(bits)
    }
}

impl BitOr for MediaControlFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitAnd for MediaControlFlags {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

/// Touchpad phase for Companion `_hidT` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum TouchAction {
    /// Finger touched down on the touchpad (`1`).
    Press = 1,
    /// Finger moved or held on the touchpad (`3`).
    Hold = 3,
    /// Finger lifted from the touchpad (`4`).
    Release = 4,
    /// Touchpad click event (`5`).
    Click = 5,
}

/// Power / attention state reported by tvOS (`FetchAttentionState` / `TVSystemStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerState {
    /// Unknown or unrecognized state value.
    #[default]
    Unknown,
    /// Apple TV is asleep (`1`).
    Asleep,
    /// Apple TV is displaying the screensaver (`2`).
    Screensaver,
    /// Apple TV is awake and active (`3`).
    Awake,
    /// Apple TV is awake but idle (`4`).
    Idle,
}

impl PowerState {
    /// Decode a raw tvOS `state` integer into a [`PowerState`].
    pub fn from_companion_state(v: u64) -> Self {
        match v {
            1 => Self::Asleep,
            2 => Self::Screensaver,
            3 => Self::Awake,
            4 => Self::Idle,
            _ => Self::Unknown,
        }
    }

    /// Return `true` when the Apple TV is powered on (`Awake`, `Screensaver`, or `Idle`).
    pub fn is_awake(self) -> bool {
        matches!(self, Self::Awake | Self::Screensaver | Self::Idle)
    }
}

/// Closed caption / subtitle preference values for Companion `MediaControlCommand` / `_mcc`.
///
/// Matches Apple `TVRCMediaEventsManager._captionSettingForButtonEvent:`:
/// `On = 2` (Always), `Off = 3` (Never), `Auto = 1`, `Best = 4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u64)]
pub enum CaptionSetting {
    /// Automatic captions based on audio/language rules (`1`).
    Auto = 1,
    /// Always show captions (`2`).
    On = 2,
    /// Never show captions (`3`).
    Off = 3,
    /// Show best available captions (`4`).
    Best = 4,
}

impl CaptionSetting {
    /// Decode a raw Companion caption setting integer.
    pub fn from_raw(value: u64) -> Option<Self> {
        match value {
            1 => Some(Self::Auto),
            2 => Some(Self::On),
            3 => Some(Self::Off),
            4 => Some(Self::Best),
            _ => None,
        }
    }

    /// Return `true` when captions are explicitly enabled (`On` or `Best`).
    pub fn is_enabled(self) -> bool {
        matches!(self, Self::On | Self::Best)
    }
}

/// Installed launchable app on Apple TV (`FetchLaunchableApplicationsEvent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    /// Application bundle identifier (e.g. `"com.netflix.Netflix"`).
    pub bundle_id: String,
    /// Localized display name of the application.
    pub name: String,
    /// Optional raw app icon image bytes (`ImageKey`) returned when
    /// `IncludeAppMetadataKey = true` is supported by tvOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_data: Option<Vec<u8>>,
    /// Optional numeric application type (`ApplicationTypeKey`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_type: Option<u64>,
    /// Optional numeric application genre (`ApplicationGenreKey`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_genre: Option<u64>,
}

/// User profile / account available on Apple TV (`FetchUserAccountsEvent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAccount {
    /// Unique account identifier passed to `SwitchUserAccountEvent`.
    pub account_id: String,
    /// Display name of the user profile.
    pub name: String,
}

/// Dynamic action capabilities reported by Companion `SupportedActions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SupportedActions {
    /// Whether the active app supports the Live TV Guide action (`GuideSupportedKey`).
    pub guide_supported: bool,
}

/// Companion-native Now Playing snapshot decoded from `NowPlayingInfo` (`TVRCNowPlayingInfo`).
///
/// Works over Companion Link alone (even without AirPlay/MRP pairing) and also
/// reports live `captions_enabled` and `has_valid_caption_options`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CompanionNowPlaying {
    /// Content identifier string.
    pub identifier: Option<String>,
    /// Playback speed multiplier (`0.0` paused, `1.0` playing).
    pub playback_rate: Option<f64>,
    /// Raw tvOS playback state integer.
    pub playback_state: Option<i64>,
    /// Bundle or player identifier reporting the playback session.
    pub player_identifier: Option<String>,
    /// Whether closed captions / subtitles are currently enabled.
    pub captions_enabled: Option<bool>,
    /// Whether the current item offers valid caption options.
    pub has_valid_caption_options: Option<bool>,
    /// Raw artwork image bytes, if included.
    pub image_data: Option<Vec<u8>>,
    /// Whether `image_data` is a placeholder graphic.
    pub image_data_is_placeholder: bool,
    /// Media or show title.
    pub title: Option<String>,
    /// Episode title, when playing a TV episode.
    pub episode_title: Option<String>,
    /// Primary genre string.
    pub genre: Option<String>,
    /// Total duration in seconds.
    pub duration: Option<f64>,
    /// Season number, when playing a TV episode.
    pub season_number: Option<u64>,
    /// Episode number, when playing a TV episode.
    pub episode_number: Option<u64>,
    /// Content rating label (e.g. `"TV-MA"`).
    pub rating_description: Option<String>,
    /// Synopsis / extended description text.
    pub extended_description: Option<String>,
    /// App bundle identifier from the metadata dictionary.
    pub bundle_id: Option<String>,
    /// Canonical media identifier (`canonicalID`).
    pub canonical_id: Option<String>,
    /// Whether the item is flagged as an Apple Original.
    pub is_apple_original: bool,
    /// Parameterized artwork URL template (e.g. with `{w}x{h}.{f}`).
    pub image_url_template: Option<String>,
}

/// An item in the Apple TV "Up Next" / Continue Watching queue (`FetchUpNextInfoEvent`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UpNextItem {
    /// Canonical media identifier (e.g. `"umc.cmc.42"`).
    pub identifier: String,
    /// Item title.
    pub title: String,
    /// Parent show title, if the item is an episode.
    pub show_title: Option<String>,
    /// Media kind string as reported by tvOS (e.g. `"Episode"`, `"Movie"`, `"Show"`, `"SportingEvent"`).
    pub kind: String,
    /// Primary genre name.
    pub genre: Option<String>,
    /// Season number, if applicable.
    pub season_number: Option<u64>,
    /// Episode number, if applicable.
    pub episode_number: Option<u64>,
    /// Duration in seconds.
    pub duration: Option<f64>,
    /// Content rating label.
    pub rating_description: Option<String>,
    /// Synopsis / description text.
    pub description: Option<String>,
    /// Localized context or recommendation reason (e.g. `"Continue Watching"`).
    pub reason: Option<String>,
    /// Streaming service display name.
    pub service: Option<String>,
    /// Whether the item is an Apple Original.
    pub is_apple_original: bool,
    /// Parameterized artwork URL template.
    pub image_url_template: Option<String>,
    /// Deep-link product URL.
    pub product_url: Option<String>,
    /// Deep-link URL for the parent show.
    pub show_url: Option<String>,
    /// Canonical identifier of the parent show.
    pub show_identifier: Option<String>,
    /// Unix / Apple timestamp associated with the queue entry.
    pub timestamp: Option<f64>,
}

impl UpNextItem {
    /// Numeric `TVRCMediaInfoKind` value expected by `PlayMediaEvent` (`KindKey`).
    pub fn play_kind_code(&self) -> u64 {
        match self.kind.as_str() {
            "Episode" => 1,
            "Movie" => 2,
            "Show" => 3,
            "SportingEvent" => 4,
            _ => 0,
        }
    }
}

/// Paginated response from `FetchUpNextInfoEvent`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UpNextPage {
    /// Queue items on this page.
    pub items: Vec<UpNextItem>,
    /// Opaque pagination token to request the next page, if any.
    pub pagination_token: Option<String>,
}

/// Physical Siri Remote metadata decoded from `FetchSiriRemoteInfo` / `PushSiriRemoteInfo`
/// (`TVRCSiriRemoteInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SiriRemoteInfo {
    /// Paired remote display name.
    pub name: Option<String>,
    /// Apple TV display name.
    pub tv_name: Option<String>,
    /// Apple TV model identifier.
    pub tv_model: Option<String>,
    /// Unique remote identifier.
    pub identifier: Option<String>,
    /// Hardware serial number.
    pub serial_number: Option<String>,
    /// Remote firmware version string.
    pub firmware_version: Option<String>,
    /// Whether the remote supports Precision / Fast Find My.
    pub supports_find_my: bool,
    /// Whether the remote is currently connected to the Apple TV.
    pub connected: bool,
    /// Raw Bluetooth address bytes (`btAddressData`).
    pub bt_address: Option<Vec<u8>>,
}

/// Async push events emitted by a live Companion Link session.
#[derive(Debug, Clone)]
pub enum CompanionEvent {
    /// Apple TV attention / power state changed (`TVSystemStatus` / `SystemStatus`).
    PowerState(PowerState),
    /// Available media control flags changed (`_iMC` / `MediaControlStatus`).
    MediaControlFlags(MediaControlFlags),
    /// A text input field became focused on the Apple TV (`_tiStarted`).
    TextInputStarted(TextInputSession),
    /// The active text input field's text or traits changed (`_tiC`).
    TextInputUpdated(TextInputSession),
    /// The text input field lost focus (`_tiStopped`).
    TextInputStopped,
    /// Apple TV signaled Siri end-of-speech (`_siriEndpoint`) so the remote
    /// should stop capturing audio.
    SiriEndpoint,
    /// Companion-native Now Playing & captions update (`NowPlayingInfo`).
    NowPlayingUpdated(CompanionNowPlaying),
    /// Supported actions update (`SupportedActions`, e.g. Live TV Guide).
    SupportedActions(SupportedActions),
    /// Paired physical Siri Remote metadata update (`PushSiriRemoteInfo`).
    SiriRemoteInfoUpdated(SiriRemoteInfo),
    /// Any other unrecognized or untyped Companion push event.
    Event {
        /// Raw Companion event identifier (`_i`).
        name: String,
    },
    /// The background connection task terminated with the given reason.
    Disconnected(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_control_flags_bitops() {
        let flags =
            MediaControlFlags::PLAY | MediaControlFlags::VOLUME | MediaControlFlags::SKIP_FORWARD;
        assert!(flags.contains(MediaControlFlags::PLAY));
        assert!(flags.contains(MediaControlFlags::VOLUME));
        assert!(flags.contains(MediaControlFlags::SKIP_FORWARD));
        assert!(!flags.contains(MediaControlFlags::PAUSE));
        assert_eq!(flags.bits(), 0x0301);
        assert_eq!(
            (flags & MediaControlFlags::VOLUME).bits(),
            MediaControlFlags::VOLUME.bits()
        );
    }
}
