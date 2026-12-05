//! `ratv power`.

use ratv::PowerState;
use serde::Serialize;

use crate::cli::{PowerAction, PowerArgs};
use crate::error::Result;
use crate::session::Session;

/// Power state as printed by `ratv power` and `ratv watch`.
#[derive(Debug, Serialize)]
pub struct PowerOut {
    pub state: &'static str,
    pub on: bool,
}

impl From<PowerState> for PowerOut {
    fn from(state: PowerState) -> Self {
        Self {
            state: match state {
                PowerState::Unknown => "unknown",
                PowerState::Asleep => "asleep",
                PowerState::Screensaver => "screensaver",
                PowerState::Awake => "awake",
                PowerState::Idle => "idle",
            },
            on: state.is_awake(),
        }
    }
}

pub async fn run(session: &Session<'_>, args: &PowerArgs) -> Result<()> {
    let client = session.companion().await?;
    match args.action {
        None => {
            let state = PowerOut::from(client.power_state().await?);
            let out = &session.ctx().out;
            if out.json {
                out.json(&state)
            } else {
                out.line(state.state)
            }
        }
        Some(PowerAction::On) => Ok(client.wake().await?),
        Some(PowerAction::Off) => Ok(client.sleep().await?),
        Some(PowerAction::Toggle) => {
            if client.power_state().await?.is_awake() {
                Ok(client.sleep().await?)
            } else {
                Ok(client.wake().await?)
            }
        }
    }
}
