//! `ratv press`.

use crate::cli::PressArgs;
use crate::error::Result;
use crate::session::Session;

pub async fn run(session: &Session<'_>, args: &PressArgs) -> Result<()> {
    let client = session.companion().await?;
    let hold_ms = u64::try_from(args.hold.as_millis()).unwrap_or(u64::MAX);
    for (i, button) in args.buttons.iter().enumerate() {
        if i > 0 && !args.interval.is_zero() {
            tokio::time::sleep(args.interval).await;
        }
        if hold_ms == 0 {
            client.press_button((*button).into()).await?;
        } else {
            client
                .press_button_with_duration((*button).into(), hold_ms)
                .await?;
        }
    }
    Ok(())
}
