//! Command implementations.

mod app;
pub mod batch;
pub mod device;
mod media;
pub mod pair;
mod power;
mod press;
pub mod scan;
pub mod text;
pub mod watch;

use std::time::Duration;

use crate::cli::{Action, Via};
use crate::error::{CliError, Result};
use crate::session::{Session, with_timeout};

/// Run one device action. Connecting gets its own `--timeout` budget, and the
/// command gets another.
pub async fn run_action(session: &Session<'_>, action: &Action) -> Result<()> {
    session.connect(transport(action)?).await?;
    let ctx = session.ctx();
    // Deliberate waits are on top of the normal time limit.
    let extra = match action {
        Action::Text(args) => args.wait.unwrap_or_default(),
        Action::Press(args) => (args.hold + args.interval) * args.buttons.len() as u32,
        _ => Duration::ZERO,
    };
    let limit = ctx.global.timeout + extra;
    with_timeout(limit, "waiting for the Apple TV", dispatch(session, action)).await
}

/// The protocol an action uses, rejecting combinations that can't work.
fn transport(action: &Action) -> Result<Via> {
    Ok(match action {
        Action::Press(_) | Action::Text(_) | Action::App(_) | Action::Power(_) => Via::Companion,
        Action::Play(v)
        | Action::Pause(v)
        | Action::PlayPause(v)
        | Action::Next(v)
        | Action::Previous(v)
        | Action::NowPlaying(v) => v.via,
        Action::Stop(args) => {
            if args.via != Via::Airplay {
                return Err(CliError::Usage(
                    "stop is only available over AirPlay (--via airplay)".into(),
                ));
            }
            Via::Airplay
        }
        Action::Volume(args) => media::volume_transport(args)?,
    })
}

async fn dispatch(session: &Session<'_>, action: &Action) -> Result<()> {
    match action {
        Action::Press(args) => press::run(session, args).await,
        Action::Text(args) => text::run(session, args).await,
        Action::App(cmd) => app::run(session, cmd).await,
        Action::Play(v) => media::play(session, v.via).await,
        Action::Pause(v) => media::pause(session, v.via).await,
        Action::PlayPause(v) => media::play_pause(session, v.via).await,
        Action::Stop(_) => media::stop(session).await,
        Action::Next(v) => media::next(session, v.via).await,
        Action::Previous(v) => media::previous(session, v.via).await,
        Action::Volume(args) => media::volume(session, args).await,
        Action::Power(args) => power::run(session, args).await,
        Action::NowPlaying(v) => media::now_playing(session, v.via).await,
    }
}
