//! `ratv watch`.

use std::time::{Duration, SystemTime};

use ratv::{CompanionEvent, MediaControlFlags, MrpVolumeState};
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;

use super::media::NowPlayingOut;
use super::power::PowerOut;
use super::text::TextFieldOut;
use crate::cli::{Via, WatchArgs, WatchEvent};
use crate::error::{CliError, Result};
use crate::output::Output;
use crate::session::Session;

const COMPANION_EVENTS: &[WatchEvent] = &[
    WatchEvent::NowPlaying,
    WatchEvent::Power,
    WatchEvent::Text,
    WatchEvent::MediaControls,
];
const AIRPLAY_EVENTS: &[WatchEvent] = &[WatchEvent::NowPlaying, WatchEvent::Volume];
/// How often `watch` checks that a Companion connection is still alive.
const COMPANION_PING: Duration = Duration::from_secs(30);
const PING_TIMEOUT: Duration = Duration::from_secs(10);
/// How long to let AirPlay state arrive before the first events.
const AIRPLAY_SETTLE: Duration = Duration::from_millis(1500);

#[derive(Serialize)]
struct Envelope<'a, T: Serialize> {
    event: &'a str,
    time: String,
    data: &'a T,
}

#[derive(Serialize)]
struct MediaControlsOut {
    available: Vec<&'static str>,
}

impl From<MediaControlFlags> for MediaControlsOut {
    fn from(flags: MediaControlFlags) -> Self {
        let names = [
            (MediaControlFlags::PLAY, "play"),
            (MediaControlFlags::PAUSE, "pause"),
            (MediaControlFlags::NEXT_TRACK, "next"),
            (MediaControlFlags::PREVIOUS_TRACK, "previous"),
            (MediaControlFlags::FAST_FORWARD, "fast-forward"),
            (MediaControlFlags::REWIND, "rewind"),
            (MediaControlFlags::VOLUME, "volume"),
            (MediaControlFlags::SKIP_FORWARD, "skip-forward"),
            (MediaControlFlags::SKIP_BACKWARD, "skip-backward"),
        ];
        Self {
            available: names
                .into_iter()
                .filter(|(flag, _)| flags.contains(*flag))
                .map(|(_, name)| name)
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct VolumeOut {
    available: bool,
    volume: Option<u8>,
}

impl From<&MrpVolumeState> for VolumeOut {
    fn from(v: &MrpVolumeState) -> Self {
        Self {
            available: v.available,
            volume: v.volume.map(|l| (l.clamp(0.0, 1.0) * 100.0).round() as u8),
        }
    }
}

struct Emitter {
    out: Output,
    events: Vec<WatchEvent>,
}

impl Emitter {
    fn emit<T: Serialize>(
        &self,
        kind: WatchEvent,
        data: &T,
        summary: impl FnOnce() -> String,
    ) -> Result<()> {
        if !self.events.contains(&kind) {
            return Ok(());
        }
        let name = event_name(kind);
        if self.out.json {
            self.out.json(&Envelope {
                event: name,
                time: humantime::format_rfc3339_millis(SystemTime::now()).to_string(),
                data,
            })
        } else {
            self.out.line(format!("{name}: {}", summary()))
        }
    }
}

fn event_name(kind: WatchEvent) -> &'static str {
    match kind {
        WatchEvent::NowPlaying => "now-playing",
        WatchEvent::Power => "power",
        WatchEvent::Text => "text",
        WatchEvent::MediaControls => "media-controls",
        WatchEvent::Volume => "volume",
    }
}

pub async fn run(session: &Session<'_>, args: &WatchArgs) -> Result<()> {
    let via = args.via.via;
    let supported = match via {
        Via::Companion => COMPANION_EVENTS,
        Via::Airplay => AIRPLAY_EVENTS,
    };
    let events = if args.events.is_empty() {
        supported.to_vec()
    } else {
        for event in &args.events {
            if !supported.contains(event) {
                let other = if via == Via::Companion {
                    "airplay"
                } else {
                    "companion"
                };
                return Err(CliError::Usage(format!(
                    "{} events need --via {other}",
                    event_name(*event)
                )));
            }
        }
        args.events.clone()
    };
    let emitter = Emitter {
        out: session.ctx().out,
        events,
    };
    let stream = async {
        match via {
            Via::Companion => watch_companion(session, &emitter).await,
            Via::Airplay => watch_airplay(session, &emitter).await,
        }
    };
    tokio::select! {
        result = stream => result,
        () = shutdown_signal() => Ok(()),
    }
}

async fn watch_companion(session: &Session<'_>, emitter: &Emitter) -> Result<()> {
    let client = session.companion().await?;
    let mut rx = client.subscribe();

    let power = PowerOut::from(client.power_state().await?);
    emitter.emit(WatchEvent::Power, &power, || power.state.to_string())?;
    let np = client
        .fetch_now_playing_info()
        .await?
        .map_or_else(NowPlayingOut::idle, |np| NowPlayingOut::from_companion(&np));
    emitter.emit(WatchEvent::NowPlaying, &np, || np.summary())?;
    let controls = MediaControlsOut::from(client.fetch_media_control_status().await?);
    emitter.emit(WatchEvent::MediaControls, &controls, || {
        controls.available.join(",")
    })?;
    let text = client
        .current_text_input()
        .map_or_else(TextFieldOut::unfocused, |s| TextFieldOut::from_session(&s));
    emitter.emit(WatchEvent::Text, &text, || text.summary())?;

    // Companion has no keepalive, so a device that drops off the network would
    // otherwise leave the stream silent forever. Ping it now and then.
    let mut ping =
        tokio::time::interval_at(tokio::time::Instant::now() + COMPANION_PING, COMPANION_PING);
    loop {
        let received = tokio::select! {
            received = rx.recv() => received,
            _ = ping.tick() => {
                match tokio::time::timeout(PING_TIMEOUT, client.power_state()).await {
                    Ok(Ok(_)) => continue,
                    Ok(Err(err)) => return Err(CliError::from(err).context("Companion keepalive")),
                    Err(_) => return Err(CliError::Connection(
                        "Companion keepalive: the Apple TV stopped responding".into(),
                    )),
                }
            }
        };
        let event = match received {
            Ok(event) => event,
            Err(RecvError::Lagged(n)) => {
                tracing::warn!(skipped = n, "fell behind; some events were dropped");
                continue;
            }
            Err(RecvError::Closed) => {
                return Err(CliError::Connection("Companion connection closed".into()));
            }
        };
        match event {
            CompanionEvent::PowerState(state) => {
                let power = PowerOut::from(state);
                emitter.emit(WatchEvent::Power, &power, || power.state.to_string())?;
            }
            CompanionEvent::NowPlayingUpdated(np) => {
                let np = NowPlayingOut::from_companion(&np);
                emitter.emit(WatchEvent::NowPlaying, &np, || np.summary())?;
            }
            CompanionEvent::MediaControlFlags(flags) => {
                let controls = MediaControlsOut::from(flags);
                emitter.emit(WatchEvent::MediaControls, &controls, || {
                    controls.available.join(",")
                })?;
            }
            CompanionEvent::TextInputStarted(s) | CompanionEvent::TextInputUpdated(s) => {
                let text = TextFieldOut::from_session(&s);
                emitter.emit(WatchEvent::Text, &text, || text.summary())?;
            }
            CompanionEvent::TextInputStopped => {
                let text = TextFieldOut::unfocused();
                emitter.emit(WatchEvent::Text, &text, || text.summary())?;
            }
            CompanionEvent::Disconnected(reason) => {
                return Err(CliError::Connection(format!(
                    "Companion connection closed: {reason}"
                )));
            }
            _ => {}
        }
    }
}

async fn watch_airplay(session: &Session<'_>, emitter: &Emitter) -> Result<()> {
    let client = session.airplay().await?;
    let mut np_rx = client.now_playing_watch();
    let mut vol_rx = client.volume_watch();
    let closed = || CliError::Connection("AirPlay session closed".into());

    let emit_np = |np: &ratv::NowPlaying| {
        let np = NowPlayingOut::from_mrp(np);
        emitter.emit(WatchEvent::NowPlaying, &np, || np.summary())
    };
    let emit_vol = |v: &MrpVolumeState| {
        let v = VolumeOut::from(v);
        emitter.emit(WatchEvent::Volume, &v, || {
            v.volume
                .map_or_else(|| "unavailable".into(), |n| n.to_string())
        })
    };
    // State arrives in pieces right after connecting; don't report defaults.
    let _ = tokio::time::timeout(AIRPLAY_SETTLE, np_rx.changed()).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    emit_np(&np_rx.borrow_and_update())?;
    emit_vol(&vol_rx.borrow_and_update())?;
    loop {
        tokio::select! {
            changed = np_rx.changed() => {
                changed.map_err(|_| closed())?;
                let np = np_rx.borrow_and_update().clone();
                emit_np(&np)?;
            }
            changed = vol_rx.changed() => {
                changed.map_err(|_| closed())?;
                let v = vol_rx.borrow_and_update().clone();
                emit_vol(&v)?;
            }
        }
    }
}

/// Resolve on Ctrl-C or SIGTERM.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(term) => term,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
