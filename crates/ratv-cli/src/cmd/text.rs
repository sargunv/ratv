//! `ratv text`.

use std::io::Read;
use std::time::Duration;

use ratv::{CompanionClient, CompanionEvent, TextInputSession};
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;

use crate::cli::{Action, TextArgs, TextCommand};
use crate::error::{CliError, Result};
use crate::session::Session;

/// A focused text field, as printed by `ratv text` and `ratv watch`.
#[derive(Debug, Serialize)]
pub struct TextFieldOut {
    pub focused: bool,
    pub text: Option<String>,
    pub secure: Option<bool>,
    pub title: Option<String>,
    pub prompt: Option<String>,
    pub app_id: Option<String>,
    pub app_name: Option<String>,
}

impl TextFieldOut {
    pub fn from_session(s: &TextInputSession) -> Self {
        Self {
            focused: true,
            text: Some(s.text.clone()),
            secure: Some(s.traits.is_secure),
            title: s.traits.title.clone(),
            prompt: s.traits.prompt.clone(),
            app_id: s.traits.bundle_id.clone(),
            app_name: s.traits.app_name.clone(),
        }
    }

    pub fn unfocused() -> Self {
        Self {
            focused: false,
            text: None,
            secure: None,
            title: None,
            prompt: None,
            app_id: None,
            app_name: None,
        }
    }

    /// One-line summary for text output.
    pub fn summary(&self) -> String {
        match (&self.text, &self.title) {
            (None, _) => "unfocused".into(),
            (Some(text), Some(title)) => format!("{title}: {text}"),
            (Some(text), None) => text.clone(),
        }
    }
}

pub async fn run(session: &Session<'_>, args: &TextArgs) -> Result<()> {
    let client = session.companion().await?;
    let field = focused_field(client, args.wait).await?;
    match &args.command {
        None => {
            let out = &session.ctx().out;
            let field = TextFieldOut::from_session(&field);
            if out.json {
                out.json(&field)
            } else {
                out.line(field.text.unwrap_or_default())
            }
        }
        Some(TextCommand::Set { text, submit }) => {
            client.text_input_set(text).await?;
            if *submit {
                client.text_input_submit().await?;
            }
            Ok(())
        }
        Some(TextCommand::Type { text, submit }) => {
            client.text_input_insert(text).await?;
            if *submit {
                client.text_input_submit().await?;
            }
            Ok(())
        }
        Some(TextCommand::Clear) => Ok(client.text_input_clear().await?),
        Some(TextCommand::Delete { count }) => {
            Ok(client.text_input_delete_backward(*count).await?)
        }
        Some(TextCommand::Submit) => Ok(client.text_input_submit().await?),
    }
}

/// Return the focused text field, waiting up to `wait` for one to appear.
async fn focused_field(
    client: &CompanionClient,
    wait: Option<Duration>,
) -> Result<TextInputSession> {
    let mut events = client.subscribe();
    if let Some(field) = client.text_input_refresh().await? {
        return Ok(field);
    }
    let none = || CliError::Precondition("no text field is focused on the Apple TV".into());
    let Some(wait) = wait else {
        return Err(none());
    };
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(CompanionEvent::TextInputStarted(s) | CompanionEvent::TextInputUpdated(s)) => {
                    return Ok(s);
                }
                Ok(CompanionEvent::Disconnected(reason)) => {
                    return Err(CliError::Connection(format!("connection closed: {reason}")));
                }
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => {
                    return Err(CliError::Connection("connection closed".into()));
                }
            },
            () = tokio::time::sleep_until(deadline) => return Err(none()),
        }
    }
}

/// The argument of `text set -` or `text type -`, which stands for stdin.
///
/// Reading text from stdin keeps secrets out of process listings and shell
/// history. Callers replace the placeholder before connecting.
pub fn stdin_placeholder(action: &mut Action) -> Option<&mut String> {
    match action {
        Action::Text(TextArgs {
            command: Some(TextCommand::Set { text, .. } | TextCommand::Type { text, .. }),
            ..
        }) if text == "-" => Some(text),
        _ => None,
    }
}

/// Replace a `-` text argument with stdin.
pub fn fill_from_stdin(action: &mut Action) -> Result<()> {
    if let Some(text) = stdin_placeholder(action) {
        *text = read_stdin()?;
    }
    Ok(())
}

/// Read stdin, dropping one trailing newline.
pub fn read_stdin() -> Result<String> {
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| CliError::Other(format!("cannot read stdin: {e}")))?;
    Ok(strip_newline(buf))
}

fn strip_newline(mut s: String) -> String {
    if s.ends_with('\n') {
        s.pop();
        if s.ends_with('\r') {
            s.pop();
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_one_newline() {
        assert_eq!(strip_newline("hunter2\n".into()), "hunter2");
        assert_eq!(strip_newline("a\r\n".into()), "a");
        assert_eq!(strip_newline("a\n\n".into()), "a\n");
        assert_eq!(strip_newline("a".into()), "a");
    }
}
