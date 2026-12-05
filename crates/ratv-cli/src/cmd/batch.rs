//! `ratv batch`.

use std::io::Read;

use clap::Parser;

use super::{run_action, text};
use crate::cli::{BatchArgs, BatchCommand, BatchLine};
use crate::error::{CliError, Result};
use crate::session::{Context, Session};

/// A parsed script line with its 1-based line number.
#[derive(Debug)]
struct Step {
    line: usize,
    command: BatchCommand,
}

pub async fn run(ctx: &Context, args: &BatchArgs) -> Result<()> {
    let script = read_script(args)?;
    let mut steps = parse(&script)?;
    fill_stdin_placeholder(&mut steps, args.file.is_none())?;
    let session = Session::new(ctx);
    let result = execute(&session, &steps, args.keep_going).await;
    session.close().await;
    result
}

fn read_script(args: &BatchArgs) -> Result<String> {
    match &args.file {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| CliError::Usage(format!("cannot read {}: {e}", path.display()))),
        None => {
            let mut script = String::new();
            std::io::stdin()
                .read_to_string(&mut script)
                .map_err(|e| CliError::Other(format!("cannot read stdin: {e}")))?;
            Ok(script)
        }
    }
}

/// Parse every line up front so a typo fails before anything runs.
fn parse(script: &str) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    for (i, raw) in script.lines().enumerate() {
        let line = i + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let words = shlex::split(trimmed)
            .ok_or_else(|| CliError::Usage(format!("line {line}: unbalanced quotes")))?;
        let parsed = BatchLine::try_parse_from(&words).map_err(|e| {
            let message = e.to_string();
            let first = message.lines().next().unwrap_or_default();
            CliError::Usage(format!(
                "line {line}: {}",
                first.trim_start_matches("error: ")
            ))
        })?;
        steps.push(Step {
            line,
            command: parsed.command,
        });
    }
    Ok(steps)
}

/// Read stdin for a `text set -`/`text type -` line before connecting. Only
/// one line may use it, and only when the script itself isn't on stdin.
fn fill_stdin_placeholder(steps: &mut [Step], script_on_stdin: bool) -> Result<()> {
    let mut lines = steps.iter_mut().filter_map(|step| match &mut step.command {
        BatchCommand::Action(action) => text::stdin_placeholder(action).map(|t| (step.line, t)),
        BatchCommand::Sleep { .. } => None,
    });
    let Some((line, text)) = lines.next() else {
        return Ok(());
    };
    if script_on_stdin {
        return Err(CliError::Usage(format!(
            "line {line}: `-` reads stdin, but the script is on stdin; pass the script as a file"
        )));
    }
    if let Some((second, _)) = lines.next() {
        return Err(CliError::Usage(format!(
            "line {second}: only one line can read stdin with `-`"
        )));
    }
    *text = text::read_stdin()?;
    Ok(())
}

async fn execute(session: &Session<'_>, steps: &[Step], keep_going: bool) -> Result<()> {
    let mut first_failure = None;
    for step in steps {
        let result = match &step.command {
            BatchCommand::Sleep { duration } => {
                tokio::time::sleep(*duration).await;
                Ok(())
            }
            BatchCommand::Action(action) => run_action(session, action).await,
        };
        let Err(err) = result else { continue };
        if matches!(err, CliError::BrokenPipe) {
            return Err(err);
        }
        let err = with_line(err, step.line);
        if !keep_going {
            return Err(err);
        }
        eprintln!("ratv: {err}");
        first_failure.get_or_insert(err.exit_code());
    }
    match first_failure {
        Some(code) => Err(CliError::Exit(code)),
        None => Ok(()),
    }
}

fn with_line(err: CliError, line: usize) -> CliError {
    let wrap = |m: String| format!("line {line}: {m}");
    match err {
        CliError::Other(m) => CliError::Other(wrap(m)),
        CliError::Usage(m) => CliError::Usage(wrap(m)),
        CliError::NotFound(m) => CliError::NotFound(wrap(m)),
        CliError::NotPaired(m) => CliError::NotPaired(wrap(m)),
        CliError::Connection(m) => CliError::Connection(wrap(m)),
        CliError::Remote(m) => CliError::Remote(wrap(m)),
        CliError::Precondition(m) => CliError::Precondition(wrap(m)),
        other @ (CliError::BrokenPipe | CliError::Exit(_)) => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Action;

    #[test]
    fn parses_scripts() {
        let steps = parse(
            "# open the app\n\napp launch 'com.example.App'\nsleep 2s\n  press down select --hold 1s\n",
        )
        .unwrap();
        let lines: Vec<_> = steps.iter().map(|s| s.line).collect();
        assert_eq!(lines, [3, 4, 5]);
        assert!(matches!(
            steps[0].command,
            BatchCommand::Action(Action::App(_))
        ));
        assert!(matches!(steps[1].command, BatchCommand::Sleep { .. }));
        assert!(matches!(
            steps[2].command,
            BatchCommand::Action(Action::Press(_))
        ));
    }

    #[test]
    fn reports_bad_lines() {
        let err = parse("press up\npress sideways\n").unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().starts_with("line 2: "), "{err}");

        let err = parse("text set 'unterminated\n").unwrap_err();
        assert_eq!(err.to_string(), "line 1: unbalanced quotes");

        assert!(parse("watch\n").is_err());
    }

    #[test]
    fn stdin_placeholders() {
        let mut steps = parse("text set -\n").unwrap();
        let err = fill_stdin_placeholder(&mut steps, true).unwrap_err();
        assert!(err.to_string().starts_with("line 1: "), "{err}");

        let mut steps = parse("text set -\npress up\ntext type - --submit\n").unwrap();
        let err = fill_stdin_placeholder(&mut steps, false).unwrap_err();
        assert!(err.to_string().starts_with("line 3: "), "{err}");

        let mut steps = parse("text set literal\n").unwrap();
        fill_stdin_placeholder(&mut steps, true).unwrap();
    }
}
