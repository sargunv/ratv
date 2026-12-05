//! `ratv scan`.

use std::net::IpAddr;

use ratv::discovery::{DiscoveredAtv, discover};
use serde::Serialize;

use crate::cli::ScanArgs;
use crate::config::{self, Config, Endpoint};
use crate::error::Result;
use crate::output::cell;
use crate::session::Context;

#[derive(Serialize)]
struct ScanOut<'a> {
    name: &'a str,
    id: Option<&'a str>,
    host: &'a str,
    address: Option<IpAddr>,
    model: Option<&'a str>,
    companion_port: Option<u16>,
    airplay_port: Option<u16>,
    /// Alias of the matching paired device.
    paired: Option<&'a str>,
}

pub async fn run(ctx: &Context, args: &ScanArgs) -> Result<()> {
    let mut devices = discover(args.wait).await?;
    devices.sort_by_cached_key(|d| (d.name.to_lowercase(), d.host.clone()));
    let config = ctx.load_config()?;
    remember_endpoints(ctx, &config, &devices);
    if !args.all {
        devices.retain(is_apple_tv);
    }

    let paired = |d: &DiscoveredAtv| {
        d.device_id
            .as_deref()
            .and_then(|id| config.alias_for_id(id))
            .map(String::as_str)
    };
    if ctx.out.json {
        let rows: Vec<_> = devices
            .iter()
            .map(|d| ScanOut {
                name: &d.name,
                id: d.device_id.as_deref(),
                host: &d.host,
                address: d.ip,
                model: d.model.as_deref(),
                companion_port: d.companion_port,
                airplay_port: d.airplay_port,
                paired: paired(d),
            })
            .collect();
        return ctx.out.json(&rows);
    }
    let rows: Vec<_> = devices
        .iter()
        .map(|d| {
            vec![
                d.name.clone(),
                cell(d.device_id.as_deref()),
                cell(d.ip),
                cell(d.model.as_deref()),
                cell(d.companion_port),
                cell(d.airplay_port),
                cell(paired(d)),
            ]
        })
        .collect();
    ctx.out.table(
        &[
            "NAME",
            "ID",
            "ADDRESS",
            "MODEL",
            "COMPANION",
            "AIRPLAY",
            "PAIRED",
        ],
        &rows,
    )
}

/// Whether a discovered device is an Apple TV (Macs also advertise Companion
/// Link, and speakers advertise AirPlay).
pub fn is_apple_tv(d: &DiscoveredAtv) -> bool {
    d.model.as_deref().is_some_and(|m| m.starts_with("AppleTV"))
}

/// Refresh cached endpoints for paired devices seen in the scan.
fn remember_endpoints(ctx: &Context, config: &Config, devices: &[DiscoveredAtv]) {
    for d in devices {
        let Some(id) = d.device_id.as_deref() else {
            continue;
        };
        if config.alias_for_id(id).is_some() {
            config::store_endpoint(
                &ctx.paths,
                id,
                &Endpoint {
                    address: d.ip,
                    companion_port: d.companion_port,
                    airplay_port: d.airplay_port,
                },
            );
        }
    }
}
