//! `ratv pair`.

use std::io::{self, BufRead, IsTerminal, Write};
use std::time::Duration;

use ratv::discovery::{DiscoveredAtv, discover, discover_first};
use ratv::{AirPlayPairing, CompanionPairing, HapCredentials};
use serde::Serialize;

use super::scan::is_apple_tv;
use crate::cli::{PairArgs, PairProtocol};
use crate::config::{self, Config, DeviceEntry, Endpoint, slugify};
use crate::error::{CliError, Result};
use crate::session::{Context, Target};

/// How long to listen when choosing among all devices.
const SCAN_WAIT: Duration = Duration::from_secs(3);
/// Time allowed to type the PIN.
const PIN_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Serialize, Default)]
struct PrintedCredentials {
    companion_credentials: Option<String>,
    airplay_credentials: Option<String>,
}

pub async fn run(ctx: &Context, args: &PairArgs) -> Result<()> {
    let device = find_device(ctx).await?;
    let protocols: &[PairProtocol] = match args.protocol {
        PairProtocol::All => &[PairProtocol::Companion, PairProtocol::Airplay],
        PairProtocol::Companion => &[PairProtocol::Companion],
        PairProtocol::Airplay => &[PairProtocol::Airplay],
    };
    let ip = device.ip.ok_or_else(|| {
        CliError::NotFound(format!("no address was advertised for {}", device.name))
    })?;
    let host = ip.to_string();

    let mut printed = PrintedCredentials::default();
    let mut alias = None;
    for protocol in protocols {
        let creds = match protocol {
            PairProtocol::Companion => {
                let port = device.companion_port.ok_or_else(|| {
                    CliError::NotFound(format!("{} does not advertise Companion Link", device.name))
                })?;
                let pairing = ctx
                    .timed("starting Companion pairing", async {
                        Ok(CompanionPairing::start(&host, port).await?)
                    })
                    .await?;
                let pin = prompt_pin(&device.name, "Companion Link").await?;
                ctx.timed("finishing Companion pairing", async {
                    pairing
                        .finish(&pin, &args.client_name)
                        .await
                        .map_err(pin_error)
                })
                .await?
            }
            PairProtocol::Airplay => {
                let port = device.airplay_port.ok_or_else(|| {
                    CliError::NotFound(format!("{} does not advertise AirPlay", device.name))
                })?;
                let pairing = ctx
                    .timed("starting AirPlay pairing", async {
                        Ok(AirPlayPairing::start(&host, port).await?)
                    })
                    .await?;
                let pin = prompt_pin(&device.name, "AirPlay").await?;
                ctx.timed("finishing AirPlay pairing", async {
                    pairing.finish(&pin).await.map_err(|e| match e {
                        ratv::airplay::Error::Hap(e) => pin_error(ratv::companion::Error::Hap(e)),
                        other => other.into(),
                    })
                })
                .await?
            }
            PairProtocol::All => unreachable!("expanded above"),
        };
        if args.print {
            let slot = match protocol {
                PairProtocol::Companion => &mut printed.companion_credentials,
                _ => &mut printed.airplay_credentials,
            };
            *slot = Some(creds.to_credential_string());
        } else {
            // Save after each protocol so one failure doesn't lose the other.
            alias = Some(save(
                ctx,
                args,
                alias.as_deref(),
                &device,
                *protocol,
                &creds,
            )?);
        }
    }

    if args.print {
        if ctx.out.json {
            return ctx.out.json(&printed);
        }
        for (name, creds) in [
            ("companion", &printed.companion_credentials),
            ("airplay", &printed.airplay_credentials),
        ] {
            if let Some(creds) = creds {
                ctx.out.line(format!("{name}\t{creds}"))?;
            }
        }
    } else if let Some(alias) = alias {
        eprintln!("Paired with {} and saved it as {alias:?}.", device.name);
    }
    Ok(())
}

fn pin_error(err: ratv::companion::Error) -> CliError {
    match err {
        ratv::companion::Error::Hap(e) => {
            CliError::NotPaired(format!("pairing failed; check the PIN and try again ({e})"))
        }
        other => other.into(),
    }
}

/// Find the device to pair: `--host`, `--device`, or a choice from a scan.
async fn find_device(ctx: &Context) -> Result<DiscoveredAtv> {
    let limit = ctx.global.timeout.min(Duration::from_secs(5));
    let conn = &ctx.global.connection;
    if let Some(device) = without_mdns(conn) {
        return Ok(device);
    }
    let target = if let Some(host) = &conn.host {
        Some(Target::bare(host.clone()))
    } else if let Some(query) = &ctx.global.device {
        let config = ctx.load_config()?;
        Some(match config.find(query)? {
            Some(_) => Target::resolve(ctx)?,
            // Not paired yet: match the query against names and hosts.
            None => Target::bare(query.clone()),
        })
    } else {
        None
    };

    if let Some(target) = target {
        let found = discover_first(limit, |d| {
            target.matches(d)
                && d.ip.is_some()
                && (d.companion_port.is_some() || d.airplay_port.is_some())
        })
        .await?;
        // Give the second service's records a moment to arrive.
        let found = match found {
            Some(d) if d.companion_port.is_none() || d.airplay_port.is_none() => {
                discover_first(Duration::from_millis(1500), |x| {
                    target.matches(x) && x.companion_port.is_some() && x.airplay_port.is_some()
                })
                .await?
                .or(Some(d))
            }
            other => other,
        };
        return found.ok_or_else(|| {
            CliError::NotFound(format!("{} was not found on the network", target.label))
        });
    }

    let mut devices = discover(SCAN_WAIT).await?;
    devices.retain(|d| d.ip.is_some() && is_apple_tv(d));
    devices.sort_by_cached_key(|d| d.name.to_lowercase());
    match devices.len() {
        0 => Err(CliError::NotFound(
            "no Apple TVs found; if mDNS is blocked, pass --host with --companion-port and --airplay-port".into(),
        )),
        1 => Ok(devices.remove(0)),
        n if io::stdin().is_terminal() => {
            for (i, d) in devices.iter().enumerate() {
                eprintln!(
                    "{:>2}) {} ({})",
                    i + 1,
                    d.name,
                    d.model.as_deref().unwrap_or("unknown model")
                );
            }
            let choice = prompt(&format!("Pair with which device? [1-{n}] "))?;
            let index = choice
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|i| (1..=n).contains(i))
                .ok_or_else(|| CliError::Usage(format!("invalid choice {choice:?}")))?;
            Ok(devices.remove(index - 1))
        }
        _ => Err(CliError::Usage(
            "several devices found; pick one with --device NAME (see `ratv scan`)".into(),
        )),
    }
}

async fn prompt_pin(device: &str, protocol: &str) -> Result<String> {
    let question = format!("Enter the PIN shown on {device} for {protocol}: ");
    let pin = tokio::time::timeout(
        PIN_TIMEOUT,
        tokio::task::spawn_blocking(move || prompt(&question)),
    )
    .await
    .map_err(|_| CliError::Usage("no PIN entered".into()))?
    .map_err(|e| CliError::Other(e.to_string()))??;
    let pin = pin.trim().to_string();
    if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CliError::Usage(format!(
            "expected a 4-digit PIN, got {pin:?}"
        )));
    }
    Ok(pin)
}

/// With `--host <IP>` and explicit ports, pair without asking mDNS.
fn without_mdns(conn: &crate::cli::ConnectionArgs) -> Option<DiscoveredAtv> {
    let ip: std::net::IpAddr = conn.host.as_deref()?.parse().ok()?;
    if conn.companion_port.is_none() && conn.airplay_port.is_none() {
        return None;
    }
    Some(DiscoveredAtv {
        name: ip.to_string(),
        host: ip.to_string(),
        ip: Some(ip),
        companion_port: conn.companion_port,
        airplay_port: conn.airplay_port,
        ..Default::default()
    })
}

/// Ask on stderr and read one line from stdin.
fn prompt(question: &str) -> Result<String> {
    eprint!("{question}");
    io::stderr().flush()?;
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line)? == 0 {
        return Err(CliError::Usage(
            "stdin closed before an answer was given".into(),
        ));
    }
    Ok(line)
}

/// Store new credentials, returning the device's alias.
fn save(
    ctx: &Context,
    args: &PairArgs,
    saved_as: Option<&str>,
    device: &DiscoveredAtv,
    protocol: PairProtocol,
    creds: &HapCredentials,
) -> Result<String> {
    let mut config = ctx.load_config()?;
    let alias = match saved_as {
        Some(alias) => alias.to_string(),
        None => choose_alias(&config, args.alias.as_deref(), device)?,
    };
    // Re-pairing under a new alias moves the existing entry.
    if let Some(old) = device
        .device_id
        .as_deref()
        .and_then(|id| config.alias_for_id(id))
        .filter(|old| **old != alias)
        .cloned()
    {
        let entry = config.devices.remove(&old).expect("alias_for_id found it");
        config.devices.insert(alias.clone(), entry);
        if config.default.as_deref() == Some(old.as_str()) {
            config.default = Some(alias.clone());
        }
    }
    let entry = config
        .devices
        .entry(alias.clone())
        .or_insert_with(DeviceEntry::default);
    entry.name = device.name.clone();
    entry.id = device.device_id.clone().or(entry.id.take());
    entry.host = Some(device.host.clone());
    entry.model = device.model.clone().or(entry.model.take());
    let creds = Some(creds.to_credential_string());
    match protocol {
        PairProtocol::Companion => entry.companion_credentials = creds,
        _ => entry.airplay_credentials = creds,
    }
    if config.default.is_none() {
        config.default = Some(alias.clone());
    }
    config.save(&ctx.paths.config)?;
    config::store_endpoint(
        &ctx.paths,
        device.device_id.as_deref().unwrap_or(&alias),
        &Endpoint {
            address: device.ip,
            companion_port: device.companion_port,
            airplay_port: device.airplay_port,
        },
    );
    Ok(alias)
}

/// Use the requested alias unless another device holds it, else keep the
/// alias of an already-paired device, else derive a unique one from its name.
fn choose_alias(
    config: &Config,
    requested: Option<&str>,
    device: &DiscoveredAtv,
) -> Result<String> {
    let existing = device
        .device_id
        .as_deref()
        .and_then(|id| config.alias_for_id(id));
    if let Some(alias) = requested {
        let alias = alias.trim();
        if alias.is_empty() {
            return Err(CliError::Usage("--alias is empty".into()));
        }
        if config.devices.contains_key(alias) && existing.map(String::as_str) != Some(alias) {
            return Err(CliError::Usage(format!(
                "alias {alias:?} belongs to another device; choose another or `ratv device forget {alias}` first"
            )));
        }
        return Ok(alias.to_string());
    }
    if let Some(alias) = existing {
        return Ok(alias.clone());
    }
    let base = slugify(&device.name);
    let mut alias = base.clone();
    let mut n = 2;
    while config.devices.contains_key(&alias) {
        alias = format!("{base}-{n}");
        n += 1;
    }
    Ok(alias)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_selection() {
        let device = DiscoveredAtv {
            name: "Living Room".into(),
            device_id: Some("AA:BB:CC:DD:EE:FF".into()),
            ..Default::default()
        };
        let mut config = Config::default();
        assert_eq!(choose_alias(&config, None, &device).unwrap(), "living-room");
        assert_eq!(choose_alias(&config, Some("lr"), &device).unwrap(), "lr");

        config
            .devices
            .insert("living-room".into(), DeviceEntry::default());
        assert_eq!(
            choose_alias(&config, None, &device).unwrap(),
            "living-room-2"
        );
        // Another device's alias can't be taken over.
        assert!(choose_alias(&config, Some("living-room"), &device).is_err());

        config.devices.insert(
            "tv".into(),
            DeviceEntry {
                id: Some("aa:bb:cc:dd:ee:ff".into()),
                ..Default::default()
            },
        );
        assert_eq!(choose_alias(&config, None, &device).unwrap(), "tv");
        assert_eq!(choose_alias(&config, Some("tv"), &device).unwrap(), "tv");
        assert_eq!(choose_alias(&config, Some("den"), &device).unwrap(), "den");
    }
}
