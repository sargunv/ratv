//! `ratv device`.

use serde::Serialize;

use crate::cli::{DeviceCommand, Via};
use crate::config::{Config, DeviceEntry};
use crate::error::{CliError, Result};
use crate::output::cell;
use crate::session::{Context, Target};

#[derive(Serialize)]
struct DeviceOut<'a> {
    alias: &'a str,
    name: &'a str,
    id: Option<&'a str>,
    host: Option<&'a str>,
    model: Option<&'a str>,
    companion: bool,
    airplay: bool,
    default: bool,
}

impl<'a> DeviceOut<'a> {
    fn new(config: &Config, alias: &'a str, d: &'a DeviceEntry) -> Self {
        Self {
            alias,
            name: &d.name,
            id: d.id.as_deref(),
            host: d.host.as_deref(),
            model: d.model.as_deref(),
            companion: d.companion_credentials.is_some(),
            airplay: d.airplay_credentials.is_some(),
            default: config.default.as_deref() == Some(alias),
        }
    }

    fn protocols(&self) -> String {
        let p: Vec<_> = [(self.companion, "companion"), (self.airplay, "airplay")]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .collect();
        if p.is_empty() {
            "-".into()
        } else {
            p.join(",")
        }
    }
}

pub fn run(ctx: &Context, cmd: &DeviceCommand) -> Result<()> {
    let mut config = ctx.load_config()?;
    match cmd {
        DeviceCommand::List => list(ctx, &config),
        DeviceCommand::Show { alias } => {
            let alias = match alias {
                Some(alias) => existing(&config, alias)?.to_string(),
                None => Target::resolve(ctx)?.alias.ok_or_else(|| {
                    CliError::Usage("--host targets are not saved devices".into())
                })?,
            };
            show(ctx, &config, &alias)
        }
        DeviceCommand::Default { alias } => {
            config.default = Some(existing(&config, alias)?.to_string());
            config.save(&ctx.paths.config)
        }
        DeviceCommand::Rename { alias, new_alias } => {
            let alias = existing(&config, alias)?.to_string();
            if config.devices.contains_key(new_alias) {
                return Err(CliError::Usage(format!("{new_alias:?} is already in use")));
            }
            if new_alias.trim().is_empty() {
                return Err(CliError::Usage("the new alias is empty".into()));
            }
            let entry = config.devices.remove(&alias).expect("checked above");
            config.devices.insert(new_alias.clone(), entry);
            if config.default.as_deref() == Some(alias.as_str()) {
                config.default = Some(new_alias.clone());
            }
            config.save(&ctx.paths.config)
        }
        DeviceCommand::Forget { alias, protocol } => {
            let alias = existing(&config, alias)?.to_string();
            let entry = config.devices.get_mut(&alias).expect("checked above");
            match protocol {
                Some(Via::Companion) => entry.companion_credentials = None,
                Some(Via::Airplay) => entry.airplay_credentials = None,
                None => {}
            }
            if protocol.is_none()
                || (entry.companion_credentials.is_none() && entry.airplay_credentials.is_none())
            {
                config.devices.remove(&alias);
                if config.default.as_deref() == Some(alias.as_str()) {
                    config.default = None;
                }
            }
            config.save(&ctx.paths.config)?;
            eprintln!(
                "Forgot {alias}. To remove the pairing on the Apple TV too, use Settings > Remotes and Devices."
            );
            Ok(())
        }
    }
}

/// Resolve a user-supplied alias, name, or id to the stored alias.
fn existing<'a>(config: &'a Config, query: &str) -> Result<&'a str> {
    config
        .find(query)?
        .map(|(alias, _)| alias.as_str())
        .ok_or_else(|| CliError::Usage(format!("no paired device matches {query:?}")))
}

fn list(ctx: &Context, config: &Config) -> Result<()> {
    let devices: Vec<_> = config
        .devices
        .iter()
        .map(|(alias, d)| DeviceOut::new(config, alias, d))
        .collect();
    if ctx.out.json {
        return ctx.out.json(&devices);
    }
    let rows: Vec<_> = devices
        .iter()
        .map(|d| {
            vec![
                d.alias.to_string(),
                d.name.to_string(),
                cell(d.id),
                cell(d.model),
                d.protocols(),
                if d.default { "*".into() } else { String::new() },
            ]
        })
        .collect();
    ctx.out.table(
        &["ALIAS", "NAME", "ID", "MODEL", "PAIRED", "DEFAULT"],
        &rows,
    )
}

fn show(ctx: &Context, config: &Config, alias: &str) -> Result<()> {
    let entry = &config.devices[alias];
    let d = DeviceOut::new(config, alias, entry);
    if ctx.out.json {
        return ctx.out.json(&d);
    }
    ctx.out.fields(&[
        ("alias", Some(d.alias.to_string())),
        ("name", Some(d.name.to_string())),
        ("id", d.id.map(Into::into)),
        ("host", d.host.map(Into::into)),
        ("model", d.model.map(Into::into)),
        ("paired", Some(d.protocols())),
        ("default", Some(d.default.to_string())),
    ])
}
