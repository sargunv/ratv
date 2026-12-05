//! `ratv app`.

use serde::Serialize;

use crate::cli::{AppCommand, LaunchArgs};
use crate::error::{CliError, Result};
use crate::session::Session;

#[derive(Serialize)]
struct AppOut<'a> {
    bundle_id: &'a str,
    name: &'a str,
}

pub async fn run(session: &Session<'_>, cmd: &AppCommand) -> Result<()> {
    match cmd {
        AppCommand::List => list(session).await,
        AppCommand::Launch(args) => launch(session, args).await,
    }
}

async fn list(session: &Session<'_>) -> Result<()> {
    let mut apps = session.companion().await?.app_list().await?;
    apps.sort_by_cached_key(|a| (a.name.to_lowercase(), a.bundle_id.clone()));
    let out = &session.ctx().out;
    if out.json {
        let apps: Vec<_> = apps
            .iter()
            .map(|a| AppOut {
                bundle_id: &a.bundle_id,
                name: &a.name,
            })
            .collect();
        return out.json(&apps);
    }
    let rows: Vec<_> = apps
        .into_iter()
        .map(|a| vec![a.bundle_id, a.name])
        .collect();
    out.table(&["BUNDLE ID", "NAME"], &rows)
}

async fn launch(session: &Session<'_>, args: &LaunchArgs) -> Result<()> {
    let target = launch_target(args)?;
    session.companion().await?.launch_app(target).await?;
    Ok(())
}

/// The Companion API opens values containing `://` as URLs and launches
/// everything else as a bundle id, so validate explicit flags against that.
fn launch_target(args: &LaunchArgs) -> Result<&str> {
    if let Some(url) = &args.url {
        if !url.contains("://") {
            return Err(CliError::Usage(format!(
                "--url needs a scheme, e.g. https://… (got {url:?})"
            )));
        }
        return Ok(url);
    }
    if let Some(id) = &args.bundle_id {
        if id.contains("://") {
            return Err(CliError::Usage(format!(
                "{id:?} looks like a URL; use --url"
            )));
        }
        return Ok(id);
    }
    args.target
        .as_deref()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| CliError::Usage("give a bundle id or URL to launch".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(target: Option<&str>, bundle_id: Option<&str>, url: Option<&str>) -> LaunchArgs {
        LaunchArgs {
            target: target.map(Into::into),
            bundle_id: bundle_id.map(Into::into),
            url: url.map(Into::into),
        }
    }

    #[test]
    fn launch_targets() {
        assert_eq!(
            launch_target(&args(Some("com.a.b"), None, None)).unwrap(),
            "com.a.b"
        );
        assert_eq!(
            launch_target(&args(None, None, Some("x://y"))).unwrap(),
            "x://y"
        );
        assert!(launch_target(&args(None, None, Some("com.a.b"))).is_err());
        assert!(launch_target(&args(None, Some("x://y"), None)).is_err());
    }
}
