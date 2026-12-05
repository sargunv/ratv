//! Device selection and lazily opened protocol connections.
//!
//! Connecting has its own `--timeout` budget, separate from the command that
//! follows. Within it, a cached endpoint is probed with a plain TCP connect
//! first; if the probe or the handshake there fails, the device is looked up
//! again with mDNS and the handshake is retried at the address it reports.

use std::future::Future;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use ratv::discovery::{DiscoveredAtv, discover_first};
use ratv::{AirPlayMrpClient, CompanionClient, HapCredentials};
use tokio::net::TcpStream;
use tokio::sync::OnceCell;
use tokio::time::Instant;

use crate::cli::{GlobalArgs, Via};
use crate::config::{self, Config, Endpoint, Paths};
use crate::error::{CliError, Result};
use crate::output::Output;

/// Name this client reports to the Apple TV.
const CLIENT_NAME: &str = "ratv";
/// Default AirPlay port when none is known.
const DEFAULT_AIRPLAY_PORT: u16 = 7000;
/// Time allowed for the TCP probe of a cached endpoint. A stale port is
/// refused at once and a stale address goes unanswered, so this stays short.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Upper bound on mDNS lookups.
const DISCOVERY_LIMIT: Duration = Duration::from_secs(5);

/// Shared state for one invocation.
pub struct Context {
    pub global: GlobalArgs,
    pub out: Output,
    pub paths: Paths,
}

impl Context {
    pub fn load_config(&self) -> Result<Config> {
        Config::load(&self.paths.config)
    }

    /// Run `fut` with the global per-operation timeout.
    pub async fn timed<T>(&self, what: &str, fut: impl Future<Output = Result<T>>) -> Result<T> {
        with_timeout(self.global.timeout, what, fut).await
    }
}

pub async fn with_timeout<T>(
    limit: Duration,
    what: &str,
    fut: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(limit, fut)
        .await
        .map_err(|_| timed_out(limit, what))?
}

fn timed_out(limit: Duration, what: &str) -> CliError {
    CliError::Connection(format!(
        "timed out after {} {what}",
        humantime::format_duration(limit)
    ))
}

/// A host (IP or name) and TCP port.
type HostPort = (String, u16);

/// The device a command targets, with whatever is known about reaching it.
#[derive(Debug, Clone)]
pub struct Target {
    /// Display name for messages.
    pub label: String,
    /// Config alias, when the device is configured.
    pub alias: Option<String>,
    /// Stable device id.
    pub id: Option<String>,
    /// Hostname or IP given with --host, or the configured `.local` host.
    pub host: Option<String>,
    /// Whether `host` came from --host rather than the config.
    explicit_host: bool,
    /// Ports given on the command line.
    explicit_companion_port: Option<u16>,
    explicit_airplay_port: Option<u16>,
    /// Endpoint from the cache, if any.
    cached: Endpoint,
    companion_credentials: Option<String>,
    airplay_credentials: Option<String>,
}

impl Target {
    /// Pick the target from `--host`, `--device`, the default, or the only
    /// configured device, and apply command-line overrides. With `--host`,
    /// the config is not read at all.
    pub fn resolve(ctx: &Context) -> Result<Self> {
        let conn = &ctx.global.connection;
        let mut target = if let Some(host) = &conn.host {
            Self::bare(host.clone())
        } else {
            let config = ctx.load_config()?;
            let (alias, entry) = match &ctx.global.device {
                Some(query) => config.find(query)?.ok_or_else(|| {
                    CliError::Usage(format!(
                        "no paired device matches {query:?}; see `ratv device list` or pair with `ratv pair`"
                    ))
                })?,
                None => select_default(&config)?,
            };
            let cache = config::load_cache(&ctx.paths);
            let cached = cache
                .get(entry.id.as_deref().unwrap_or(alias))
                .cloned()
                .unwrap_or_default();
            Self {
                label: entry.name.clone(),
                alias: Some(alias.clone()),
                id: entry.id.clone(),
                host: entry.host.clone(),
                explicit_host: false,
                explicit_companion_port: None,
                explicit_airplay_port: None,
                cached,
                companion_credentials: entry.companion_credentials.clone(),
                airplay_credentials: entry.airplay_credentials.clone(),
            }
        };
        target.explicit_companion_port = conn.companion_port;
        target.explicit_airplay_port = conn.airplay_port;
        if conn.companion_credentials.is_some() {
            target.companion_credentials = conn.companion_credentials.clone();
        }
        if conn.airplay_credentials.is_some() {
            target.airplay_credentials = conn.airplay_credentials.clone();
        }
        Ok(target)
    }

    /// A target known only by host, e.g. from `--host`.
    pub fn bare(host: String) -> Self {
        Self {
            label: host.clone(),
            alias: None,
            id: None,
            host: Some(host),
            explicit_host: true,
            explicit_companion_port: None,
            explicit_airplay_port: None,
            cached: Endpoint::default(),
            companion_credentials: None,
            airplay_credentials: None,
        }
    }

    fn cache_key(&self) -> Option<&str> {
        self.id.as_deref().or(self.alias.as_deref())
    }

    /// Whether a discovered device is this target.
    pub fn matches(&self, d: &DiscoveredAtv) -> bool {
        if let (Some(id), Some(found)) = (&self.id, &d.device_id) {
            return id.eq_ignore_ascii_case(found);
        }
        let Some(host) = &self.host else {
            return false;
        };
        if let Ok(ip) = host.parse::<IpAddr>() {
            return d.ip == Some(ip);
        }
        let bare = |h: &str| {
            h.trim_end_matches('.')
                .trim_end_matches(".local")
                .to_string()
        };
        bare(host).eq_ignore_ascii_case(&bare(&d.host)) || d.name.eq_ignore_ascii_case(host)
    }

    /// Address to dial: an IP from --host, else the cached IP, else the hostname.
    fn dial_host(&self) -> Option<String> {
        let explicit_ip = self
            .host
            .as_deref()
            .filter(|h| self.explicit_host && h.parse::<IpAddr>().is_ok());
        explicit_ip
            .map(str::to_string)
            .or_else(|| self.cached.address.map(|a| a.to_string()))
            .or_else(|| self.host.clone())
    }

    /// Where to connect first: `(explicit, cached)` endpoints for `via`.
    fn endpoints(&self, via: Via) -> (Option<HostPort>, Option<HostPort>) {
        let host = self.dial_host();
        let (explicit_port, cached_port) = match via {
            Via::Companion => (self.explicit_companion_port, self.cached.companion_port),
            Via::Airplay => (
                self.explicit_airplay_port,
                Some(self.cached.airplay_port.unwrap_or(DEFAULT_AIRPLAY_PORT)),
            ),
        };
        let explicit = host.clone().zip(explicit_port);
        let cached = host.zip(cached_port);
        (explicit, cached)
    }

    fn creds(&self, via: Via) -> Result<HapCredentials> {
        let raw = match via {
            Via::Companion => &self.companion_credentials,
            Via::Airplay => &self.airplay_credentials,
        };
        let raw = raw.as_deref().ok_or_else(|| {
            CliError::NotPaired(format!(
                "{} is not paired for {}; run `ratv pair --protocol {}`",
                self.label,
                via.name(),
                via.flag()
            ))
        })?;
        Ok(HapCredentials::parse(raw)?)
    }
}

fn select_default(config: &Config) -> Result<(&String, &config::DeviceEntry)> {
    if let Some(alias) = &config.default {
        return config.devices.get_key_value(alias).ok_or_else(|| {
            CliError::Usage(format!(
                "default device {alias:?} is not configured; set one with `ratv device default`"
            ))
        });
    }
    let mut devices = config.devices.iter();
    match (devices.next(), devices.next()) {
        (Some(only), None) => Ok(only),
        (None, _) => Err(CliError::Usage(
            "no paired devices; run `ratv scan` and `ratv pair`, or pass --host".into(),
        )),
        (Some(_), Some(_)) => Err(CliError::Usage(
            "several devices are paired; pick one with --device or `ratv device default`".into(),
        )),
    }
}

impl Via {
    pub fn name(self) -> &'static str {
        match self {
            Self::Companion => "Companion Link",
            Self::Airplay => "AirPlay",
        }
    }

    pub fn flag(self) -> &'static str {
        match self {
            Self::Companion => "companion",
            Self::Airplay => "airplay",
        }
    }
}

/// Lazily connected clients for one target, shared by every command in a run.
pub struct Session<'a> {
    ctx: &'a Context,
    target: OnceCell<Target>,
    companion: OnceCell<CompanionClient>,
    airplay: OnceCell<AirPlayMrpClient>,
    /// Connection failures, so later batch lines fail fast instead of retrying.
    failed: Mutex<[Option<CliError>; 2]>,
}

impl<'a> Session<'a> {
    pub fn new(ctx: &'a Context) -> Self {
        Self {
            ctx,
            target: OnceCell::new(),
            companion: OnceCell::new(),
            airplay: OnceCell::new(),
            failed: Mutex::new([None, None]),
        }
    }

    pub fn ctx(&self) -> &Context {
        self.ctx
    }

    pub async fn target(&self) -> Result<&Target> {
        self.target
            .get_or_try_init(|| async { Target::resolve(self.ctx) })
            .await
    }

    /// Connect `via` now, so its time isn't charged to the command.
    pub async fn connect(&self, via: Via) -> Result<()> {
        match via {
            Via::Companion => self.companion().await.map(drop),
            Via::Airplay => self.airplay().await.map(drop),
        }
    }

    /// The Companion Link client, connecting on first use.
    pub async fn companion(&self) -> Result<&CompanionClient> {
        if let Some(client) = self.companion.get() {
            return Ok(client);
        }
        self.check_failed(Via::Companion)?;
        let result = self
            .companion
            .get_or_try_init(|| async {
                let target = self.target().await?;
                let creds = target.creds(Via::Companion)?;
                let connect = |host: String, port: u16| {
                    let creds = &creds;
                    async move {
                        tracing::debug!(%host, port, "connecting over Companion Link");
                        CompanionClient::connect(&host, port, creds, CLIENT_NAME)
                            .await
                            .map_err(CliError::from_connect_companion)
                            .map_err(|e| {
                                e.context(&format!(
                                    "connecting to {host}:{port} over Companion Link"
                                ))
                            })
                    }
                };
                connect_with_fallback(self.ctx, target, Via::Companion, connect).await
            })
            .await;
        self.remember(Via::Companion, result.as_ref().err());
        result
    }

    /// The AirPlay media remote client, connecting on first use.
    pub async fn airplay(&self) -> Result<&AirPlayMrpClient> {
        if let Some(client) = self.airplay.get() {
            return Ok(client);
        }
        self.check_failed(Via::Airplay)?;
        let result = self
            .airplay
            .get_or_try_init(|| async {
                let target = self.target().await?;
                let creds = target.creds(Via::Airplay)?;
                let connect = |host: String, port: u16| {
                    let creds = &creds;
                    async move {
                        tracing::debug!(%host, port, "connecting over AirPlay");
                        AirPlayMrpClient::connect(&host, port, creds, CLIENT_NAME)
                            .await
                            .map_err(CliError::from_connect_airplay)
                            .map_err(|e| {
                                e.context(&format!("connecting to {host}:{port} over AirPlay"))
                            })
                    }
                };
                connect_with_fallback(self.ctx, target, Via::Airplay, connect).await
            })
            .await;
        self.remember(Via::Airplay, result.as_ref().err());
        result
    }

    fn check_failed(&self, via: Via) -> Result<()> {
        let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        match &failed[via as usize] {
            Some(err) => Err(err.clone()),
            None => Ok(()),
        }
    }

    fn remember(&self, via: Via, err: Option<&CliError>) {
        if let Some(err) = err {
            self.failed.lock().unwrap_or_else(|e| e.into_inner())[via as usize] = Some(err.clone());
        }
    }

    /// Disconnect whatever is connected.
    pub async fn close(self) {
        if let Some(client) = self.companion.get() {
            let _ = tokio::time::timeout(Duration::from_secs(2), client.disconnect()).await;
        }
        if let Some(client) = self.airplay.get() {
            client.disconnect();
        }
    }
}

/// Connect within one `--timeout` budget: an explicit endpoint as given, else
/// the cached endpoint if it accepts TCP, else wherever mDNS finds the device.
async fn connect_with_fallback<T, F, Fut>(
    ctx: &Context,
    target: &Target,
    via: Via,
    connect: F,
) -> Result<T>
where
    F: Fn(String, u16) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let limit = ctx.global.timeout;
    let deadline = Instant::now() + limit;
    let what = format!("connecting over {}", via.name());
    let until = |fut: Fut| async {
        tokio::time::timeout_at(deadline, fut)
            .await
            .map_err(|_| timed_out(limit, &what))?
    };

    let (explicit, cached) = target.endpoints(via);
    if let Some((host, port)) = explicit {
        return until(connect(host, port)).await;
    }

    let mut cached_err = None;
    if let Some((host, port)) = cached.clone() {
        if probe(&host, port, deadline).await {
            match until(connect(host, port)).await {
                Ok(client) => return Ok(client),
                Err(err) => {
                    tracing::debug!(error = %err, "cached endpoint failed; rediscovering");
                    cached_err = Some(err);
                }
            }
        } else {
            tracing::debug!(%host, port, "cached endpoint unreachable; rediscovering");
        }
    }

    let remaining = deadline.saturating_duration_since(Instant::now());
    let found = match rediscover(ctx, target, via, remaining.min(DISCOVERY_LIMIT)).await {
        Ok(found) => found,
        // The cached endpoint answered, so its error says more than "not found".
        Err(err) => return Err(cached_err.unwrap_or(err)),
    };
    let ip = found
        .ip
        .expect("rediscover requires an address")
        .to_string();
    let port = match via {
        Via::Companion => found.companion_port,
        Via::Airplay => found.airplay_port,
    }
    .expect("rediscover requires the port");
    if let Some(err) = cached_err {
        if cached.as_ref() == Some(&(ip.clone(), port)) {
            return Err(err);
        }
    }
    until(connect(ip, port)).await
}

/// Whether `host:port` accepts a TCP connection before the deadline.
async fn probe(host: &str, port: u16, deadline: Instant) -> bool {
    let limit = deadline
        .saturating_duration_since(Instant::now())
        .min(PROBE_TIMEOUT);
    matches!(
        tokio::time::timeout(limit, TcpStream::connect((host, port))).await,
        Ok(Ok(_))
    )
}

/// Find the target with mDNS and remember where it was.
async fn rediscover(
    ctx: &Context,
    target: &Target,
    via: Via,
    limit: Duration,
) -> Result<DiscoveredAtv> {
    let found = discover_first(limit, |d| {
        target.matches(d)
            && d.ip.is_some()
            && match via {
                Via::Companion => d.companion_port.is_some(),
                Via::Airplay => d.airplay_port.is_some(),
            }
    })
    .await?
    .ok_or_else(|| {
        CliError::NotFound(format!(
            "{} did not answer mDNS within {}; is it on and on this network?",
            target.label,
            humantime::format_duration(limit)
        ))
    })?;
    if let Some(key) = target.cache_key() {
        config::store_endpoint(
            &ctx.paths,
            key,
            &Endpoint {
                address: found.ip,
                companion_port: found.companion_port,
                airplay_port: found.airplay_port,
            },
        );
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn found() -> DiscoveredAtv {
        DiscoveredAtv {
            name: "Living Room".into(),
            host: "living-room.local".into(),
            ip: Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10))),
            device_id: Some("AA:BB:CC:DD:EE:FF".into()),
            ..Default::default()
        }
    }

    #[test]
    fn target_matching() {
        assert!(Target::bare("192.0.2.10".into()).matches(&found()));
        assert!(Target::bare("living-room".into()).matches(&found()));
        assert!(Target::bare("Living-Room.local.".into()).matches(&found()));
        assert!(Target::bare("living room".into()).matches(&found()));
        assert!(!Target::bare("192.0.2.11".into()).matches(&found()));

        let mut by_id = Target::bare("stale.local".into());
        by_id.id = Some("aa:bb:cc:dd:ee:ff".into());
        assert!(by_id.matches(&found()));
        by_id.id = Some("11:22:33:44:55:66".into());
        assert!(!by_id.matches(&found()));
    }

    #[test]
    fn endpoint_selection() {
        let mut t = Target::bare("192.0.2.10".into());
        assert_eq!(t.endpoints(Via::Companion), (None, None));
        assert_eq!(
            t.endpoints(Via::Airplay),
            (None, Some(("192.0.2.10".into(), 7000)))
        );
        t.explicit_companion_port = Some(49153);
        assert_eq!(
            t.endpoints(Via::Companion).0,
            Some(("192.0.2.10".into(), 49153))
        );

        let mut configured = Target::bare("living-room.local".into());
        configured.explicit_host = false;
        configured.cached = Endpoint {
            address: Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 20))),
            companion_port: Some(49200),
            airplay_port: None,
        };
        assert_eq!(
            configured.endpoints(Via::Companion),
            (None, Some(("192.0.2.20".into(), 49200)))
        );
    }
}
