//! Playback, volume, and now-playing commands.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ratv::{
    AirPlayMrpClient, CompanionClient, CompanionNowPlaying, MediaControlCommand, MediaControlFlags,
    MrpCommand, NowPlaying, PlaybackState, RemoteButton,
};
use serde::Serialize;

use crate::cli::{Via, VolumeArgs};
use crate::error::{CliError, Result};
use crate::output::{Output, clock};
use crate::session::Session;

/// How long to let MRP state arrive after connecting before reporting it.
const MRP_SETTLE: Duration = Duration::from_millis(1500);

pub async fn play(session: &Session<'_>, via: Via) -> Result<()> {
    command(session, via, MediaControlCommand::Play, MrpCommand::Play).await
}

pub async fn pause(session: &Session<'_>, via: Via) -> Result<()> {
    command(session, via, MediaControlCommand::Pause, MrpCommand::Pause).await
}

pub async fn next(session: &Session<'_>, via: Via) -> Result<()> {
    command(
        session,
        via,
        MediaControlCommand::NextTrack,
        MrpCommand::NextTrack,
    )
    .await
}

pub async fn previous(session: &Session<'_>, via: Via) -> Result<()> {
    command(
        session,
        via,
        MediaControlCommand::PreviousTrack,
        MrpCommand::PreviousTrack,
    )
    .await
}

pub async fn play_pause(session: &Session<'_>, via: Via) -> Result<()> {
    match via {
        Via::Companion => {
            let client = session.companion().await?;
            Ok(client.press_button(RemoteButton::PlayPause).await?)
        }
        Via::Airplay => {
            let client = session.airplay().await?;
            Ok(client.send_command(MrpCommand::TogglePlayPause).await?)
        }
    }
}

pub async fn stop(session: &Session<'_>) -> Result<()> {
    let client = session.airplay().await?;
    Ok(client.send_command(MrpCommand::Stop).await?)
}

async fn command(
    session: &Session<'_>,
    via: Via,
    companion: MediaControlCommand,
    mrp: MrpCommand,
) -> Result<()> {
    match via {
        Via::Companion => Ok(session.companion().await?.media_control(companion).await?),
        Via::Airplay => Ok(session.airplay().await?.send_command(mrp).await?),
    }
}

/// A parsed `ratv volume` argument.
#[derive(Debug, Clone, Copy, PartialEq)]
enum VolumeChange {
    Set(f32),
    By(f32),
    Up,
    Down,
}

fn parse_volume(arg: &str) -> Result<VolumeChange> {
    let bad = || {
        CliError::Usage(format!(
            "invalid volume {arg:?}: expected 0-100, +N, -N, up, or down"
        ))
    };
    match arg {
        "up" => return Ok(VolumeChange::Up),
        "down" => return Ok(VolumeChange::Down),
        _ => {}
    }
    let relative = arg.starts_with(['+', '-']);
    let value: f32 = arg.parse().map_err(|_| bad())?;
    if !value.is_finite() {
        return Err(bad());
    }
    if relative {
        Ok(VolumeChange::By(value))
    } else if (0.0..=100.0).contains(&value) {
        Ok(VolumeChange::Set(value))
    } else {
        Err(bad())
    }
}

#[derive(Serialize)]
struct VolumeOut {
    volume: u8,
}

fn percent(level: f32) -> u8 {
    (level.clamp(0.0, 1.0) * 100.0).round() as u8
}

/// The protocol `ratv volume` will use: up/down press Companion buttons.
pub fn volume_transport(args: &VolumeArgs) -> Result<Via> {
    let via = args.via.via;
    match args.level.as_deref().map(parse_volume).transpose()? {
        Some(VolumeChange::Up | VolumeChange::Down) if via == Via::Airplay => Err(CliError::Usage(
            "volume up/down presses remote buttons over Companion Link; use +N or -N with --via airplay".into(),
        )),
        Some(VolumeChange::Up | VolumeChange::Down) => Ok(Via::Companion),
        _ => Ok(via),
    }
}

pub async fn volume(session: &Session<'_>, args: &VolumeArgs) -> Result<()> {
    let via = args.via.via;
    let Some(arg) = &args.level else {
        let level = get_volume(session, via).await?;
        let out = &session.ctx().out;
        let volume = percent(level);
        return if out.json {
            out.json(&VolumeOut { volume })
        } else {
            out.line(volume.to_string())
        };
    };
    let target = match parse_volume(arg)? {
        VolumeChange::Up | VolumeChange::Down if via == Via::Airplay => {
            return Err(CliError::Usage(
                "volume up/down presses remote buttons over Companion Link; use +N or -N with --via airplay".into(),
            ));
        }
        VolumeChange::Up => {
            return Ok(session
                .companion()
                .await?
                .press_button(RemoteButton::VolumeUp)
                .await?);
        }
        VolumeChange::Down => {
            return Ok(session
                .companion()
                .await?
                .press_button(RemoteButton::VolumeDown)
                .await?);
        }
        VolumeChange::Set(n) => n / 100.0,
        VolumeChange::By(delta) => get_volume(session, via).await? + delta / 100.0,
    };
    let target = target.clamp(0.0, 1.0);
    match via {
        Via::Companion => Ok(companion_volume(session).await?.set_volume(target).await?),
        Via::Airplay => {
            let client = session.airplay().await?;
            wait_for_volume(client, |v| v.output_device_uid.is_some()).await?;
            Ok(client.set_volume(target).await?)
        }
    }
}

async fn get_volume(session: &Session<'_>, via: Via) -> Result<f32> {
    match via {
        Via::Companion => Ok(companion_volume(session).await?.get_volume().await?),
        Via::Airplay => {
            let client = session.airplay().await?;
            wait_for_volume(client, |v| v.volume.is_some()).await?;
            client.volume().volume.ok_or_else(volume_unavailable)
        }
    }
}

/// The Companion client, if the Apple TV currently offers volume control.
async fn companion_volume<'s>(session: &'s Session<'_>) -> Result<&'s CompanionClient> {
    let client = session.companion().await?;
    let flags = client.fetch_media_control_status().await?;
    if !flags.contains(MediaControlFlags::VOLUME) {
        return Err(CliError::Precondition(
            "the Apple TV is not offering volume control (try `ratv volume up` or --via airplay)"
                .into(),
        ));
    }
    Ok(client)
}

fn volume_unavailable() -> CliError {
    CliError::Precondition("the Apple TV is not reporting a volume level".into())
}

/// Wait briefly for MRP volume state satisfying `ready` to arrive.
async fn wait_for_volume(
    client: &AirPlayMrpClient,
    ready: impl Fn(&ratv::MrpVolumeState) -> bool,
) -> Result<()> {
    let mut rx = client.volume_watch();
    let wait = rx.wait_for(|v| ready(v));
    match tokio::time::timeout(MRP_SETTLE * 2, wait).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(_)) => Err(CliError::Connection("AirPlay session closed".into())),
        Err(_) => Err(volume_unavailable()),
    }
}

/// Now-playing state in one shape for both protocols.
#[derive(Debug, Default, Serialize)]
pub struct NowPlayingOut {
    pub state: &'static str,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub series: Option<String>,
    pub season: Option<u64>,
    pub episode: Option<u64>,
    pub episode_title: Option<String>,
    pub genre: Option<String>,
    pub app_id: Option<String>,
    pub app_name: Option<String>,
    /// Seconds.
    pub duration: Option<f64>,
    /// Seconds, estimated at the time of printing.
    pub position: Option<f64>,
}

impl NowPlayingOut {
    pub fn idle() -> Self {
        Self {
            state: "idle",
            ..Default::default()
        }
    }

    pub fn from_companion(np: &CompanionNowPlaying) -> Self {
        // `playbackState` uses MediaRemote's numbering; the rate is a fallback.
        let state = match np.playback_state {
            Some(1) => "playing",
            Some(2) => "paused",
            Some(3 | 4) => "stopped",
            Some(5) => "seeking",
            _ => match np.playback_rate {
                Some(rate) if rate != 0.0 => "playing",
                Some(_) => "paused",
                None => "unknown",
            },
        };
        Self {
            state,
            title: np.title.clone(),
            episode_title: np.episode_title.clone(),
            season: np.season_number,
            episode: np.episode_number,
            genre: np.genre.clone(),
            app_id: np
                .bundle_id
                .clone()
                .or_else(|| np.player_identifier.clone()),
            duration: np.duration,
            ..Default::default()
        }
    }

    pub fn from_mrp(np: &NowPlaying) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or_default();
        Self {
            state: match np.state {
                PlaybackState::Idle => "idle",
                PlaybackState::Playing => "playing",
                PlaybackState::Paused => "paused",
                PlaybackState::Stopped => "stopped",
                PlaybackState::Seeking => "seeking",
            },
            title: np.title.clone(),
            artist: np.artist.clone(),
            album: np.album.clone(),
            series: np.series_name.clone(),
            season: np.season_number.map(u64::from),
            episode: np.episode_number.map(u64::from),
            app_id: np.app_id.clone(),
            app_name: np.app_name.clone(),
            duration: np.duration_secs,
            position: np.estimated_elapsed_secs(now),
            ..Default::default()
        }
    }

    /// One-line summary for text output.
    pub fn summary(&self) -> String {
        let mut parts = vec![self.state.to_string()];
        parts.extend(self.title.clone());
        parts.extend(self.episode_title.clone());
        parts.extend(self.artist.clone());
        if let Some(app) = self.app_name.as_ref().or(self.app_id.as_ref()) {
            parts.push(format!("[{app}]"));
        }
        parts.join(" — ")
    }

    pub fn print(&self, out: &Output) -> Result<()> {
        if out.json {
            return out.json(self);
        }
        let progress = match (self.position, self.duration) {
            (Some(p), Some(d)) => Some(format!("{} / {}", clock(p), clock(d))),
            (Some(p), None) => Some(clock(p)),
            (None, Some(d)) => Some(clock(d)),
            (None, None) => None,
        };
        out.fields(&[
            ("state", Some(self.state.to_string())),
            ("title", self.title.clone()),
            ("episode title", self.episode_title.clone()),
            ("artist", self.artist.clone()),
            ("album", self.album.clone()),
            ("series", self.series.clone()),
            ("season", self.season.map(|n| n.to_string())),
            ("episode", self.episode.map(|n| n.to_string())),
            ("genre", self.genre.clone()),
            ("app", self.app_name.clone().or_else(|| self.app_id.clone())),
            ("progress", progress),
        ])
    }
}

pub async fn now_playing(session: &Session<'_>, via: Via) -> Result<()> {
    let np = match via {
        Via::Companion => session
            .companion()
            .await?
            .fetch_now_playing_info()
            .await?
            .map_or_else(NowPlayingOut::idle, |np| NowPlayingOut::from_companion(&np)),
        Via::Airplay => {
            let client = session.airplay().await?;
            // The snapshot arrives in pieces right after connecting.
            let mut rx = client.now_playing_watch();
            let _ = tokio::time::timeout(MRP_SETTLE, rx.changed()).await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            NowPlayingOut::from_mrp(&client.now_playing())
        }
    };
    np.print(&session.ctx().out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_arguments() {
        assert_eq!(parse_volume("40").unwrap(), VolumeChange::Set(40.0));
        assert_eq!(parse_volume("+5").unwrap(), VolumeChange::By(5.0));
        assert_eq!(parse_volume("-12.5").unwrap(), VolumeChange::By(-12.5));
        assert_eq!(parse_volume("up").unwrap(), VolumeChange::Up);
        assert_eq!(parse_volume("down").unwrap(), VolumeChange::Down);
        for bad in ["101", "-", "loud", "NaN", "+inf", ""] {
            assert!(parse_volume(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn percent_rounds_and_clamps() {
        assert_eq!(percent(0.404), 40);
        assert_eq!(percent(1.2), 100);
        assert_eq!(percent(-0.1), 0);
    }

    #[test]
    fn companion_state_mapping() {
        let mut np = CompanionNowPlaying {
            playback_state: Some(2),
            ..Default::default()
        };
        assert_eq!(NowPlayingOut::from_companion(&np).state, "paused");
        np.playback_state = None;
        np.playback_rate = Some(1.0);
        assert_eq!(NowPlayingOut::from_companion(&np).state, "playing");
    }
}
