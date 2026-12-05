//! `ratv`: control Apple TVs from the command line and from scripts.

mod cli;
mod cmd;
mod config;
mod error;
mod output;
mod session;

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use clap::{CommandFactory, Parser};
use tracing_subscriber::EnvFilter;

use crate::cli::{Cli, Command};
use crate::config::Paths;
use crate::error::{CliError, Result};
use crate::output::Output;
use crate::session::{Context, Session};

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.global.verbose);

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("ratv: cannot start async runtime: {err}");
            return ExitCode::from(1);
        }
    };
    let result = runtime.block_on(run(cli));
    // Don't wait on a PIN prompt thread that is still blocked reading stdin.
    runtime.shutdown_timeout(Duration::from_millis(100));

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if !matches!(err, CliError::BrokenPipe | CliError::Exit(_)) {
                eprintln!("ratv: {err}");
            }
            ExitCode::from(err.exit_code())
        }
    }
}

/// Log to stderr: warnings by default, more with each `-v`, or `RUST_LOG`.
fn init_logging(verbose: u8) {
    let level = match verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    let filter = match std::env::var("RUST_LOG") {
        Ok(spec) if !spec.is_empty() => EnvFilter::new(spec),
        _ => EnvFilter::new(level),
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(verbose > 1)
        .init();
}

/// Treat empty values (e.g. `RATV_HOST=`) as unset.
fn drop_empty(global: &mut cli::GlobalArgs) {
    let conn = &mut global.connection;
    for value in [
        &mut global.device,
        &mut conn.host,
        &mut conn.companion_credentials,
        &mut conn.airplay_credentials,
    ] {
        if value.as_deref().is_some_and(|v| v.trim().is_empty()) {
            *value = None;
        }
    }
    if global
        .config
        .as_ref()
        .is_some_and(|p| p.as_os_str().is_empty())
    {
        global.config = None;
    }
}

async fn run(mut cli: Cli) -> Result<()> {
    drop_empty(&mut cli.global);
    let ctx = Context {
        out: Output::new(cli.global.json),
        paths: Paths::resolve(cli.global.config.clone())?,
        global: cli.global,
    };
    match &cli.command {
        Command::Scan(args) => cmd::scan::run(&ctx, args).await,
        Command::Pair(args) => cmd::pair::run(&ctx, args).await,
        Command::Device(cmd) => cmd::device::run(&ctx, cmd),
        Command::Batch(args) => cmd::batch::run(&ctx, args).await,
        Command::Completions { shell } => {
            // Render to a buffer: clap_complete panics if stdout closes early.
            let mut script = Vec::new();
            clap_complete::generate(*shell, &mut Cli::command(), "ratv", &mut script);
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(&script)?;
            stdout.flush()?;
            Ok(())
        }
        Command::Watch(args) => {
            let session = Session::new(&ctx);
            let result = cmd::watch::run(&session, args).await;
            session.close().await;
            result
        }
        Command::Action(action) => {
            let mut action = action.clone();
            cmd::text::fill_from_stdin(&mut action)?;
            let session = Session::new(&ctx);
            let result = cmd::run_action(&session, &action).await;
            session.close().await;
            result
        }
    }
}
